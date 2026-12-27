//! Failure reports, panic boundaries and crash-loop-limited subsystem restarts.
//!
//! This is the typed owner for "something failed and the session kept going". Records are pure
//! values; [`FailureRecord::to_log_line`] is a stable one-line `key=value` serialization and
//! [`append_record`] is the only filesystem write. [`guard`] can keep the process alive only in
//! builds that unwind (tests and debug): the release profile sets `panic = "abort"`, so there
//! [`guard`] is a no-op that only labels the active subsystem. [`install_panic_hook`] records
//! panics, including ones that escape a guard, with the name of the subsystem active on that
//! thread; in release the hook logs the panic and the process then aborts.

use std::any::Any;
use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Instant;

use crate::{ChildExit, ProcessSupervisorPolicy, SupervisorDecision, SupervisorPolicy};
pub use flamewm_api::failure_record::{
    BlastRadius, FailureCode, FailureRecord, format_startup_failure, unix_seconds_now,
};
use flamewm_api::log_cap::generation_path;

/// One startup stage's monotonic timestamp, in milliseconds from the session clock origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageTiming {
    pub stage: String,
    pub elapsed_ms: u64,
}

/// One monotonic timestamp per startup stage. The table is pure: the caller injects elapsed
/// milliseconds from a monotonic clock, just as [`FailureRecord`] injects its wall-clock timestamp.
/// A stage is recorded at most once (the first report wins) and stored values never decrease, so a
/// retried stage or a corrected clock cannot reorder the timeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StageTimingTable {
    timings: Vec<StageTiming>,
}

impl StageTimingTable {
    /// An empty table; no startup stage has been reached yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `elapsed_ms` for `stage`. Returns `true` only when a new entry was added: a second
    /// report for the same stage is ignored, and an elapsed value below the last recorded one is
    /// clamped up to it so the table stays monotonic.
    pub fn note(&mut self, stage: impl Into<String>, elapsed_ms: u64) -> bool {
        let stage = stage.into();
        if self.timings.iter().any(|timing| timing.stage == stage) {
            return false;
        }
        let last_ms = self.timings.last().map_or(0, |timing| timing.elapsed_ms);
        self.timings.push(StageTiming {
            stage,
            elapsed_ms: elapsed_ms.max(last_ms),
        });
        true
    }

    /// Monotonic elapsed time recorded for `stage`, if it was reached.
    #[must_use]
    pub fn elapsed_ms(&self, stage: &str) -> Option<u64> {
        self.timings
            .iter()
            .find(|timing| timing.stage == stage)
            .map(|timing| timing.elapsed_ms)
    }

    /// All recorded timings in the order the stages were noted.
    #[must_use]
    pub fn timings(&self) -> &[StageTiming] {
        &self.timings
    }

    /// Number of stages recorded so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.timings.len()
    }

    /// True when no stage has been recorded yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.timings.is_empty()
    }
}

/// Append one failure record to a log file, creating the file (and its parent directory) if
/// needed. The session log path comes from [`super::session_log_path`]. When the log has reached
/// [`super::LOG_ROTATE_BYTES`] it is capped in place first ([`truncate_if_full`]), so this record
/// starts a fresh bounded log without moving the file away from the writers that still hold it.
/// Failure to write is returned to the caller, never raised as a panic.
pub fn append_record(path: &Path, record: &FailureRecord) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = open_log_no_follow(path)?;
    // A failed cap must not drop the record, so its error is reported only after the write.
    let capped = truncate_if_full(path, &file, super::LOG_ROTATE_BYTES);
    writeln!(file, "{}", record.to_log_line())?;
    capped.map(|_| ())
}

/// Opens the log for append and refuses to follow a symlink at its final component. The `/tmp`
/// fallback is shared between local users, so a planted symlink must never redirect the append.
/// The pre-check gives a clear error everywhere; on Linux `O_NOFOLLOW` (arch-specific value from
/// `flamewm_api::safe_config`) also closes the check-then-open window. New files are created
/// mode 0600.
///
/// # Errors
/// Returns an error when the final component is a symlink or the open fails.
pub fn open_log_no_follow(path: &Path) -> io::Result<fs::File> {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing to follow symlink at {}", path.display()),
        ));
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
        options.custom_flags(flamewm_api::safe_config::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        // A pre-existing file owned by another user (the /tmp fallback is shared) must never be
        // appended to. `/proc/self` is owned by this process's effective uid, so it needs no libc.
        let owner = fs::metadata("/proc/self")?.uid();
        if file.metadata()?.uid() != owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "refusing to append to log not owned by this user: {}",
                    path.display()
                ),
            ));
        }
    }
    Ok(file)
}

