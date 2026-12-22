//! Trailing-edge debounced writer for the settings file.
//!
//! Live settings state is committed in memory by `SettingsService`; this writer only decides when
//! that text reaches disk. A burst of `schedule` calls (a slider drag) collapses into one atomic
//! write of the newest text, issued once the burst has been quiet for [`SETTINGS_IDLE_DEBOUNCE`]
//! or has run for [`SETTINGS_MAX_DEFER`]. The writer thread blocks on its channel while nothing is
//! pending, so an idle compositor arms no timer and wakes for nothing. A write that keeps failing
//! retries on a capped exponential backoff (see [`WRITE_RETRY_MAX_DELAY`]) and reports each
//! distinct failure once, plus one line when it recovers.
//!
//! Every write goes through this one thread in submission order, so a synchronous `write_now`
//! always supersedes any older pending text and a stale debounced write can never land last.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::settings::ProductSettings;

/// Quiet period after the last scheduled change before the pending text is written.
pub const SETTINGS_IDLE_DEBOUNCE: Duration = Duration::from_millis(300);
/// Upper bound on how long a continuous drag may defer the first write.
pub const SETTINGS_MAX_DEFER: Duration = Duration::from_secs(2);

/// One pending write. The normal path carries an already-parsed, validated snapshot so
/// persistence writes it without serializing, parsing it back, then serializing it again.
/// Ad-hoc text callers still get clamp-on-write semantics, including out-of-range notices.
#[derive(Debug, Clone, PartialEq)]
pub enum PersistPayload {
    /// Already-parsed in-memory settings from the owner of the state.
    Snapshot(ProductSettings),
    /// Serialized settings text from an ad-hoc caller; clamped before it reaches disk.
    Text(String),
}

/// Pause before the first retry of a failed debounced write. Each further consecutive failure
/// doubles it, up to [`WRITE_RETRY_MAX_DELAY`].
const WRITE_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Longest pause between retries while a write keeps failing (read-only home, full disk).
const WRITE_RETRY_MAX_DELAY: Duration = Duration::from_secs(300);

/// Pause before retry number `failures` (1 for the first failure in a row).
fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    WRITE_RETRY_DELAY
        .saturating_mul(1 << doublings)
        .min(WRITE_RETRY_MAX_DELAY)
}

/// Writes one line to stderr. Best-effort: `eprintln!` would panic on a closed stderr and kill
/// the writer thread.
fn report_line(line: &str) {
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{line}\n"));
}

type Sink = Box<dyn FnMut(PersistPayload) -> FlameResult<()> + Send>;

enum Command {
    /// Newest live state; written after the debounce window unless superseded.
    Schedule(Arc<Mutex<Option<PersistPayload>>>),
    /// Write this state now (superseding pending state) and reply with the outcome.
    WriteNow(PersistPayload, Sender<FlameResult<()>>),
    /// Write pending text now and reply with the outcome of that write or of an earlier
    /// background failure that has not been reported yet.
    Flush(Sender<FlameResult<()>>),
}

/// Owns the settings-writer thread. Dropping it flushes pending text and joins the thread.
pub struct SettingsWriter {
    tx: Option<Sender<Command>>,
    scheduled: Mutex<Option<Arc<Mutex<Option<PersistPayload>>>>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for SettingsWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsWriter").finish_non_exhaustive()
    }
}

impl SettingsWriter {
    /// Starts a writer that persists to `path` with the production debounce windows.
    #[must_use]
    pub fn spawn(path: std::path::PathBuf) -> Self {
        // Notice of the last failure printed. A write that keeps failing is retried on a timer, so
        // the sink prints each distinct failure once instead of once per attempt.
        let mut reported: Option<String> = None;
        Self::with_sink(
            SETTINGS_IDLE_DEBOUNCE,
            SETTINGS_MAX_DEFER,
            Box::new(move |payload| {
                let (snapshot, clamped) = match payload {
                    PersistPayload::Snapshot(snapshot) => (snapshot, false),
                    PersistPayload::Text(text) => crate::settings::ConfigStore::default()
                        .parse_snapshot_clamped(&text)
                        .unwrap_or_default(),
                };
                if clamped {
                    report_line(
                        "flamewm: out-of-range settings values clamped to supported ranges; unknown keys preserved",
                    );
                }
                match crate::settings::persist_settings(&path, &snapshot) {
                    crate::settings::PersistOutcome::Durable => {
                        if reported.take().is_some() {
                            report_line(
                                "flamewm: settings saved again; the earlier write failure is cleared",
                            );
                        }
                        Ok(())
                    }
                    crate::settings::PersistOutcome::Degraded(notice) => {
                        if reported.as_deref() != Some(notice.as_str()) {
                            report_line(&notice);
                            reported = Some(notice.clone());
                        }
                        Err(FlameError::new(ErrorCode::IoFailure, notice))
                    }
                }
            }),
        )
    }

