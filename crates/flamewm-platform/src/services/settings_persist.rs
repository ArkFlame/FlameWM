//! Trailing-edge debounced writer for the settings file.
//!
//! Live settings state is committed in memory by `SettingsService`; this writer only decides when
//! that text reaches disk. A burst of `schedule` calls (a slider drag) collapses into one atomic
//! write of the newest state, issued once the burst has been quiet for [`SETTINGS_IDLE_DEBOUNCE`]
//! or has run for [`SETTINGS_MAX_DEFER`]. The write deadlines are due times on the shared
//! `flamewm_api::disk_io` worker, so this module starts no thread of its own and an idle compositor
//! wakes for nothing. A write that keeps failing retries on a capped exponential backoff (see
//! [`WRITE_RETRY_MAX_DELAY`]) and reports each distinct failure once, plus one line when it recovers.
//!
//! Writes are serialized by one sink lock, and each write takes the newest pending state under it,
//! so a stale debounced write can never land after a newer one. A `write_now` that lands supersedes
//! older pending state; one that fails keeps it for the retry, because callers commit a change in
//! memory only after its write succeeds, so the file must keep matching the older text. [`flush`]
//! writes pending state on the caller's thread and returns its outcome, which is how logout makes
//! the settings durable.
//!
//! Each write merges with the file as it is on disk (see `persist_settings`), so an edit another
//! process made since this process last synced survives. A write whose queue submission `disk_io`
//! refuses stays pending and is queued again by the next schedule or flush.
//!
//! [`flush`]: SettingsWriter::flush

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use flamewm_api::disk_io::{self, Job};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::settings::{ConfigStore, ProductSettings};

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

/// Pause before the first retry of a failed write. Each further consecutive failure doubles it,
/// up to [`WRITE_RETRY_MAX_DELAY`].
const WRITE_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Longest pause between retries while a write keeps failing (read-only home, full disk).
const WRITE_RETRY_MAX_DELAY: Duration = Duration::from_secs(300);
/// Owner label for `disk_io` jobs, used in its failure logs.
const OWNER: &str = "settings";

/// Pause before retry number `failures` (1 for the first failure in a row).
fn retry_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    WRITE_RETRY_DELAY
        .saturating_mul(1 << doublings)
        .min(WRITE_RETRY_MAX_DELAY)
}

/// Writes one line to stderr. Best-effort: `eprintln!` would panic on a closed stderr and kill
/// the worker.
fn report_line(line: &str) {
    let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{line}\n"));
}

type Sink = Box<dyn FnMut(PersistPayload) -> FlameResult<()> + Send>;

/// Debounce windows of one writer.
#[derive(Debug, Clone, Copy)]
struct Windows {
    idle: Duration,
    max_defer: Duration,
}

struct State {
    /// Newest state not yet written.
    pending: Option<PersistPayload>,
    /// When the current burst's first change arrived, or when the pending retry was set.
    first_pending: Instant,
    /// When the pending state last changed.
    last_scheduled: Instant,
    /// Consecutive failed writes; sets the pause before the next retry.
    failures: u32,
    /// Background failure that no caller has received yet.
    background_error: Option<String>,
    /// The last attempt to queue the pending write was refused by `disk_io`. The next schedule or
    /// flush queues it again, even when the state is unchanged.
    unarmed: bool,
}

impl State {
    /// When the pending state is due: quiet for `idle` since its last change, or `max_defer` since
    /// its first.
    fn deadline(&self, windows: Windows) -> Instant {
        (self.last_scheduled + windows.idle).min(self.first_pending + windows.max_defer)
    }

    /// Records a failed write of `payload` and returns when to try again. The payload is kept only
    /// when nothing newer is pending: a newer state is already armed and must not be replaced.
    fn keep_for_retry(&mut self, payload: PersistPayload, windows: Windows) -> Instant {
        self.failures = self.failures.saturating_add(1);
        if self.pending.is_none() {
            let later = Instant::now() + retry_delay(self.failures);
            self.first_pending = later;
            self.last_scheduled = later;
            self.pending = Some(payload);
        }
        self.deadline(windows)
    }
}