/// Caps a log that other writers hold open, once it has reached `cap` bytes. The file is copied to
/// `<path>.1` and `live` is then truncated in place; older generations move one step up first
/// (`KEEP_GENERATIONS` are kept). A rename would leave the session and its children appending to the
/// rotated inode, uncapped, for the rest of the session. Writers open the log for append, so after the
/// truncate their next write lands at offset 0 and no sparse hole is left. Lines written between the
/// copy and the truncate are lost; that keeps the cap hard. `live` must be the open handle for `path`.
/// When `path` no longer names that file, nothing is moved, copied or truncated, and the result is
/// `false`. Rotations of one log take turns on an exclusive `flock` of `live`; the size is checked
/// again under the lock, so a process that waited on a rotation another process already finished
/// does not shift the generations a second time.
///
/// # Errors
/// Returns the first error of the lock, the copy, the shift or the truncate. A copy that fails
/// removes its staged file and leaves every generation and `live` as they were.
pub fn truncate_if_full(path: &Path, live: &fs::File, cap: u64) -> io::Result<bool> {
    if live.metadata()?.len() < cap {
        return Ok(false);
    }
    live.lock()?;
    let rotated = rotate_locked(path, live, cap);
    let _ = live.unlock();
    rotated
}

/// The rotation itself, run while the caller holds the lock on `live`.
fn rotate_locked(path: &Path, live: &fs::File, cap: u64) -> io::Result<bool> {
    if live.metadata()?.len() < cap {
        return Ok(false);
    }
    let mut source = open_log_for_copy(path)?;
    if !same_file(&source, live)? {
        return Ok(false);
    }
    // The copy is staged under its own name and only becomes `.1` after the older generations have
    // shifted, so a copy that fails (a full disk, say) destroys no generation and no log line.
    let staged = staging_path(path);
    if let Err(error) = copy_to_staged(&mut source, &staged) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    let moved = shift_generations(path, flamewm_api::log_cap::KEEP_GENERATIONS)
        .and_then(|()| fs::rename(&staged, generation_path(path, 1)));
    if let Err(error) = moved {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    live.set_len(0)?;
    Ok(true)
}

/// Writes a private copy of `source` to `staged`. A stale file left there by an interrupted rotation
/// is replaced first; the lock held by the caller keeps other rotators away from that name.
fn copy_to_staged(source: &mut fs::File, staged: &Path) -> io::Result<()> {
    if let Err(error) = fs::remove_file(staged)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    let mut copy = create_private_file(staged)?;
    io::copy(source, &mut copy)?;
    Ok(())
}

/// `<path>.tmp`: where a rotation stages its copy before the copy becomes generation 1.
fn staging_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Moves each generation of `path` one step older and drops the oldest, so `.1` is free. Missing
/// generations are skipped. A rename moves a planted link as a link; nothing is followed.
fn shift_generations(path: &Path, keep: u32) -> io::Result<()> {
    let missing_ok = |result: io::Result<()>| match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    };
    missing_ok(fs::remove_file(generation_path(path, keep)))?;
    for n in (1..keep).rev() {
        missing_ok(fs::rename(
            generation_path(path, n),
            generation_path(path, n + 1),
        ))?;
    }
    Ok(())
}

/// Read handle for the copy. A symlink at the final component is refused, as it is for appends.
fn open_log_for_copy(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(flamewm_api::safe_config::O_NOFOLLOW);
    }
    options.open(path)
}

/// Creates the generation exclusively, so a symlink planted at its name is never followed. The new
/// file is private to its owner, as the log is.
fn create_private_file(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

/// Whether two open files refer to the same inode.
fn same_file(a: &fs::File, b: &fs::File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

thread_local! {
    /// Subsystem whose panic boundary is active on this thread; the hook reads it while the
    /// panicking thread is still unwinding.
    static CURRENT_SUBSYSTEM: RefCell<Option<String>> = const { RefCell::new(None) };
}

static HOOK_INSTALLED: Once = Once::new();

fn current_subsystem() -> String {
    CURRENT_SUBSYSTEM.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_else(|| "process".to_owned(), |name| name.clone())
    })
}