    /// Starts a writer with explicit windows and sink. Tests use an in-memory sink.
    #[must_use]
    pub fn with_sink(idle: Duration, max_defer: Duration, sink: Sink) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("flamewm-settings-writer".to_owned())
            .spawn(move || run(&rx, idle, max_defer, sink))
            .expect("settings writer thread must start");
        Self {
            tx: Some(tx),
            scheduled: Mutex::new(None),
            thread: Some(thread),
        }
    }

    /// Queues serialized `text` for a debounced write. Never blocks on disk.
    pub fn schedule(&self, text: String) {
        self.schedule_payload(PersistPayload::Text(text));
    }

    /// Queues an already-parsed snapshot for a debounced write. The text form is never built,
    /// so the writer skips both the parse and the second serialization on this path.
    pub fn schedule_snapshot(&self, snapshot: ProductSettings) {
        self.schedule_payload(PersistPayload::Snapshot(snapshot));
    }

    /// Writes serialized `text` before returning. Any pending older state is discarded.
    pub fn write_now(&self, text: String) -> FlameResult<()> {
        self.request(|reply| Command::WriteNow(PersistPayload::Text(text), reply))
    }

    /// Writes an already-parsed snapshot before returning, with the same validation and
    /// degraded-write reporting as the text path but without re-parsing serialized text.
    pub fn write_now_snapshot(&self, snapshot: ProductSettings) -> FlameResult<()> {
        self.request(|reply| Command::WriteNow(PersistPayload::Snapshot(snapshot), reply))
    }

    /// Writes any pending text before returning.
    pub fn flush(&self) -> FlameResult<()> {
        self.request(Command::Flush)
    }

    fn schedule_payload(&self, payload: PersistPayload) {
        if let Some(tx) = &self.tx {
            let mut scheduled = self
                .scheduled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(slot) = scheduled.as_ref() {
                let mut pending = slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if pending.is_some() {
                    *pending = Some(payload);
                    return;
                }
            }
            let slot = Arc::new(Mutex::new(Some(payload)));
            let _ = tx.send(Command::Schedule(Arc::clone(&slot)));
            *scheduled = Some(slot);
        }
    }

    fn request(&self, build: impl FnOnce(Sender<FlameResult<()>>) -> Command) -> FlameResult<()> {
        let Some(tx) = &self.tx else {
            return Ok(());
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        let sent = {
            let mut scheduled = self
                .scheduled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *scheduled = None;
            tx.send(build(reply_tx))
        };
        if sent.is_err() {
            return Err(FlameError::new(
                ErrorCode::IoFailure,
                "settings writer thread is not running",
            ));
        }
        reply_rx.recv().unwrap_or_else(|_| {
            Err(FlameError::new(
                ErrorCode::IoFailure,
                "settings writer thread exited before replying",
            ))
        })
    }
}