/// State shared by a writer and the `disk_io` jobs that write for it.
struct Shared {
    /// Identifies this writer's job in the `disk_io` queue. It is the settings path for
    /// [`SettingsWriter::spawn`], and a unique name for [`SettingsWriter::with_sink`].
    key: PathBuf,
    windows: Windows,
    /// Serializes writes. Held from taking the pending state to that write's outcome.
    sink: Mutex<Sink>,
    state: Mutex<State>,
    /// Makes the next queue submission fail, so tests can exercise the refused-submission path.
    #[cfg(test)]
    refuse_queue: std::sync::atomic::AtomicBool,
}

impl Shared {
    fn lock_sink(&self) -> MutexGuard<'_, Sink> {
        self.sink.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A `disk_io` job that writes whatever is pending when it runs.
    fn job(self: &Arc<Self>) -> Job {
        let shared = Arc::clone(self);
        Box::new(move || {
            shared.write_due();
            Ok(())
        })
    }

    /// Queues a write (debounced or retry) for `due`. Never runs inline, so a full queue cannot
    /// recurse or block the caller. A refused submission leaves the state pending and unarmed; the
    /// next schedule or flush queues it again. The module starts no timer, so a refused write waits
    /// for that call rather than for a clock.
    fn arm_retry(self: &Arc<Self>, due: Instant) {
        let refused = self.try_queue(due).is_err();
        self.lock_state().unarmed = refused;
    }

    fn try_queue(self: &Arc<Self>, due: Instant) -> Result<(), Job> {
        #[cfg(test)]
        {
            if self.refuse_queue.load(Ordering::SeqCst) {
                return Err(self.job());
            }
        }
        disk_io::try_submit_at(due, self.key.clone(), OWNER, self.job())
    }

    /// Writes `payload` through the sink. On failure the payload stays pending for a retry.
    fn write_or_keep(
        self: &Arc<Self>,
        sink: &mut Sink,
        payload: PersistPayload,
    ) -> FlameResult<()> {
        match sink(payload.clone()) {
            Ok(()) => {
                self.lock_state().failures = 0;
                Ok(())
            }
            Err(error) => {
                let due = self.lock_state().keep_for_retry(payload, self.windows);
                self.arm_retry(due);
                Err(error)
            }
        }
    }

    /// Body of a `disk_io` job: writes the pending state if one is still there. Its outcome goes to
    /// `background_error` for the next flush, and the `disk_io` job itself always succeeds.
    fn write_due(self: &Arc<Self>) {
        let mut sink = self.lock_sink();
        let taken = self.lock_state().pending.take();
        let Some(payload) = taken else {
            return;
        };
        let outcome = self.write_or_keep(&mut sink, payload);
        self.lock_state().background_error = outcome.err().map(|error| error.message);
    }
}

/// Owns the debounced settings writer. Dropping it writes any pending state.
pub struct SettingsWriter {
    shared: Arc<Shared>,
    /// Settings text this process last synced with, in serialized form. The sink merges each save
    /// against it (see `persist_settings`); shared with the sink, which updates it after each write.
    base: Arc<Mutex<Option<String>>>,
    /// Keys this process set or reset since its last successful write (see [`SettingsWriter::mark_dirty`]).
    /// The sink takes them for each write and puts them back when the write fails.
    dirty: Arc<Mutex<BTreeSet<String>>>,
}

impl std::fmt::Debug for SettingsWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsWriter").finish_non_exhaustive()
    }
}

static NEXT_WRITER_KEY: AtomicU64 = AtomicU64::new(0);