fn payload_text(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "panic without a readable message".to_owned()
    }
}

/// Install a panic hook that appends one [`FailureRecord`] with code `panic` to `log_path` for
/// every panic, then calls the previously installed hook. The subsystem is the name passed to the
/// innermost active [`guard`], or `process` for a panic outside any guard. Installation is
/// idempotent: the first call wins, so pass the resolved `session_log_path` once at process start.
/// The hook records the panic and returns, but it does not keep the process alive: in release
/// builds (`panic = "abort"`) the process aborts right after the hook runs. Only unwinding builds
/// let [`guard`] turn a panic into `Err(FailureRecord)`.
pub fn install_panic_hook(log_path: impl Into<PathBuf>) {
    let path = log_path.into();
    HOOK_INSTALLED.call_once(move || {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
            let record = FailureRecord::new(
                current_subsystem(),
                FailureCode::Panic,
                payload_text(info.payload()),
                BlastRadius::default(),
                false,
                unix_seconds_now(),
            );
            let _ = append_record(&path, &record);
            previous(info);
        }));
    });
}

/// Run `operation` behind an unwind boundary, but only in builds that unwind (tests and debug).
/// Release builds set `panic = "abort"`: a panic runs the hook and aborts the process, so this
/// function is a no-op there apart from setting and restoring the subsystem name, and never
/// returns `Err`. Only with unwinding does a panic become `Err(FailureRecord)`, letting the caller
/// start a fallback or skip just this subsystem. The subsystem name is visible to an installed
/// panic hook for the duration of the call; nesting is supported and restores the outer name on
/// return.
pub fn guard<F, T>(subsystem: impl Into<String>, operation: F) -> Result<T, FailureRecord>
where
    F: FnOnce() -> T,
{
    let subsystem = subsystem.into();
    let previous = CURRENT_SUBSYSTEM.with(|slot| slot.borrow_mut().replace(subsystem.clone()));
    let outcome = panic::catch_unwind(AssertUnwindSafe(operation));
    CURRENT_SUBSYSTEM.with(|slot| {
        *slot.borrow_mut() = previous;
    });
    outcome.map_err(|payload| {
        FailureRecord::new(
            subsystem,
            FailureCode::Panic,
            payload_text(payload.as_ref()),
            BlastRadius::default(),
            false,
            unix_seconds_now(),
        )
    })
}

/// Outcome of one subsystem failure under [`RestartPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartDecision {
    /// Restart after this many milliseconds of backoff.
    Restart { delay_ms: u64 },
    /// The crash-loop guard refused another restart; record a [`FailureCode::RestartLimit`].
    GiveUp,
}

/// Crash-loop guard for in-process subsystem restarts. It reuses the session's canonical
/// supervisor policy, so the window and backoff semantics stay identical to child-process
/// supervision. Decisions are clock-injected via [`RestartPolicy::note_failure_at`] for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPolicy {
    supervisor: ProcessSupervisorPolicy,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self::new(5, 60_000)
    }
}

impl RestartPolicy {
    #[must_use]
    pub fn new(maximum_restarts: u8, window_ms: u64) -> Self {
        let policy = SupervisorPolicy {
            maximum_restarts,
            restart_window_ms: window_ms,
            ..SupervisorPolicy::default()
        };
        Self {
            supervisor: ProcessSupervisorPolicy::new(policy),
        }
    }

    pub fn note_failure_at(&mut self, now: Instant) -> RestartDecision {
        let exit = ChildExit::ExitCode(1);
        match self.supervisor.child_exited_at(exit, now) {
            SupervisorDecision::RestartAfter(delay_ms) => RestartDecision::Restart { delay_ms },
            SupervisorDecision::SpawnNow => RestartDecision::Restart { delay_ms: 0 },
            SupervisorDecision::GiveUp | SupervisorDecision::StopCleanly => RestartDecision::GiveUp,
        }
    }

    pub fn note_failure(&mut self) -> RestartDecision {
        self.note_failure_at(Instant::now())
    }

    #[must_use]
    pub const fn restarts(&self) -> u8 {
        self.supervisor.restarts()
    }