impl Drop for SettingsWriter {
    fn drop(&mut self) {
        // Disconnecting the channel makes the thread flush pending text, then exit.
        drop(self.tx.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(rx: &Receiver<Command>, idle: Duration, max_defer: Duration, mut sink: Sink) {
    let mut pending: Option<PersistPayload> = None;
    let mut first_pending = Instant::now();
    let mut last_scheduled = first_pending;
    // Background failure not yet reported to a caller; surfaced by the next flush or write.
    let mut background_error: Option<String> = None;
    // Consecutive failed background attempts; sets the pause before the next retry.
    let mut failures: u32 = 0;

    loop {
        let command = if pending.is_some() {
            let deadline = (last_scheduled + idle).min(first_pending + max_defer);
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(payload) = pending.take() {
                        match sink(payload.clone()) {
                            Ok(()) => {
                                failures = 0;
                                // The file is current again, so an earlier failure no caller has
                                // seen yet is stale and must not surface on the next flush.
                                background_error = None;
                            }
                            Err(error) => {
                                background_error = Some(error.message);
                                failures = failures.saturating_add(1);
                                // Keep the unsaved state and try again after a pause (disk full,
                                // read-only home): dropping it would leave the file stale until the
                                // next edit. The pause doubles with each failure, so a write that
                                // keeps failing wakes less and less often. A newer `Schedule`
                                // replaces it and writes promptly.
                                let later = Instant::now() + retry_delay(failures);
                                first_pending = later;
                                last_scheduled = later;
                                pending = Some(payload);
                            }
                        }
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if let Some(payload) = pending.take()
                        && let Err(error) = sink(payload)
                    {
                        // No caller is left to receive this error once the channel is gone.
                        eprintln!(
                            "flamewm: settings write on shutdown failed: {}",
                            error.message
                        );
                    }
                    return;
                }
            }
        } else {
            match rx.recv() {
                Ok(command) => command,
                Err(_) => return,
            }
        };

        match command {
            Command::Schedule(slot) => {
                let Some(payload) = slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                else {
                    continue;
                };
                // A repeat of the pending state carries no new information. Keeping the original
                // deadline avoids resetting a debounce that is already running, so a burst of
                // identical republishes cannot defer the write or churn the writer thread.
                if pending.as_ref().is_some_and(|pending| pending == &payload) {
                    continue;
                }
                let now = Instant::now();
                if pending.is_none() {
                    first_pending = now;
                }
                last_scheduled = now;
                pending = Some(payload);
            }
            Command::WriteNow(payload, reply) => {
                pending = None;
                let result = sink(payload);
                if result.is_ok() {
                    failures = 0;
                }
                background_error = None;
                let _ = reply.send(result);
            }
            Command::Flush(reply) => {
                let result = match pending.take() {
                    Some(payload) => sink(payload),
                    None => Ok(()),
                };
                if result.is_ok() {
                    failures = 0;
                }
                let result = match (result, background_error.take()) {
                    (Err(error), _) => Err(error),
                    (Ok(()), Some(message)) => Err(FlameError::new(ErrorCode::IoFailure, message)),
                    (Ok(()), None) => Ok(()),
                };
                let _ = reply.send(result);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    type Log = Arc<Mutex<Vec<String>>>;

    fn recording_sink(log: &Log) -> Sink {
        let log = Arc::clone(log);
        Box::new(move |payload| {
            let text = match payload {
                PersistPayload::Snapshot(snapshot) => {
                    crate::settings::ConfigStore::serialize(&snapshot)
                }
                PersistPayload::Text(text) => text,
            };
            log.lock().expect("log").push(text);
            Ok(())
        })
    }

    fn failing_sink() -> Sink {
        Box::new(|_| Err(FlameError::new(ErrorCode::IoFailure, "disk full")))
    }

    #[test]
    fn queued_schedules_use_one_latest_value_slot() {
        let (tx, rx) = mpsc::channel();
        let writer = SettingsWriter {
            tx: Some(tx),
            scheduled: Mutex::new(None),
            thread: None,
        };
        for step in 0..1000 {
            writer.schedule(format!("v{step}"));
        }
        let Command::Schedule(slot) = rx.try_recv().expect("scheduled command") else {
            panic!("expected schedule");
        };
        assert_eq!(
            slot.lock().expect("slot").take(),
            Some(PersistPayload::Text("v999".to_owned()))
        );
        assert!(rx.try_recv().is_err());
        writer.schedule("next".to_owned());
        assert!(matches!(rx.try_recv(), Ok(Command::Schedule(_))));
    }

    #[test]
    fn flush_barrier_separates_schedule_slots_in_submission_order() {
        let (tx, rx) = mpsc::channel();
        let writer = SettingsWriter {
            tx: Some(tx),
            scheduled: Mutex::new(None),
            thread: None,
        };
        writer.schedule("before".to_owned());
        std::thread::scope(|scope| {
            let flush = scope.spawn(|| writer.flush());
            let Command::Schedule(before) = rx.recv().expect("schedule") else {
                panic!("expected schedule");
            };
            let Command::Flush(reply) = rx.recv().expect("flush") else {
                panic!("expected flush");
            };
            writer.schedule("after".to_owned());
            assert_eq!(
                before.lock().expect("slot").take(),
                Some(PersistPayload::Text("before".to_owned()))
            );
            reply.send(Ok(())).expect("flush reply");
            flush.join().expect("flush thread").expect("flush result");
            let Command::Schedule(after) = rx.recv().expect("schedule") else {
                panic!("expected schedule");
            };
            assert_eq!(
                after.lock().expect("slot").take(),
                Some(PersistPayload::Text("after".to_owned()))
            );
        });
    }

    #[test]
    fn burst_of_schedules_coalesces_into_one_write_of_the_newest_text() {
        let log: Log = Arc::default();
        let writer = SettingsWriter::with_sink(
            Duration::from_millis(40),
            Duration::from_secs(5),
            recording_sink(&log),
        );
        for step in 0..20 {
            writer.schedule(format!("v{step}"));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*log.lock().expect("log"), vec!["v19".to_owned()]);
    }

    #[test]
    fn identical_republish_does_not_restart_the_debounce() {
        let log: Log = Arc::default();
        let writer = SettingsWriter::with_sink(
            Duration::from_millis(200),
            Duration::from_secs(5),
            recording_sink(&log),
        );
        writer.schedule("same".to_owned());
        std::thread::sleep(Duration::from_millis(100));
        writer.schedule("same".to_owned());
        // The first deadline still stands: a deduped no-op must not push the write to 300 ms.
        // Assert at 250 ms: 50 ms past the real 200 ms deadline, 50 ms before the broken one.
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(*log.lock().expect("log"), vec!["same".to_owned()]);
        writer.flush().expect("flush");
        assert_eq!(
            *log.lock().expect("log"),
            vec!["same".to_owned()],
            "the no-op did not queue a second write"
        );
    }

    #[test]
    fn continuous_scheduling_is_bounded_by_max_defer() {
        let log: Log = Arc::default();
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(5),
            Duration::from_millis(100),
            recording_sink(&log),
        );
        writer.schedule("first".to_owned());
        std::thread::sleep(Duration::from_millis(30));
        writer.schedule("second".to_owned());
        std::thread::sleep(Duration::from_millis(150));
        // Idle is 5s, so only the max-defer bound can have written; it writes the newest text.
        // Assert at 180 ms: 80 ms past the 100 ms cap, 50 ms past a restarted 130 ms cap.
        assert_eq!(*log.lock().expect("log"), vec!["second".to_owned()]);
    }

    #[test]
    fn flush_writes_pending_text_immediately_and_is_idempotent() {
        let log: Log = Arc::default();
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(5),
            Duration::from_secs(5),
            recording_sink(&log),
        );
        writer.schedule("live".to_owned());
        writer.flush().expect("flush");
        writer.flush().expect("second flush has nothing to write");
        assert_eq!(*log.lock().expect("log"), vec!["live".to_owned()]);
    }

    #[test]
    fn write_now_supersedes_older_pending_text_so_it_never_lands_last() {
        let log: Log = Arc::default();
        let writer = SettingsWriter::with_sink(
            Duration::from_millis(30),
            Duration::from_secs(5),
            recording_sink(&log),
        );
        writer.schedule("stale".to_owned());
        writer.write_now("sync".to_owned()).expect("write_now");
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(*log.lock().expect("log"), vec!["sync".to_owned()]);
    }

    #[test]
    fn drop_flushes_pending_text_before_joining() {
        let log: Log = Arc::default();
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(60),
            Duration::from_secs(60),
            recording_sink(&log),
        );
        writer.schedule("on-exit".to_owned());
        drop(writer);
        assert_eq!(*log.lock().expect("log"), vec!["on-exit".to_owned()]);
    }

    #[test]
    fn write_now_reports_sink_failure_to_the_caller() {
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(5),
            Duration::from_secs(5),
            failing_sink(),
        );
        let error = writer.write_now("x".to_owned()).expect_err("sink failure");
        assert_eq!(error.code, ErrorCode::IoFailure);
    }

    #[test]
    fn background_failure_is_reported_by_the_next_flush_once() {
        let writer = SettingsWriter::with_sink(
            Duration::from_millis(20),
            Duration::from_secs(5),
            failing_sink(),
        );
        writer.schedule("lost".to_owned());
        std::thread::sleep(Duration::from_millis(100));
        assert!(writer.flush().is_err(), "background failure must surface");
        assert!(writer.flush().is_ok(), "failure is reported once");
    }

    #[test]
    fn retry_delay_doubles_from_five_seconds_and_caps_without_overflow() {
        assert_eq!(retry_delay(0), Duration::from_secs(5));
        assert_eq!(retry_delay(1), Duration::from_secs(5));
        assert_eq!(retry_delay(2), Duration::from_secs(10));
        assert_eq!(retry_delay(6), Duration::from_secs(160));
        assert_eq!(retry_delay(7), WRITE_RETRY_MAX_DELAY);
        assert_eq!(retry_delay(u32::MAX), WRITE_RETRY_MAX_DELAY);
    }

    /// Scratch directory under the system temp dir, removed on drop. Tests never touch the real config dir.
    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("flamewm-persist-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A path whose parent is a regular file, so no directory can be created for it. Root cannot bypass this,
    /// unlike a 0o500 directory.
    fn unwritable_path(scratch: &ScratchDir) -> std::path::PathBuf {
        let blocker = scratch.0.join("not-a-dir");
        std::fs::write(&blocker, "blocker").expect("blocker file");
        blocker.join("settings.conf")
    }

    #[test]
    fn write_now_under_unwritable_config_dir_reports_io_failure_and_writes_nothing() {
        let scratch = ScratchDir::new("write-now-blocked");
        let path = unwritable_path(&scratch);
        let writer = SettingsWriter::spawn(path.clone());

        let error = writer
            .write_now("[ui]\n".to_owned())
            .expect_err("unwritable config dir must fail the save");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(scratch.0.join("not-a-dir")).expect("blocker"),
            "blocker"
        );
        // The writer thread survives the failure and keeps reporting it on later requests.
        let again = writer
            .write_now("again".to_owned())
            .expect_err("still unwritable");
        assert_eq!(again.code, ErrorCode::IoFailure);
    }

    #[test]
    fn scheduled_save_under_unwritable_config_dir_surfaces_on_flush() {
        let scratch = ScratchDir::new("scheduled-blocked");
        let path = unwritable_path(&scratch);
        let writer = SettingsWriter::spawn(path);

        writer.schedule("live".to_owned());
        let error = writer
            .flush()
            .expect_err("debounced save failure must surface on flush");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert!(writer.flush().is_ok(), "reported once, then clear");
    }

    #[test]
    fn failed_rename_onto_directory_leaves_no_temp_file_behind() {
        let scratch = ScratchDir::new("rename-onto-dir");
        let path = scratch.0.join("settings.conf");
        std::fs::create_dir(&path).expect("directory at target path");
        let writer = SettingsWriter::spawn(path.clone());

        let error = writer
            .write_now("v".to_owned())
            .expect_err("rename onto a directory must fail");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert!(path.is_dir(), "target left untouched");
        let leftovers = std::fs::read_dir(&scratch.0)
            .expect("scratch listing")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("settings.conf.") && name.ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0, "temp file must be removed on failure");
    }