impl SettingsWriter {
    /// Starts a writer that persists to `path` with the production debounce windows.
    #[must_use]
    pub fn spawn(path: PathBuf) -> Self {
        // Notice of the last failure printed. A write that keeps failing is retried on a timer, so
        // the sink prints each distinct failure once instead of once per attempt.
        let mut reported: Option<String> = None;
        let key = path.clone();
        let base: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let sink_base = Arc::clone(&base);
        let dirty: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));
        let sink_dirty = Arc::clone(&dirty);
        Self::build(
            key,
            Windows {
                idle: SETTINGS_IDLE_DEBOUNCE,
                max_defer: SETTINGS_MAX_DEFER,
            },
            Box::new(move |payload| {
                let (snapshot, clamped) = match payload {
                    PersistPayload::Snapshot(snapshot) => (snapshot, false),
                    PersistPayload::Text(text) => {
                        match ConfigStore::default().parse_snapshot_clamped(&text) {
                            Ok(parsed) => parsed,
                            // Text that does not parse is refused, never replaced by defaults: a default
                            // snapshot would merge over the settings on disk and drop the keys it holds.
                            Err(error) => {
                                let notice =
                                    crate::settings::degraded_notice(&path, &error.message);
                                if reported.as_deref() != Some(notice.as_str()) {
                                    report_line(&notice);
                                    reported = Some(notice.clone());
                                }
                                return Err(FlameError::new(ErrorCode::InvalidArgument, notice));
                            }
                        }
                    }
                };
                if clamped {
                    report_line(
                        "flamewm: out-of-range settings values clamped to supported ranges; unknown keys preserved",
                    );
                }
                // Held across the write: `adopt_base` is the only other user and runs at load time.
                let mut base = sink_base.lock().unwrap_or_else(PoisonError::into_inner);
                // Taken, not copied: a key marked while this write runs stays for the next write.
                let dirty_now =
                    std::mem::take(&mut *sink_dirty.lock().unwrap_or_else(PoisonError::into_inner));
                let outcome = crate::settings::persist_settings(
                    &path,
                    &snapshot,
                    base.as_deref(),
                    &dirty_now,
                );
                match outcome {
                    crate::settings::PersistOutcome::Durable => {
                        // The base is this snapshot, not the merged file. A key the merge took from disk
                        // still equals this snapshot's value, so the next save takes the disk value
                        // again instead of reverting another process's edit.
                        *base = Some(ConfigStore::serialize(&snapshot));
                        if reported.take().is_some() {
                            report_line(
                                "flamewm: settings saved again; the earlier write failure is cleared",
                            );
                        }
                        Ok(())
                    }
                    crate::settings::PersistOutcome::Degraded(notice) => {
                        // The explicit changes were not written: they stay dirty for the retry.
                        sink_dirty
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .extend(dirty_now);
                        if reported.as_deref() != Some(notice.as_str()) {
                            report_line(&notice);
                            reported = Some(notice.clone());
                        }
                        Err(FlameError::new(ErrorCode::IoFailure, notice))
                    }
                }
            }),
            base,
            dirty,
        )
    }

    /// Starts a writer with explicit windows and sink. Tests use an in-memory sink.
    #[must_use]
    pub fn with_sink(idle: Duration, max_defer: Duration, sink: Sink) -> Self {
        let id = NEXT_WRITER_KEY.fetch_add(1, Ordering::Relaxed);
        let key = PathBuf::from(format!("flamewm-settings-writer-{id}"));
        Self::build(
            key,
            Windows { idle, max_defer },
            sink,
            Arc::new(Mutex::new(None)),
            Arc::new(Mutex::new(BTreeSet::new())),
        )
    }

    fn build(
        key: PathBuf,
        windows: Windows,
        sink: Sink,
        base: Arc<Mutex<Option<String>>>,
        dirty: Arc<Mutex<BTreeSet<String>>>,
    ) -> Self {
        let now = Instant::now();
        Self {
            shared: Arc::new(Shared {
                key,
                windows,
                sink: Mutex::new(sink),
                state: Mutex::new(State {
                    pending: None,
                    first_pending: now,
                    last_scheduled: now,
                    failures: 0,
                    background_error: None,
                    unarmed: false,
                }),
                #[cfg(test)]
                refuse_queue: std::sync::atomic::AtomicBool::new(false),
            }),
            base,
            dirty,
        }
    }

    /// Records `snapshot` as the state this process is in sync with. Called when settings are loaded
    /// from disk, so the next save writes only the keys changed after this point and keeps the
    /// other keys as they are on disk.
    pub fn adopt_base(&self, snapshot: &ProductSettings) {
        let text = ConfigStore::serialize(snapshot);
        *self.base.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
    }

    /// Records keys this process explicitly set or reset, including a reset of a key that already
    /// holds its default. The next write takes them and writes them over the file's value even when
    /// another process wrote the same key since the last sync (see `merge_settings_text`). A write that
    /// fails keeps them, so they are retried with the pending state.
    pub fn mark_dirty(&self, keys: BTreeSet<String>) {
        if keys.is_empty() {
            return;
        }
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(keys);
    }

    /// Queues serialized `text` for a debounced write. Never blocks on disk and never writes on the
    /// caller: if the background queue is full, the text stays pending for the next schedule or flush.
    pub fn schedule(&self, text: String) {
        self.schedule_payload(PersistPayload::Text(text));
    }

    /// Queues an already-parsed snapshot for a debounced write. The text form is never built,
    /// so the writer skips both the parse and the second serialization on this path.
    pub fn schedule_snapshot(&self, snapshot: ProductSettings) {
        self.schedule_payload(PersistPayload::Snapshot(snapshot));
    }

    /// Writes serialized `text` before returning. Pending older state is discarded only when this
    /// write lands; if it fails, that older state stays pending for the retry.
    pub fn write_now(&self, text: String) -> FlameResult<()> {
        self.write_now_payload(PersistPayload::Text(text))
    }

    /// Writes an already-parsed snapshot before returning, with the same validation and
    /// degraded-write reporting as the text path but without re-parsing serialized text.
    pub fn write_now_snapshot(&self, snapshot: ProductSettings) -> FlameResult<()> {
        self.write_now_payload(PersistPayload::Snapshot(snapshot))
    }

    /// Writes any pending state before returning. Also reports a background failure that no caller
    /// has seen yet, once.
    pub fn flush(&self) -> FlameResult<()> {
        let shared = &self.shared;
        let mut guard = shared.lock_sink();
        let taken = shared.lock_state().pending.take();
        let result = match taken {
            Some(payload) => {
                let outcome = shared.write_or_keep(&mut guard, payload);
                // A successful write supersedes any background failure stored before it.
                if outcome.is_ok() {
                    shared.lock_state().background_error = None;
                }
                outcome
            }
            None => Ok(()),
        };
        let background = shared.lock_state().background_error.take();
        match (result, background) {
            (Err(error), _) => Err(error),
            (Ok(()), Some(message)) => Err(FlameError::new(ErrorCode::IoFailure, message)),
            (Ok(()), None) => Ok(()),
        }
    }

    fn schedule_payload(&self, payload: PersistPayload) {
        let shared = &self.shared;
        let now = Instant::now();
        let due = {
            let mut state = shared.lock_state();
            if state.pending.as_ref() == Some(&payload) {
                // A repeat of the pending state carries no new information. Keeping the running
                // deadline avoids restarting a debounce that is already running. A refused queue
                // submission is still attempted again below, with that same deadline.
                if !state.unarmed {
                    return;
                }
            } else {
                if state.pending.is_none() {
                    state.first_pending = now;
                }
                state.last_scheduled = now;
                state.pending = Some(payload);
            }
            state.deadline(shared.windows)
        };
        shared.arm_retry(due);
    }

    fn write_now_payload(&self, payload: PersistPayload) -> FlameResult<()> {
        let shared = &self.shared;
        let mut guard = shared.lock_sink();
        // The older pending state is superseded only when this write lands.
        let superseded = shared.lock_state().pending.take();
        let sink: &mut Sink = &mut guard;
        let result = sink(payload);
        let retry = {
            let mut state = shared.lock_state();
            state.background_error = None;
            match (&result, superseded) {
                (Ok(()), _) => {
                    state.failures = 0;
                    None
                }
                (Err(_), Some(older)) => Some(state.keep_for_retry(older, shared.windows)),
                (Err(_), None) => None,
            }
        };
        drop(guard);
        if let Some(due) = retry {
            shared.arm_retry(due);
        }
        result
    }
}

