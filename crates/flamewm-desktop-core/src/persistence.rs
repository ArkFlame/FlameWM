use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use flamewm_api::{ErrorCode, FlameError, FlameResult, OutputId};

use crate::layout::Cell;
use crate::model::StoredPosition;

/// Maximum number of distinct layouts staged before the oldest deferred write is forced out.
const MAX_LAYOUT_WRITERS: usize = 32;
/// Maximum number of staged states before a deferred write is forced to disk.
const MAX_COALESCED_STAGES: usize = 8;
/// Maximum age of a staged state before it is forced to disk.
const MAX_DEFER: Duration = Duration::from_millis(250);

/// One owner per layout path: tracks the last committed text and the newest staged text.
///
/// Staging keeps only the latest state, so a burst of changes pays for one atomic write.
/// A count and a time bound force a commit even if no caller arrives to flush; dropping an
/// owner also commits, which keeps the final state of a stage-only session durable.
struct LayoutWriter {
    path: PathBuf,
    committed: Option<String>,
    pending: Option<String>,
    pending_since: Option<Instant>,
    staged: usize,
    last_used: Instant,
}

impl LayoutWriter {
    fn open(path: PathBuf) -> Self {
        let committed = fs::read_to_string(&path).ok();
        Self {
            path,
            committed,
            pending: None,
            pending_since: None,
            staged: 0,
            last_used: Instant::now(),
        }
    }

    fn stage(&mut self, positions: &BTreeMap<PathBuf, StoredPosition>) -> FlameResult<()> {
        let text = LayoutStore::serialize(positions);
        self.last_used = Instant::now();
        if self.committed.as_deref() == Some(text.as_str()) {
            // The state is already on disk; any earlier pending change is obsolete.
            self.clear_pending();
            return Ok(());
        }
        if self.pending.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        self.pending = Some(text);
        self.pending_since.get_or_insert_with(Instant::now);
        self.staged += 1;
        if self.defer_bound_reached(Instant::now()) {
            self.flush()
        } else {
            Ok(())
        }
    }

    fn defer_bound_reached(&self, now: Instant) -> bool {
        self.staged >= MAX_COALESCED_STAGES
            || self
                .pending_since
                .is_some_and(|since| now.saturating_duration_since(since) >= MAX_DEFER)
    }

    fn flush(&mut self) -> FlameResult<()> {
        let Some(text) = self.pending.clone() else {
            return Ok(());
        };
        if self.committed.as_deref() == Some(text.as_str()) {
            self.clear_pending();
            return Ok(());
        }
        match super::atomic_file::write_text(&self.path, "desktop layout", &text) {
            Ok(()) => {
                self.committed = Some(text);
                self.clear_pending();
                Ok(())
            }
            // Keep the dirty state so the next stage or flush retries the same layout.
            Err(error) => Err(error),
        }
    }

    fn clear_pending(&mut self) {
        self.pending = None;
        self.pending_since = None;
        self.staged = 0;
    }
}