    #[test]
    fn drop_with_pending_save_to_unwritable_dir_does_not_panic() {
        let scratch = ScratchDir::new("drop-blocked");
        let path = unwritable_path(&scratch);
        let writer = SettingsWriter::spawn(path.clone());
        writer.schedule("on-exit".to_owned());
        drop(writer);
        assert!(!path.exists());
    }
    /// A newer-version live snapshot can carry values outside this version's ranges. The save
    /// path clamps them instead of falling back to defaults, so unknown keys survive the write.
    #[test]
    fn clamped_save_reparse_preserves_unknown_keys_and_newer_revision() {
        let scratch = ScratchDir::new("clamp-unknown");
        let path = scratch.0.join("settings.conf");
        let writer = SettingsWriter::spawn(path.clone());
        let live = "revision=99\naccent=#112233\ntaskbarHeight=200\nfuture.feature=keep-me\n";
        writer.write_now(live.to_owned()).expect("clamped write");

        let text = std::fs::read_to_string(&path).expect("settings written");
        assert!(text.contains("revision=99"), "{text}");
        assert!(text.contains("taskbarHeight=72"), "{text}");
        assert!(text.contains("future.feature=keep-me"), "{text}");

        // The clamped file reloads silently with the unknown key intact: one clean round trip.
        let reloaded = crate::settings::ConfigStore::default()
            .parse_snapshot(&text)
            .expect("clamped file reloads");
        assert_eq!(reloaded.revision, 99);
        assert_eq!(
            reloaded
                .unknown_keys
                .get("future.feature")
                .map(String::as_str),
            Some("keep-me")
        );
    }