impl Drop for SettingsWriter {
    fn drop(&mut self) {
        // Writes pending state now. A retry still queued after this finds nothing pending, or
        // retries on its own schedule.
        if let Err(error) = self.flush() {
            flamewm_api::diag_eprintln!(
                "flamewm: settings write on shutdown failed: {}",
                error.message
            );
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
    fn keep_for_retry_restores_payload_only_when_nothing_newer_is_pending() {
        let windows = Windows {
            idle: Duration::from_secs(1),
            max_defer: Duration::from_secs(2),
        };
        let now = Instant::now();
        let mut state = State {
            pending: None,
            first_pending: now,
            last_scheduled: now,
            failures: 0,
            background_error: None,
            unarmed: false,
        };
        let due = state.keep_for_retry(PersistPayload::Text("old".to_owned()), windows);
        assert_eq!(state.pending, Some(PersistPayload::Text("old".to_owned())));
        assert_eq!(state.failures, 1);
        assert!(due > now, "the retry waits for the backoff");

        state.pending = Some(PersistPayload::Text("newer".to_owned()));
        state.keep_for_retry(PersistPayload::Text("older".to_owned()), windows);
        assert_eq!(
            state.pending,
            Some(PersistPayload::Text("newer".to_owned())),
            "a newer state is never replaced by an older one"
        );
        assert_eq!(state.failures, 2);
    }

    #[test]
    fn identical_pending_state_is_not_queued_twice() {
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(60),
            Duration::from_secs(60),
            failing_sink(),
        );
        writer.schedule("same".to_owned());
        let first_due = writer.shared.lock_state().deadline(writer.shared.windows);
        writer.schedule("same".to_owned());
        let second_due = writer.shared.lock_state().deadline(writer.shared.windows);
        assert_eq!(first_due, second_due, "a repeat keeps the running deadline");
        // Stop the 60 s job from outliving the test: discard the pending state before drop.
        writer.shared.lock_state().pending = None;
    }

    #[test]
    fn refused_queue_submission_stays_pending_and_is_retried_by_the_next_schedule() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let writer =
            SettingsWriter::with_sink(Duration::ZERO, Duration::ZERO, recording_sink(&log));

        writer.shared.refuse_queue.store(true, Ordering::SeqCst);
        writer.schedule("refused".to_owned());
        assert!(
            writer.shared.lock_state().unarmed,
            "a refused submission is recorded as unarmed"
        );
        assert!(
            log.lock().expect("log").is_empty(),
            "a refused schedule never writes on the caller"
        );

        // The same text again is not a new change, but it must still queue the refused write.
        writer.shared.refuse_queue.store(false, Ordering::SeqCst);
        writer.schedule("refused".to_owned());
        assert!(
            !writer.shared.lock_state().unarmed,
            "the repeat queues the pending write"
        );
        writer.flush().expect("flush writes the pending text");
        assert_eq!(*log.lock().expect("log"), vec!["refused".to_owned()]);
    }

