use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fmt::Write as _;
#[cfg(test)]
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::format::push_hex;
use flamewm_api::safe_config::{self, ReadFailure};
use flamewm_api::{ErrorCode, FlameError, FlameResult, OutputId};

use crate::layout::Cell;
use crate::model::StoredPosition;

/// Maximum number of distinct layouts kept in the writer cache before the least recently used is evicted.
const MAX_LAYOUT_WRITERS: usize = 32;
/// Maximum number of staged states before a pending write becomes due immediately.
const MAX_COALESCED_STAGES: usize = 8;
/// Maximum age of a staged state before the background flusher commits it (bounded staleness).
const MAX_DEFER: Duration = Duration::from_millis(250);
/// Delay before a failed commit is retried, so a persistent failure does not spin the flusher.
const RETRY_DEFER: Duration = Duration::from_secs(1);
/// Size bound of the layout file, shared by the writer and both readers. A line is about 150 bytes,
/// so the generic 256 KiB config bound stopped saving at a couple of thousand icons.
const MAX_LAYOUT_BYTES: u64 = 16 * 1024 * 1024;

/// Serializes layout file writes: the background flusher, eviction drops and `flush_pending`
/// never write the same path concurrently, so the newest committed text always lands last.
static COMMIT_LOCK: Mutex<()> = Mutex::new(());
/// Wakes the background flusher when a layout becomes pending.
static FLUSH_SIGNAL: Condvar = Condvar::new();

/// One owner per layout path: tracks the last committed text and the newest staged text.
///
/// Staging never touches the disk. The background flusher commits a pending state once it is
/// due (count or age bound), and dropping an owner commits its pending state, so no staged change
/// is lost while the process runs. `LayoutStore::flush_pending` commits everything at exit.
struct LayoutWriter {
    path: PathBuf,
    committed: Option<String>,
    pending: Option<String>,
    pending_since: Option<Instant>,
    staged: usize,
    last_used: Instant,
    retry_after: Option<Instant>,
}

impl LayoutWriter {
    fn open(path: PathBuf) -> Self {
        // Bounded and regular-file only: a planted FIFO or a huge file is "no committed text" (the
        // next layout write replaces it), never a blocked or oversized read.
        let committed = read_layout(&path).ok();
        Self {
            path,
            committed,
            pending: None,
            pending_since: None,
            staged: 0,
            last_used: Instant::now(),
            retry_after: None,
        }
    }

    /// Records the newest state; a state equal to the disk needs no write.
    fn stage(&mut self, positions: &BTreeMap<PathBuf, StoredPosition>, now: Instant) {
        let text = LayoutStore::serialize(positions);
        self.last_used = now;
        if self.pending.as_deref() == Some(text.as_str()) {
            return;
        }
        if self.pending.is_none() && self.committed.as_deref() == Some(text.as_str()) {
            return;
        }
        // A pending state equal to the disk is dropped by `due_job` when it comes due, so a
        // revert to the committed text never schedules a redundant write.
        self.pending = Some(text);
        self.pending_since.get_or_insert(now);
        self.staged += 1;
    }

    /// When the pending state must be written; `None` when nothing is pending.
    fn due_at(&self) -> Option<Instant> {
        let since = self.pending_since?;
        self.pending.as_ref()?;
        if let Some(retry) = self.retry_after {
            return Some(retry);
        }
        if self.staged >= MAX_COALESCED_STAGES {
            return Some(since);
        }
        Some(since + MAX_DEFER)
    }

    /// The text to write now, when due (or unconditionally with `force`).
    fn due_job(&mut self, now: Instant, force: bool) -> Option<(PathBuf, String)> {
        let text = self.pending.clone()?;
        if self.committed.as_deref() == Some(text.as_str()) {
            self.clear_pending();
            return None;
        }
        if !force && self.due_at().is_some_and(|due| due > now) {
            return None;
        }
        Some((self.path.clone(), text))
    }

    /// Records the outcome of writing `text`.
    fn finish(&mut self, text: &str, result: &FlameResult<()>, now: Instant) {
        match result {
            Ok(()) => {
                self.committed = Some(text.to_owned());
                self.retry_after = None;
                if self.pending.as_deref() == Some(text) {
                    self.clear_pending();
                }
            }
            // The dirty state stays pending; the next attempt waits out the retry delay.
            Err(_) => self.retry_after = Some(now + RETRY_DEFER),
        }
    }