    #[test]
    fn strict_file_load_still_rejects_out_of_range_values() {
        let text = "revision=2\ntaskbarHeight=200\n";
        assert!(
            crate::settings::ConfigStore::default()
                .parse_snapshot(text)
                .is_err()
        );
        let (snapshot, clamped) = crate::settings::ConfigStore::default()
            .parse_snapshot_clamped(text)
            .expect("clamped reparse");
        assert!(clamped);
        assert_eq!(snapshot.taskbar_height, 72);
    }

    /// For an already-normalized snapshot the fast path is byte-identical to the old
    /// serialize -> reparse -> serialize round trip, including unknown keys and omitted defaults.
    #[test]
    fn snapshot_payload_persists_byte_identical_settings_text() {
        let scratch = ScratchDir::new("snapshot-bytes");
        let snapshot = crate::settings::ConfigStore::default()
            .parse_snapshot(
                "revision=7\naccent=#112233\ntaskbarHeight=60\nfuture.feature=keep-me\n",
            )
            .expect("seed text");
        let expected = crate::settings::ConfigStore::serialize(&snapshot);

        let sync_path = scratch.0.join("sync.conf");
        let writer = SettingsWriter::spawn(sync_path.clone());
        writer
            .write_now_snapshot(snapshot.clone())
            .expect("snapshot write");
        assert_eq!(
            std::fs::read_to_string(&sync_path).expect("sync bytes"),
            expected,
            "write_now_snapshot changed the persisted bytes"
        );

        let debounced_path = scratch.0.join("debounced.conf");
        let writer = SettingsWriter::spawn(debounced_path.clone());
        writer.schedule_snapshot(snapshot);
        writer.flush().expect("flush debounced snapshot");
        assert_eq!(
            std::fs::read_to_string(&debounced_path).expect("debounced bytes"),
            expected,
            "schedule_snapshot changed the persisted bytes"
        );
    }