impl Drop for LayoutWriter {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

fn layout_writers() -> &'static Mutex<HashMap<PathBuf, LayoutWriter>> {
    static WRITERS: OnceLock<Mutex<HashMap<PathBuf, LayoutWriter>>> = OnceLock::new();
    WRITERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_writers() -> std::sync::MutexGuard<'static, HashMap<PathBuf, LayoutWriter>> {
    layout_writers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Remove the least recently used owner; dropped owners flush outside the cache lock.
fn trim_writers(cache: &mut HashMap<PathBuf, LayoutWriter>, evicted: &mut Vec<LayoutWriter>) {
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

pub struct LayoutStore;

impl LayoutStore {
    #[must_use]
    pub fn serialize(positions: &BTreeMap<PathBuf, StoredPosition>) -> String {
        positions
            .iter()
            .map(|(path, position)| {
                format!(
                    "{}\t{}\t{}\t{}",
                    hex(path.as_os_str().as_bytes()),
                    hex(position.output.as_str().as_bytes()),
                    position.cell.column,
                    position.cell.row
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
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

    pub fn persist(path: &Path, positions: &BTreeMap<PathBuf, StoredPosition>) -> FlameResult<()> {
        // Callers invoke this at commit points (drop, rename, menu action), so the staged
        // state must reach disk before returning; there is no owned session-exit hook.
        let key = path.to_path_buf();
        let mut writer = {
            let mut cache = lock_writers();
            cache
                .remove(&key)
                .unwrap_or_else(|| LayoutWriter::open(key.clone()))
        };
        let result = writer.stage(positions).and_then(|()| writer.flush());
        let mut evicted = Vec::new();
        {
            let mut cache = lock_writers();
            trim_writers(&mut cache, &mut evicted);
            cache.insert(key, writer);
        }
        drop(evicted);
        result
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

    #[test]
    fn unchanged_layout_skips_atomic_rewrite() {
        let path = test_path("flamewm-layout-noop");
        let original = positions(1);
        LayoutStore::persist(&path, &original).expect("first write");
        assert_eq!(
            fs::read_to_string(&path).expect("first layout"),
            LayoutStore::serialize(&original)
        );

        // A sentinel proves the second call did not rewrite the file at all.
        fs::write(&path, "# untouched\n").expect("sentinel");
        LayoutStore::persist(&path, &original).expect("no-op persist");
        assert_eq!(
            fs::read_to_string(&path).expect("sentinel survives"),
            "# untouched\n"
        );

        let changed = positions(2);
        LayoutStore::persist(&path, &changed).expect("changed write");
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
        writer.stage(&positions(1)).expect("stage first");
        let final_state = positions(7);
        writer.stage(&final_state).expect("stage final");
        assert!(!path.exists(), "staging must not touch the file");

        writer.flush().expect("flush");
        assert_eq!(
            fs::read_to_string(&path).expect("coalesced layout"),
            LayoutStore::serialize(&final_state)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn stage_count_bound_forces_a_commit() {
        let path = test_path("flamewm-layout-bound");
        let mut writer = LayoutWriter::open(path.clone());
        for column in 0..MAX_COALESCED_STAGES {
            writer
                .stage(&positions(column as i32))
                .expect("stage within bound");
        }
        let bound_state = positions((MAX_COALESCED_STAGES - 1) as i32);
        assert_eq!(
            fs::read_to_string(&path).expect("forced layout"),
            LayoutStore::serialize(&bound_state)
        );

        let final_state = positions(99);
        writer.stage(&final_state).expect("stage after bound");
        assert_eq!(
            fs::read_to_string(&path).expect("no early commit"),
            LayoutStore::serialize(&bound_state)
        );
        writer.flush().expect("final flush");
        assert_eq!(
            fs::read_to_string(&path).expect("final layout"),
            LayoutStore::serialize(&final_state)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn stage_time_bound_forces_a_commit() {
        let path = test_path("flamewm-layout-time-bound");
        let mut writer = LayoutWriter::open(path.clone());
        writer.pending = Some(LayoutStore::serialize(&positions(1)));
        writer.pending_since = Some(
            Instant::now()
                .checked_sub(MAX_DEFER + Duration::from_secs(1))
                .expect("past instant"),
        );
        writer.staged = 1;
        let final_state = positions(2);
        writer.stage(&final_state).expect("time bound flush");
        assert_eq!(
            fs::read_to_string(&path).expect("time bound layout"),
            LayoutStore::serialize(&final_state)
        );
        fs::remove_dir_all(path.parent().expect("test root")).ok();
    }

    #[test]
    fn failed_flush_retries_the_dirty_layout() {
        let path = test_path("flamewm-layout-retry");
        fs::create_dir_all(&path).expect("directory in place of layout file");
        let mut writer = LayoutWriter::open(path.clone());
        let state = positions(3);
        writer.stage(&state).expect("stage");
        assert!(writer.flush().is_err(), "commit onto directory fails");
        let text = LayoutStore::serialize(&state);
        assert_eq!(writer.pending.as_deref(), Some(text.as_str()));

        fs::remove_dir_all(&path).expect("remove blocking directory");
        writer.flush().expect("retry succeeds");
        assert_eq!(
            fs::read_to_string(&path).expect("retried layout"),
            LayoutStore::serialize(&state)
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