    fn clear_pending(&mut self) {
        self.pending = None;
        self.pending_since = None;
        self.staged = 0;
        self.retry_after = None;
    }
}

impl Drop for LayoutWriter {
    fn drop(&mut self) {
        let Some(text) = self.pending.take() else {
            return;
        };
        if self.committed.as_deref() == Some(text.as_str()) {
            return;
        }
        let _io = lock_commit();
        if let Err(error) = write_layout(&self.path, &text) {
            eprintln!("desktop: layout save on eviction failed: {error:?}");
        }
    }
}

/// `safe_config::read_text` with the layout's own bound.
fn read_layout(path: &Path) -> Result<String, ReadFailure> {
    let bytes = safe_config::open_regular_file(path).and_then(|file| {
        let mut bytes = Vec::new();
        file.take(MAX_LAYOUT_BYTES + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    });
    match bytes {
        Ok(bytes) if bytes.len() as u64 > MAX_LAYOUT_BYTES => Err(ReadFailure::TooLarge),
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| ReadFailure::NotUtf8),
        Err(error) => safe_config::decode_read(Err(error)),
    }
}

fn write_layout(path: &Path, text: &str) -> FlameResult<()> {
    // The desktop loads this file through the same bound and quarantines anything larger, which
    // would reset every icon position at the next login: keep the last good file instead.
    if text.len() as u64 > MAX_LAYOUT_BYTES {
        return Err(FlameError::invalid(
            "desktop layout is too large to save; the previous file was kept",
        ));
    }
    super::atomic_file::write_text(path, "desktop layout", text)
}

fn lock_commit() -> MutexGuard<'static, ()> {
    COMMIT_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

type WriterCache = HashMap<PathBuf, LayoutWriter>;

fn layout_writers() -> &'static Mutex<WriterCache> {
    static WRITERS: OnceLock<Mutex<WriterCache>> = OnceLock::new();
    WRITERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_writers() -> MutexGuard<'static, WriterCache> {
    layout_writers()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Remove the least recently used owner; dropped owners flush outside the cache lock.
fn trim_writers(cache: &mut WriterCache, evicted: &mut Vec<LayoutWriter>) {
    while cache.len() >= MAX_LAYOUT_WRITERS {
        let Some(path) = cache
            .iter()
            .min_by_key(|(_, writer)| writer.last_used)
            .map(|(path, _)| path.clone())
        else {
            break;
        };
        if let Some(writer) = cache.remove(&path) {
            evicted.push(writer);
        }
    }
}