    #[test]
    fn refused_queue_submission_is_still_written_by_flush() {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let writer =
            SettingsWriter::with_sink(Duration::ZERO, Duration::ZERO, recording_sink(&log));

        writer.shared.refuse_queue.store(true, Ordering::SeqCst);
        writer.schedule("kept".to_owned());
        writer.flush().expect("flush");
        assert_eq!(*log.lock().expect("log"), vec!["kept".to_owned()]);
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
    fn failed_write_now_keeps_older_pending_text_for_the_retry() {
        // The older text is committed in memory. Callers do not commit a rejected change, so the
        // newer "bad" text must never land and the older text must survive the failed write.
        let log: Log = Arc::default();
        let sink_log = Arc::clone(&log);
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(60),
            Duration::from_secs(60),
            Box::new(move |payload| {
                let PersistPayload::Text(text) = payload else {
                    return Ok(());
                };
                if text == "bad" {
                    return Err(FlameError::new(ErrorCode::IoFailure, "disk full"));
                }
                sink_log.lock().expect("log").push(text);
                Ok(())
            }),
        );
        writer.schedule("old".to_owned());
        assert!(
            writer.write_now("bad".to_owned()).is_err(),
            "newer write fails"
        );
        writer.flush().expect("older pending text is still written");
        assert_eq!(*log.lock().expect("log"), vec!["old".to_owned()]);
    }