    #[must_use]
    pub const fn gave_up(&self) -> bool {
        self.supervisor.gave_up()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn code_strings_are_stable() {
        assert_eq!(FailureCode::Panic.as_str(), "panic");
        assert_eq!(FailureCode::RestartLimit.as_str(), "restart_limit");
        assert_eq!(FailureCode::SubsystemError.as_str(), "subsystem_error");
    }

    #[test]
    fn stage_table_records_one_monotonic_timestamp_per_stage() {
        let mut table = StageTimingTable::new();
        assert_eq!(table.len(), 0);
        assert!(table.note("x11 connect", 12));
        assert!(table.note("window manager", 40));
        assert!(table.note("desktop", 75));
        assert_eq!(table.len(), 3);
        assert!(!table.is_empty());
        assert_eq!(table.elapsed_ms("x11 connect"), Some(12));
        assert_eq!(table.elapsed_ms("window manager"), Some(40));
        assert_eq!(table.elapsed_ms("desktop"), Some(75));
        assert_eq!(table.elapsed_ms("shell"), None);
        assert_eq!(
            table.timings(),
            [
                StageTiming {
                    stage: "x11 connect".into(),
                    elapsed_ms: 12,
                },
                StageTiming {
                    stage: "window manager".into(),
                    elapsed_ms: 40,
                },
                StageTiming {
                    stage: "desktop".into(),
                    elapsed_ms: 75,
                },
            ]
        );
    }

    #[test]
    fn stage_table_keeps_the_first_report_for_a_stage() {
        let mut table = StageTimingTable::new();
        assert!(table.note("desktop", 30));
        assert!(!table.note("desktop", 90));
        assert_eq!(table.len(), 1);
        assert_eq!(table.elapsed_ms("desktop"), Some(30));
    }

    #[test]
    fn stage_table_never_moves_a_timestamp_backwards() {
        let mut table = StageTimingTable::new();
        assert!(table.note("window manager", 50));
        assert!(table.note("desktop", 20));
        assert_eq!(table.elapsed_ms("desktop"), Some(50));
        let elapsed: Vec<u64> = table
            .timings()
            .iter()
            .map(|timing| timing.elapsed_ms)
            .collect();
        assert_eq!(elapsed, [50, 50]);
    }

    #[test]
    fn startup_failure_formats_stage_code_cause_and_blast_radius() {
        let record = format_startup_failure(
            "preflight",
            FailureCode::SubsystemError,
            "preflight failed: no DISPLAY",
            &[],
            &["session"],
            false,
            21,
        );
        assert_eq!(record.stage, "preflight");
        assert_eq!(record.code, FailureCode::SubsystemError);
        assert_eq!(record.cause, "preflight failed: no DISPLAY");
        assert_eq!(record.blast_radius.still_works.len(), 0);
        assert_eq!(record.blast_radius.degraded, ["session"]);
        assert!(!record.fallback_taken);
        assert_eq!(record.timestamp, 21);
        assert_eq!(
            record.to_log_line(),
            "timestamp=21 stage=\"preflight\" code=subsystem_error cause=\"preflight failed: no DISPLAY\" still_works=\"\" degraded=\"session\" fallback_taken=false"
        );
    }

    #[test]
    fn record_serializes_as_one_key_value_line() {
        let record = FailureRecord::new(
            "wm",
            FailureCode::RestartLimit,
            "line one\nline \"two\"",
            BlastRadius::new(["x11", "shell"], ["compositor"]),
            true,
            42,
        );
        assert_eq!(
            record.to_log_line(),
            "timestamp=42 stage=\"wm\" code=restart_limit cause=\"line one\\nline \\\"two\\\"\" still_works=\"x11,shell\" degraded=\"compositor\" fallback_taken=true"
        );
        assert!(!record.to_log_line().contains('\n'));
    }

    #[test]
    fn names_with_delimiters_stay_inside_one_value() {
        let record = FailureRecord::new(
            "panel",
            FailureCode::SubsystemError,
            "back\\slash",
            BlastRadius::new(["dock,tray"], Vec::<&str>::new()),
            false,
            7,
        );
        assert_eq!(
            record.to_log_line(),
            "timestamp=7 stage=\"panel\" code=subsystem_error cause=\"back\\\\slash\" still_works=\"dock\\,tray\" degraded=\"\" fallback_taken=false"
        );
    }

    #[test]
    fn guard_returns_value_when_nothing_panics() {
        assert_eq!(guard("shell", || 40 + 2), Ok(42));
        CURRENT_SUBSYSTEM.with(|slot| assert!(slot.borrow().is_none()));
    }

    #[test]
    fn guard_captures_panic_as_a_failure_record() {
        let result: Result<(), FailureRecord> = guard("panel", || panic!("panel thread died"));
        let record = result.expect_err("the panic is captured");
        assert_eq!(record.stage, "panel");
        assert_eq!(record.code, FailureCode::Panic);
        assert!(record.cause.contains("panel thread died"));
        assert_eq!(record.blast_radius, BlastRadius::default());
        assert!(!record.fallback_taken);
        CURRENT_SUBSYSTEM.with(|slot| assert!(slot.borrow().is_none()));
    }

    #[test]
    fn nested_guard_restores_the_outer_subsystem() {
        let outcome = guard("shell", || {
            assert_eq!(guard("tray", || 1), Ok(1));
            let failed: Result<(), FailureRecord> = guard("dock", || panic!("dock failed"));
            assert_eq!(failed.expect_err("captured").stage, "dock");
            CURRENT_SUBSYSTEM.with(|slot| assert_eq!(slot.borrow().as_deref(), Some("shell")));
        });
        assert!(outcome.is_ok());
        CURRENT_SUBSYSTEM.with(|slot| assert!(slot.borrow().is_none()));
    }

    #[test]
    fn crash_loop_stops_after_the_window_limit() {
        let mut policy = RestartPolicy::new(3, 1_000);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(
            policy.note_failure_at(at(0)),
            RestartDecision::Restart { delay_ms: 500 }
        );
        assert_eq!(
            policy.note_failure_at(at(100)),
            RestartDecision::Restart { delay_ms: 1_000 }
        );
        assert_eq!(
            policy.note_failure_at(at(200)),
            RestartDecision::Restart { delay_ms: 2_000 }
        );
        assert_eq!(policy.note_failure_at(at(300)), RestartDecision::GiveUp);
        assert!(policy.gave_up());
        assert_eq!(policy.restarts(), 3);
    }

    #[test]
    fn a_healthy_window_resets_the_crash_counter() {
        let mut policy = RestartPolicy::new(2, 1_000);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        for ms in [0, 100, 1_100, 1_200] {
            assert!(matches!(
                policy.note_failure_at(at(ms)),
                RestartDecision::Restart { .. }
            ));
        }
        assert_eq!(policy.note_failure_at(at(1_300)), RestartDecision::GiveUp);
        assert_eq!(policy.restarts(), 4);
    }

    #[test]
    fn default_policy_matches_session_supervision() {
        let policy = RestartPolicy::default();
        assert_eq!(policy.restarts(), 0);
        assert!(!policy.gave_up());
    }

    #[test]
    fn append_record_rotates_a_full_log_and_starts_a_fresh_one() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-log-retention-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let path = dir.join("session.log");
        let rotated = super::super::rotated_log_path(&path);
        std::fs::write(&path, vec![b'x'; super::super::LOG_ROTATE_BYTES as usize])
            .expect("seed a full log");
        std::fs::write(&rotated, "stale").expect("seed an old rotation");

        let record = FailureRecord::new(
            "wm",
            FailureCode::Panic,
            "boom",
            BlastRadius::default(),
            false,
            9,
        );
        append_record(&path, &record).expect("append after rotation");

        assert_eq!(
            std::fs::metadata(&rotated)
                .expect("rotated log exists")
                .len(),
            super::super::LOG_ROTATE_BYTES
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("fresh log"),
            format!("{}\n", record.to_log_line())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A writer that opened the log before the cap keeps appending to the live file afterwards. A
    /// rename-based rotation would send those writes to the generation instead.
    #[cfg(unix)]
    #[test]
    fn truncate_if_full_keeps_an_open_writer_on_the_live_file() {
        use std::io::Write as _;

        let dir =
            std::env::temp_dir().join(format!("flamewm-truncate-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let path = dir.join("session.log");
        let mut live = open_log_no_follow(&path).expect("open live log");
        live.write_all(&[b'x'; 64]).expect("fill to the cap");
        std::fs::write(super::super::rotated_log_path(&path), "older\n").expect("old generation");

        assert!(truncate_if_full(&path, &live, 64).expect("cap the full log"));
        assert_eq!(std::fs::metadata(&path).expect("live log").len(), 0);
        assert_eq!(
            std::fs::read_to_string(format!("{}.2", path.display())).expect("shifted generation"),
            "older\n"
        );
        assert_eq!(
            std::fs::metadata(super::super::rotated_log_path(&path))
                .expect("generation")
                .len(),
            64
        );
        writeln!(live, "after").expect("append through the old handle");
        assert_eq!(
            std::fs::read_to_string(&path).expect("live text"),
            "after\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn truncate_if_full_leaves_a_log_under_the_cap_alone() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-truncate-small-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let path = dir.join("session.log");
        std::fs::write(&path, "short\n").expect("seed a small log");
        let live = open_log_no_follow(&path).expect("open live log");

        assert!(!truncate_if_full(&path, &live, 1024).expect("check the small log"));
        assert_eq!(
            std::fs::read_to_string(&path).expect("live text"),
            "short\n"
        );
        assert!(!super::super::rotated_log_path(&path).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A symlink planted at the generation name is replaced, and its target is never written.
    #[cfg(unix)]
    #[test]
    fn truncate_if_full_does_not_write_through_a_planted_generation_symlink() {
        use std::io::Write as _;

        let dir =
            std::env::temp_dir().join(format!("flamewm-truncate-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "keep\n").expect("victim file");
        let path = dir.join("session.log");
        let generation = super::super::rotated_log_path(&path);
        std::os::unix::fs::symlink(&victim, &generation).expect("planted symlink");
        let mut live = open_log_no_follow(&path).expect("open live log");
        live.write_all(&[b'x'; 64]).expect("fill to the cap");

        assert!(truncate_if_full(&path, &live, 64).expect("cap the full log"));
        assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "keep\n");
        assert!(
            !std::fs::symlink_metadata(&generation)
                .expect("generation")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::metadata(&generation).expect("generation").len(),
            64
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_hook_record_text_names_stage_cause_and_blast_radius() {
        let dir = std::env::temp_dir().join(format!("flamewm-panic-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let log = dir.join("session.log");
        install_panic_hook(log.clone());
        assert!(
            std::panic::catch_unwind(|| {
                panic!("hook record boom");
            })
            .is_err()
        );
        let contents = std::fs::read_to_string(&log).expect("panic record file");
        let line = contents
            .lines()
            .find(|line| line.contains("cause=\"hook record boom\""))
            .expect("the installed hook recorded the panic");
        assert!(line.contains("stage=\"process\""), "{line}");
        assert!(line.contains("code=panic"), "{line}");
        assert!(line.contains("cause=\"hook record boom\""), "{line}");
        assert!(line.contains("still_works=\"\""), "{line}");
        assert!(line.contains("degraded=\"\""), "{line}");
        assert!(line.ends_with("fallback_taken=false"), "{line}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn symlink_test_record() -> FailureRecord {
        FailureRecord::at_now(
            "pam",
            FailureCode::SubsystemError,
            "symlink probe",
            BlastRadius::default(),
            false,
        )
    }

    /// A planted symlink at the log path must be refused, and its target must not be appended to.
    #[cfg(unix)]
    #[test]
    fn append_record_refuses_a_planted_symlink_and_leaves_its_target_alone() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-symlink-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "keep\n").expect("victim file");
        let log = dir.join("session.log");
        std::os::unix::fs::symlink(&victim, &log).expect("planted symlink");

        let error = append_record(&log, &symlink_test_record())
            .expect_err("a symlink at the log path must be refused");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "keep\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dangling symlink must not let the open create the target file either.
    #[cfg(unix)]
    #[test]
    fn append_record_does_not_create_a_symlink_target() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-symlink-dangling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let target = dir.join("created-by-follow.txt");
        let log = dir.join("session.log");
        std::os::unix::fs::symlink(&target, &log).expect("planted symlink");

        assert!(append_record(&log, &symlink_test_record()).is_err());
        assert!(!target.exists(), "the symlink target must not be created");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new log is created private to its owner, never world-readable.
    #[cfg(unix)]
    #[test]
    fn append_record_creates_the_log_mode_0600() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = std::env::temp_dir().join(format!("flamewm-log-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        let log = dir.join("session.log");

        append_record(&log, &symlink_test_record()).expect("append to fresh log");
        let mode = std::fs::metadata(&log)
            .expect("log metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