/// Commits every due layout (every pending layout when `force`). The disk writes run without the
/// cache lock, so staging on the UI thread never waits behind an fsync.
fn commit_ready(now: Instant, force: bool) -> FlameResult<()> {
    let _io = lock_commit();
    let jobs: Vec<(PathBuf, String)> = lock_writers()
        .values_mut()
        .filter_map(|writer| writer.due_job(now, force))
        .collect();
    let mut first_error = None;
    for (path, text) in jobs {
        let result = write_layout(&path, &text);
        if let Some(writer) = lock_writers().get_mut(&path) {
            writer.finish(&text, &result, Instant::now());
        }
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn wait_flush(
    cache: MutexGuard<'static, WriterCache>,
    timeout: Option<Duration>,
) -> MutexGuard<'static, WriterCache> {
    match timeout {
        None => FLUSH_SIGNAL
            .wait(cache)
            .unwrap_or_else(PoisonError::into_inner),
        Some(timeout) => {
            let (guard, _timed_out) = FLUSH_SIGNAL
                .wait_timeout(cache, timeout)
                .unwrap_or_else(PoisonError::into_inner);
            guard
        }
    }
}

/// Background flusher: sleeps on the condition variable until the earliest pending deadline.
fn flush_worker() {
    let mut cache = lock_writers();
    loop {
        let now = Instant::now();
        match cache.values().filter_map(LayoutWriter::due_at).min() {
            None => cache = wait_flush(cache, None),
            Some(due) if due > now => cache = wait_flush(cache, Some(due - now)),
            Some(_) => {
                drop(cache);
                if let Err(error) = commit_ready(now, false) {
                    eprintln!("desktop: layout save failed: {error:?}; retry stays armed");
                }
                cache = lock_writers();
            }
        }
    }
}

/// Starts the flusher once. `false` means no thread could be created, and callers commit inline.
fn flusher_running() -> bool {
    static FLUSHER: OnceLock<bool> = OnceLock::new();
    *FLUSHER.get_or_init(|| {
        match thread::Builder::new()
            .name("flamewm-layout-flush".to_owned())
            .spawn(flush_worker)
        {
            Ok(_) => true,
            Err(error) => {
                eprintln!("desktop: layout flusher unavailable, saving inline: {error}");
                false
            }
        }
    })
}

pub struct LayoutStore;

impl LayoutStore {
    #[must_use]
    pub fn serialize(positions: &BTreeMap<PathBuf, StoredPosition>) -> String {
        // Two long hex fields per line: sized up front so a large layout does not regrow and recopy.
        let mut text = String::with_capacity(positions.len() * 100);
        for (path, position) in positions {
            push_hex(&mut text, path.as_os_str().as_bytes());
            text.push('\t');
            push_hex(&mut text, position.output.as_str().as_bytes());
            let _ = writeln!(text, "\t{}\t{}", position.cell.column, position.cell.row);
        }
        // An empty layout is stored as one blank line.
        if text.is_empty() {
            text.push('\n');
        }
        text
    }

    pub fn parse(text: &str) -> FlameResult<BTreeMap<PathBuf, StoredPosition>> {
        let mut positions = BTreeMap::new();
        for (line_number, line) in text.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields = line.split('\t').collect::<Vec<_>>();
            if fields.len() != 4 {
                return Err(FlameError::new(
                    ErrorCode::InvalidArgument,
                    format!("bad desktop layout line {}", line_number + 1),
                ));
            }
            let decode = |value| unhex(value, "hex field has odd length", "invalid hex field");
            let path = PathBuf::from(OsString::from_vec(decode(fields[0])?));
            let output = String::from_utf8(decode(fields[1])?).map_err(|_| {
                FlameError::new(ErrorCode::InvalidArgument, "desktop output id is not UTF-8")
            })?;
            let column = fields[2]
                .parse::<i32>()
                .map_err(|_| FlameError::invalid("bad desktop layout column"))?;
            let row = fields[3]
                .parse::<i32>()
                .map_err(|_| FlameError::invalid("bad desktop layout row"))?;
            if output.is_empty() || column < 0 || row < 0 {
                return Err(FlameError::invalid("desktop layout position is invalid"));
            }
            positions.insert(
                path,
                StoredPosition {
                    output: OutputId::new(output),
                    cell: Cell::new(column, row),
                },
            );
        }
        Ok(positions)
    }

    /// Stored positions, degrading to none on every failure exactly like
    /// `safe_config::load_or_default`, but with the layout's own size bound.
    #[must_use]
    pub fn load(path: &Path) -> BTreeMap<PathBuf, StoredPosition> {
        const BLAST_RADIUS: &str = "icons start at their default grid cells";
        let cause = match read_layout(path) {
            Ok(text) => match Self::parse(&text) {
                Ok(positions) => return positions,
                Err(_) => "unparsable",
            },
            Err(ReadFailure::NotFound) => return BTreeMap::new(),
            Err(ReadFailure::Io) => {
                flamewm_api::diag_eprintln!("{}", safe_config::io_failure_warn(path, BLAST_RADIUS));
                return BTreeMap::new();
            }
            Err(failure) => safe_config::failure_reason(failure),
        };
        flamewm_api::diag_eprintln!(
            "{}",
            safe_config::quarantine_and_warn(path, cause, BLAST_RADIUS)
        );
        BTreeMap::new()
    }

    /// Stages the layout for `path` and returns without touching the disk. The background flusher
    /// commits the newest state within `MAX_DEFER`; `flush_pending` commits it at session exit.
    /// Errors only surface on the inline fallback used when no flusher thread exists.
    pub fn persist(path: &Path, positions: &BTreeMap<PathBuf, StoredPosition>) -> FlameResult<()> {
        let key = path.to_path_buf();
        let mut evicted = Vec::new();
        let pending = {
            let mut cache = lock_writers();
            if !cache.contains_key(&key) {
                trim_writers(&mut cache, &mut evicted);
            }
            let writer = cache
                .entry(key.clone())
                .or_insert_with(|| LayoutWriter::open(key.clone()));
            writer.stage(positions, Instant::now());
            writer.pending.is_some()
        };
        drop(evicted);
        if !pending {
            return Ok(());
        }
        if flusher_running() {
            FLUSH_SIGNAL.notify_one();
            return Ok(());
        }
        commit_ready(Instant::now(), true)
    }

    /// Commits every staged layout now and waits out a write already in flight. Call at session
    /// exit: statics are never dropped, so the flusher alone cannot guarantee the final state.
    pub fn flush_pending() -> FlameResult<()> {
        commit_ready(Instant::now(), true)
    }
}