    #[test]
    fn failed_flush_keeps_pending_text_for_the_retry() {
        let log: Log = Arc::default();
        let sink_log = Arc::clone(&log);
        let failing = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let sink_failing = Arc::clone(&failing);
        let writer = SettingsWriter::with_sink(
            Duration::from_secs(60),
            Duration::from_secs(60),
            Box::new(move |payload| {
                if sink_failing.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(FlameError::new(ErrorCode::IoFailure, "disk full"));
                }
                let PersistPayload::Text(text) = payload else {
                    return Ok(());
                };
                sink_log.lock().expect("log").push(text);
                Ok(())
            }),
        );
        writer.schedule("live".to_owned());
        assert!(writer.flush().is_err(), "failed flush reports its error");
        assert!(log.lock().expect("log").is_empty());
        failing.store(false, std::sync::atomic::Ordering::SeqCst);
        writer.flush().expect("retained pending text is written");
        assert_eq!(*log.lock().expect("log"), vec!["live".to_owned()]);
    }

    #[test]
    fn drop_flushes_pending_text() {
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
    fn background_failure_is_superseded_by_the_flush_that_lands_the_retry() {
        // Only the first attempt fails. The background write fails, then the flush retries and
        // lands. A durable write supersedes the stored background failure, so the flush is Ok.
        let log: Log = Arc::default();
        let sink_log = Arc::clone(&log);
        let mut attempts = 0;
        let writer = SettingsWriter::with_sink(
            Duration::from_millis(20),
            Duration::from_secs(5),
            Box::new(move |payload| {
                attempts += 1;
                if attempts == 1 {
                    return Err(FlameError::new(ErrorCode::IoFailure, "disk full"));
                }
                let PersistPayload::Text(text) = payload else {
                    return Ok(());
                };
                sink_log.lock().expect("log").push(text);
                Ok(())
            }),
        );
        writer.schedule("kept".to_owned());
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            writer.flush().is_ok(),
            "the retry landed, so the stored background failure is superseded"
        );
        assert!(writer.flush().is_ok(), "nothing left to report");
        assert_eq!(*log.lock().expect("log"), vec!["kept".to_owned()]);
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

    /// Text the writer accepts: text that does not parse is refused before any IO, which is not the
    /// failure these tests exercise.
    fn valid_text() -> String {
        ConfigStore::serialize(&ProductSettings::default())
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
            .write_now(valid_text())
            .expect_err("unwritable config dir must fail the save");
        assert_eq!(error.code, ErrorCode::IoFailure);
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(scratch.0.join("not-a-dir")).expect("blocker"),
            "blocker"
        );
        // The writer survives the failure and keeps reporting it on later requests.
        let again = writer
            .write_now(valid_text())
            .expect_err("still unwritable");
        assert_eq!(again.code, ErrorCode::IoFailure);
    }

    #[test]
    fn scheduled_save_under_unwritable_config_dir_surfaces_on_flush() {
        let scratch = ScratchDir::new("scheduled-blocked");
        let path = unwritable_path(&scratch);
        let writer = SettingsWriter::spawn(path);

        writer.schedule(valid_text());
        let error = writer
            .flush()
            .expect_err("debounced save failure must surface on flush");
        assert_eq!(error.code, ErrorCode::IoFailure);
        // The state stays pending, so the path still fails on the next attempt, and nothing is lost.
        assert!(
            writer.flush().is_err(),
            "still unwritable, so retained state fails again"
        );
    }

    #[test]
    fn failed_rename_onto_directory_leaves_no_temp_file_behind() {
        let scratch = ScratchDir::new("rename-onto-dir");
        let path = scratch.0.join("settings.conf");
        std::fs::create_dir(&path).expect("directory at target path");
        let writer = SettingsWriter::spawn(path.clone());

        let error = writer
            .write_now(valid_text())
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
        assert!(text.contains("taskbarHeight=80"), "{text}");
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
        assert_eq!(snapshot.taskbar_height, 80);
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
            render_backend: "opengl".to_owned(),
            ..ProductSettings::default()
        };
        writer.write_now_snapshot(snapshot).expect("snapshot write");
        let text = std::fs::read_to_string(&path).expect("written");
        assert!(
            text.contains("renderAcceleration=gpu\n"),
            "legacy value must survive without a reparse: {text}"
        );
    }

    /// Invalid input never yields a corrupt or missing settings file: malformed text is refused and
    /// leaves the file as it was, and an invalid snapshot is reported once as a degraded write.
    #[test]
    fn invalid_payloads_never_write_corrupt_settings() {
        let scratch = ScratchDir::new("invalid-payloads");
        let text_path = scratch.0.join("text.conf");
        let seeded = "revision=7\ncustom.key=5\n";
        std::fs::write(&text_path, seeded).expect("seed settings");
        let writer = SettingsWriter::spawn(text_path.clone());
        let error = writer
            .write_now("this line has no equals sign".to_owned())
            .expect_err("malformed text must be refused, not replaced by defaults");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(
            std::fs::read_to_string(&text_path).expect("settings still readable"),
            seeded,
            "a refused text write must not touch the file"
        );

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

    #[test]
    fn marked_reset_is_written_over_another_process_value() {
        let scratch = ScratchDir::new("dirty-reset");
        let path = scratch.0.join("settings.conf");
        let defaults = ProductSettings::default();
        let base = crate::settings::ConfigStore::serialize(&defaults);
        std::fs::write(&path, format!("{base}custom.key=5\n")).expect("other process write");

        let writer = SettingsWriter::spawn(path.clone());
        writer.adopt_base(&defaults);
        writer.mark_dirty(BTreeSet::from(["custom.key".to_owned()]));
        writer
            .write_now_snapshot(defaults)
            .expect("the explicit reset must be written");
        let saved = std::fs::read_to_string(&path).expect("settings");
        assert!(!saved.contains("custom.key="), "saved: {saved}");
    }
}