    /// The snapshot path deliberately skips parse-time legacy normalization: a caller holding
    /// `renderAcceleration=gpu` with a stored cpu backend keeps that value on disk instead of
    /// having the reparse migrate it away. Callers must pass an already-normalized snapshot.
    #[test]
    fn snapshot_payload_skips_legacy_parse_time_normalization() {
        let scratch = ScratchDir::new("snapshot-no-normalization");
        let path = scratch.0.join("settings.conf");
        let writer = SettingsWriter::spawn(path.clone());
        let snapshot = ProductSettings {
            render_acceleration: "gpu".to_owned(),
            render_backend: "cpu".to_owned(),
            ..ProductSettings::default()
        };
        writer.write_now_snapshot(snapshot).expect("snapshot write");
        let text = std::fs::read_to_string(&path).expect("written");
        assert!(
            text.contains("renderAcceleration=gpu\n"),
            "legacy value must survive without a reparse: {text}"
        );
    }

    /// Invalid input never yields a corrupt or missing settings file: malformed text falls back
    /// to a valid default snapshot, and an invalid snapshot is reported once as a degraded write.
    #[test]
    fn invalid_payloads_never_write_corrupt_settings() {
        let scratch = ScratchDir::new("invalid-payloads");
        let text_path = scratch.0.join("text.conf");
        let writer = SettingsWriter::spawn(text_path.clone());
        writer
            .write_now("this line has no equals sign".to_owned())
            .expect("malformed text must not crash the writer");
        let text = std::fs::read_to_string(&text_path).expect("fallback file written");
        crate::settings::ConfigStore::default()
            .parse_snapshot(&text)
            .expect("fallback file must still be a valid settings file");
        assert!(text.starts_with("revision="));

        let snapshot_path = scratch.0.join("snapshot.conf");
        let writer = SettingsWriter::spawn(snapshot_path.clone());
        let snapshot = ProductSettings {
            taskbar_height: 200,
            ..ProductSettings::default()
        };
        let error = writer
            .write_now_snapshot(snapshot)
            .expect_err("out-of-range snapshot must report a degraded write");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert!(
            !snapshot_path.exists(),
            "invalid snapshot must not be written"
        );
    }
}