pub use flamewm_api::format::hex;

pub fn unhex(
    value: &str,
    odd_length_error: &str,
    invalid_digit_error: &str,
) -> FlameResult<Vec<u8>> {
    flamewm_api::format::unhex(value).ok_or_else(|| {
        if value.len() % 2 != 0 {
            FlameError::invalid(odd_length_error)
        } else {
            FlameError::invalid(invalid_digit_error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_path(prefix: &str) -> PathBuf {
        crate::atomic_file::unique_test_root(prefix).join("layout.txt")
    }

    fn positions(column: i32) -> BTreeMap<PathBuf, StoredPosition> {
        BTreeMap::from([(
            PathBuf::from(format!("/desktop/icon-{column}")),
            StoredPosition {
                output: OutputId::new("eDP-1"),
                cell: Cell::new(column, column + 1),
            },
        )])
    }

    /// Commits one owner's pending state now, as the flusher does once it is due.
    fn commit_writer(writer: &mut LayoutWriter) -> FlameResult<()> {
        let _io = lock_commit();
        let Some((path, text)) = writer.due_job(Instant::now(), true) else {
            return Ok(());
        };
        let result = write_layout(&path, &text);
        writer.finish(&text, &result, Instant::now());
        result
    }

    #[test]
    fn layout_over_the_config_bound_is_saved_and_read_back() {
        let path = test_path("flamewm-layout-large");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        let many = (0..4000)
            .map(|index| {
                (
                    PathBuf::from(format!("/home/user/Desktop/report-{index:05}.pdf")),
                    StoredPosition {
                        output: OutputId::new("eDP-1"),
                        cell: Cell::new(index, 0),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let text = LayoutStore::serialize(&many);
        assert!(text.len() as u64 > safe_config::MAX_CONFIG_BYTES);

        write_layout(&path, &text).expect("save large layout");
        assert_eq!(LayoutStore::load(&path), many);

        let oversized = "#".repeat(usize::try_from(MAX_LAYOUT_BYTES).expect("bound") + 1);
        assert!(write_layout(&path, &oversized).is_err());
        assert_eq!(LayoutStore::load(&path), many, "previous file is kept");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn unchanged_layout_skips_atomic_rewrite() {
        let path = test_path("flamewm-layout-noop");
        let original = positions(1);
        LayoutStore::persist(&path, &original).expect("first stage");
        LayoutStore::flush_pending().expect("first commit");
        assert_eq!(
            fs::read_to_string(&path).expect("first layout"),
            LayoutStore::serialize(&original)
        );

        // A sentinel proves the second stage did not schedule a rewrite at all.
        fs::write(&path, "# untouched\n").expect("sentinel");
        LayoutStore::persist(&path, &original).expect("no-op persist");
        LayoutStore::flush_pending().expect("no-op flush");
        assert_eq!(
            fs::read_to_string(&path).expect("sentinel survives"),
            "# untouched\n"
        );

        let changed = positions(2);
        LayoutStore::persist(&path, &changed).expect("changed stage");
        LayoutStore::flush_pending().expect("changed commit");
        assert_eq!(
            fs::read_to_string(&path).expect("second layout"),
            LayoutStore::serialize(&changed)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn staged_changes_coalesce_into_one_final_write() {
        let path = test_path("flamewm-layout-coalesce");
        let mut writer = LayoutWriter::open(path.clone());
        let now = Instant::now();
        writer.stage(&positions(1), now);
        let final_state = positions(7);
        writer.stage(&final_state, now);
        assert!(!path.exists(), "staging must not touch the file");

        commit_writer(&mut writer).expect("commit");
        assert_eq!(
            fs::read_to_string(&path).expect("coalesced layout"),
            LayoutStore::serialize(&final_state)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn stage_never_writes_and_count_bound_makes_it_due() {
        let path = test_path("flamewm-layout-bound");
        let mut writer = LayoutWriter::open(path.clone());
        let now = Instant::now();
        for column in 0..MAX_COALESCED_STAGES {
            writer.stage(&positions(column as i32), now);
        }
        assert!(
            !path.exists(),
            "staging must not touch the file at the count bound"
        );
        assert!(writer.due_at().is_some_and(|due| due <= Instant::now()));

        let bound_state = positions((MAX_COALESCED_STAGES - 1) as i32);
        commit_writer(&mut writer).expect("bound commit");
        assert_eq!(
            fs::read_to_string(&path).expect("bound layout"),
            LayoutStore::serialize(&bound_state)
        );

        let final_state = positions(99);
        writer.stage(&final_state, Instant::now());
        assert!(
            writer.due_at().is_some_and(|due| due > Instant::now()),
            "a fresh single stage waits for the time bound"
        );
        assert_eq!(
            fs::read_to_string(&path).expect("no early commit"),
            LayoutStore::serialize(&bound_state)
        );
        commit_writer(&mut writer).expect("final commit");
        assert_eq!(
            fs::read_to_string(&path).expect("final layout"),
            LayoutStore::serialize(&final_state)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn stage_time_bound_makes_it_due() {
        let path = test_path("flamewm-layout-time-bound");
        let mut writer = LayoutWriter::open(path.clone());
        let past = Instant::now()
            .checked_sub(MAX_DEFER + Duration::from_secs(1))
            .expect("past instant");
        writer.stage(&positions(1), past);
        assert!(!path.exists(), "staging must not touch the file");
        assert!(
            writer.due_job(Instant::now(), false).is_some(),
            "an aged pending state is due without force"
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn failed_flush_retries_the_dirty_layout() {
        let path = test_path("flamewm-layout-retry");
        fs::create_dir_all(&path).expect("directory in place of layout file");
        let mut writer = LayoutWriter::open(path.clone());
        let state = positions(3);
        writer.stage(&state, Instant::now());
        assert!(
            commit_writer(&mut writer).is_err(),
            "commit onto directory fails"
        );
        let text = LayoutStore::serialize(&state);
        assert_eq!(writer.pending.as_deref(), Some(text.as_str()));
        assert!(
            writer.due_job(Instant::now(), false).is_none(),
            "a failed commit waits out the retry delay"
        );

        fs::remove_dir_all(&path).expect("remove blocking directory");
        commit_writer(&mut writer).expect("retry succeeds");
        assert_eq!(
            fs::read_to_string(&path).expect("retried layout"),
            LayoutStore::serialize(&state)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn revert_to_committed_text_is_not_rewritten() {
        let path = test_path("flamewm-layout-revert");
        let mut writer = LayoutWriter::open(path.clone());
        let original = positions(1);
        writer.stage(&original, Instant::now());
        commit_writer(&mut writer).expect("first commit");

        writer.stage(&positions(2), Instant::now());
        writer.stage(&original, Instant::now());
        assert!(
            writer.due_job(Instant::now(), true).is_none(),
            "a pending state equal to the disk schedules no write"
        );

        fs::write(&path, "# untouched\n").expect("sentinel");
        commit_writer(&mut writer).expect("no-op commit");
        assert_eq!(
            fs::read_to_string(&path).expect("sentinel survives"),
            "# untouched\n"
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn layout_round_trips_path_output_and_cell() {
        let positions = BTreeMap::from([(
            PathBuf::from("/home/juan/Desktop/My File"),
            StoredPosition {
                output: OutputId::new("eDP-1"),
                cell: Cell::new(3, 4),
            },
        )]);
        let parsed = LayoutStore::parse(&LayoutStore::serialize(&positions)).expect("round trip");
        assert_eq!(parsed, positions);
    }

    #[test]
    fn layout_serialization_keeps_lowercase_hex_bytes() {
        let positions = BTreeMap::from([(
            PathBuf::from("/a"),
            StoredPosition {
                output: OutputId::new("B"),
                cell: Cell::new(1, 2),
            },
        )]);
        assert_eq!(LayoutStore::serialize(&positions), "2f61\t42\t1\t2\n");
    }

    #[test]
    fn layout_hex_errors_keep_their_existing_messages() {
        assert_eq!(
            unhex("0", "hex field has odd length", "invalid hex field").unwrap_err(),
            FlameError::invalid("hex field has odd length")
        );
        assert_eq!(
            unhex("gg", "hex field has odd length", "invalid hex field").unwrap_err(),
            FlameError::invalid("invalid hex field")
        );
        assert_eq!(
            unhex("AF", "odd", "invalid").expect("uppercase hex"),
            vec![0xaf]
        );
    }
}
