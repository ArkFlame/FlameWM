//! flamewm-debug: rate-limited per-process debug log writer. No async runtime.
//!
//! Files live under `$FLAMEWM_DEBUG_DIR/<name>.log` (default `<cwd>/.debug`).
//! Logging is active only when `FLAMEWM_DEBUG=1` is set in the environment.
//! Each file caps at 1 MiB; once capped a single `CAP` marker line is
//! appended and further lines are dropped. Cooldowns are keyed by
//! [`DebugEventId`] and checked before the message closure runs, so
//! suppressed events cost nothing. Never pass secrets: [`init_process`]
//! writes only `process` name + `pid` in its session header.

pub mod log_limit;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Rate-limit key. The inner `&'static str` is the stable event name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DebugEventId(pub &'static str);

/// icon.service.summary event; call sites pass `ICON_SERVICE_SUMMARY_COOLDOWN`.
pub const ICON_SERVICE_SUMMARY: DebugEventId = DebugEventId("icon.service.summary");
/// Default cooldown for [`ICON_SERVICE_SUMMARY`]; enforced via `emit` arg.
pub const ICON_SERVICE_SUMMARY_COOLDOWN: Duration = Duration::from_millis(5000);
/// icon.resolve.result event; call sites pass `ICON_RESOLVE_RESULT_COOLDOWN`.
pub const ICON_RESOLVE_RESULT: DebugEventId = DebugEventId("icon.resolve.result");
/// Default cooldown for [`ICON_RESOLVE_RESULT`]; enforced via `emit` arg.
pub const ICON_RESOLVE_RESULT_COOLDOWN: Duration = Duration::from_millis(1000);
/// icon.fallback event; call sites pass `ICON_FALLBACK_COOLDOWN`.
pub const ICON_FALLBACK: DebugEventId = DebugEventId("icon.fallback");
/// Default cooldown for [`ICON_FALLBACK`]; enforced via `emit` arg.
pub const ICON_FALLBACK_COOLDOWN: Duration = Duration::from_millis(1000);
/// icon.apply.summary event; call sites pass `ICON_APPLY_SUMMARY_COOLDOWN`.
pub const ICON_APPLY_SUMMARY: DebugEventId = DebugEventId("icon.apply.summary");
/// Default cooldown for [`ICON_APPLY_SUMMARY`]; enforced via `emit` arg.
pub const ICON_APPLY_SUMMARY_COOLDOWN: Duration = Duration::from_millis(5000);
/// wm.resize.summary event; call sites pass `WM_RESIZE_SUMMARY_COOLDOWN`.
// Kept for J15 migration; prefer `wm.frame.*` ids for new code.
pub const WM_RESIZE_SUMMARY: DebugEventId = DebugEventId("wm.resize.summary");
/// Default cooldown for [`WM_RESIZE_SUMMARY`]; enforced via `emit` arg.
pub const WM_RESIZE_SUMMARY_COOLDOWN: Duration = Duration::from_secs(1);
/// Maximum bytes per log file before the CAP marker + drop behaviour.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// New `wm.frame.*` ids. Static `&'static str` only (profiler/arch-guard).
macro_rules! frame_ids {
    ($(($sym:ident, $name:literal)),* $(,)?) => {
        $(pub const $sym: DebugEventId = DebugEventId($name);)*
    };
}

frame_ids!(
    (WM_FRAME_EVENT_DISPATCH, "wm.frame.event.dispatch"),
    (WM_FRAME_GEOMETRY_PLAN, "wm.frame.geometry.plan"),
    (
        WM_FRAME_GEOMETRY_MOVE_NATIVE,
        "wm.frame.geometry.move_native"
    ),
    (
        WM_FRAME_GEOMETRY_RESIZE_NATIVE,
        "wm.frame.geometry.resize_native"
    ),
    (WM_FRAME_GRAB, "wm.frame.grab"),
    (WM_FRAME_MOVE_COMMITS, "wm.frame.move.commits"),
    (WM_FRAME_GRAB_FAIL, "wm.frame.grab.fail"),
    (WM_CONFIGURE_SUMMARY, "wm.configure.summary"),
    (WM_CONFIGURE_MISMATCH, "wm.configure.mismatch"),
);

struct State {
    /// Resolved log file for this process (None = unknown process name).
    file: Option<PathBuf>,
    /// Open append handle for `file`, opened on the first write and reopened by
    /// `follow_live_file` when the name no longer refers to the file it holds.
    handle: Option<fs::File>,
    /// `(dev, ino)` of `handle`, read once when it is opened. Lets each line check the live name
    /// with one `stat` instead of a `stat` plus an fstat of the handle. `None` whenever `handle` is
    /// `None`, and also when its metadata could not be read, which reopens the file on each line.
    handle_id: Option<(u64, u64)>,
    /// Last emission per event id.
    last_emit: HashMap<&'static str, Instant>,
    /// Whether the CAP marker was already written for this file.
    capped: bool,
    /// Bytes already written to `file`, tracked so each line avoids a `stat`.
    len: u64,
}

impl State {
    fn new() -> State {
        State {
            file: None,
            handle: None,
            handle_id: None,
            last_emit: HashMap::new(),
            capped: false,
            len: 0,
        }
    }

    /// Keeps the cached handle on the live file named `path`. The handle is opened once per file,
    /// not once per line. It is reopened only when the name no longer refers to the file it holds
    /// (rotated away, removed, or replaced by a symlink, which `O_NOFOLLOW` then refuses), so
    /// lines follow external rotation and never reach a file the name no longer points at. Runs
    /// before the cap check, so `len` and `capped` describe the file that is actually written.
    fn follow_live_file(&mut self, path: &std::path::Path) {
        let current = match (self.handle_id, fs::symlink_metadata(path)) {
            (Some((dev, ino)), Ok(live)) => live.dev() == dev && live.ino() == ino,
            _ => false,
        };
        if current {
            return;
        }
        // A handle that held a file is now stale: the live name starts a new, uncapped file.
        if self.handle.take().is_some() {
            self.capped = false;
        }
        self.handle = open_log(path);
        let opened = self.handle.as_ref().and_then(|file| file.metadata().ok());
        self.handle_id = opened.as_ref().map(|meta| (meta.dev(), meta.ino()));
        self.len = opened.map_or(0, |meta| meta.len());
        self.capped = false;
    }
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::new()))
}

/// Locks the logger state. A panic while it is held poisons the mutex; the state is only a file
/// handle and a rate-limit table, so recovering it keeps diagnostics alive instead of silently
/// dropping every later line for the rest of the process.
fn lock_state() -> MutexGuard<'static, State> {
    state().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Resolved once: the environment cannot change the logging gate mid-process,
/// and `emit` is called from hot paths. Telemetry producers share this gate so
/// their hot paths can skip recording entirely while the facility is off.
pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| enabled_for(std::env::var_os("FLAMEWM_DEBUG")))
}

fn debug_dir_for(raw: Option<std::ffi::OsString>) -> PathBuf {
    match raw.map(PathBuf::from) {
        Some(path) if !path.as_os_str().is_empty() => path,
        _ => PathBuf::from(".debug"),
    }
}

fn enabled_for(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|v| v == "1")
}

fn session_header(process_name: &str) -> String {
    format!(
        "debug.session process={process_name} pid={}",
        std::process::id()
    )
}

fn debug_dir() -> PathBuf {
    debug_dir_for(std::env::var_os("FLAMEWM_DEBUG_DIR"))
}

/// Map a process name to its log file name. Unknown names resolve to None.
fn file_for_process(process_name: &str) -> Option<&'static str> {
    match process_name {
        "wm" | "flamewm" | "flamewm-wm" => Some("wm.log"),
        "desktop" | "flamewm-desktop" => Some("desktop.log"),
        "shell" | "flamewm-shell" => Some("shell.log"),
        "quick-control" | "flamewm-quick-control" | "quick_control" => Some("quick-control.log"),
        _ => None,
    }
}

/// Register this process and touch its log file when enabled.
/// Safe to call more than once; the last call wins for the file mapping.
/// Writes a `debug.session process=<name> pid=<pid>` header (no secrets)
/// so enabled runs always produce a file even before any `emit`.
pub fn init_process(process_name: &str) {
    let dir = debug_dir();
    init_process_in(&dir, process_name, enabled());
}

/// Explicit-dir variant used by process startup after env resolution and by
/// tests (avoids process-env mutation, which the workspace forbids).
pub fn init_process_in(dir: &std::path::Path, process_name: &str, is_enabled: bool) {
    let dir = debug_dir_for(Some(dir.as_os_str().to_os_string()));
    let file = file_for_process(process_name).map(|name| dir.join(name));
    let len = file
        .as_deref()
        .and_then(|path| fs::metadata(path).ok())
        .map_or(0, |meta| meta.len());
    {
        let mut guard = lock_state();
        guard.file.clone_from(&file);
        guard.handle = None;
        guard.handle_id = None;
        guard.capped = false;
        guard.len = len;
    }
    let (true, Some(path)) = (is_enabled, file) else {
        return;
    };
    let _ = fs::create_dir_all(&dir);
    write_line(&path, &session_header(process_name), &mut lock_state());
}

const CAP_MARKER: &str = "CAP reached 1MiB, dropping further lines";

/// Opens the log for appending. `O_NOFOLLOW`: a symlink planted at the log name is refused
/// instead of written through. Called once per file, not once per line.
fn open_log(path: &std::path::Path) -> Option<fs::File> {
    // Linux O_NOFOLLOW per arch, same table as flamewm_api::safe_config::O_NOFOLLOW.
    const O_NOFOLLOW: i32 = if cfg!(not(target_os = "linux")) {
        0
    } else if cfg!(any(
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64",
    )) {
        0o100_000
    } else if cfg!(any(
        target_arch = "x86",
        target_arch = "x86_64",
        target_arch = "riscv64",
        target_arch = "s390x",
        target_arch = "mips64",
        target_arch = "sparc64",
        target_arch = "loongarch64",
    )) {
        0o400_000
    } else {
        0
    };
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(path)
        .ok()
}

/// Appends `text` plus a newline with one `write` call, so concurrent `O_APPEND` writers cannot
/// interleave inside a line. A failed write is dropped, as before.
fn append_line(state: &mut State, text: &str) {
    let Some(file) = state.handle.as_mut() else {
        return;
    };
    let mut line = String::with_capacity(text.len() + 1);
    line.push_str(text);
    line.push('\n');
    let _ = file.write_all(line.as_bytes());
}

fn write_line(path: &std::path::Path, line: &str, state: &mut State) {
    state.follow_live_file(path);
    if state.capped {
        return;
    }
    let current_len = state.len;
    if current_len >= MAX_FILE_BYTES {
        append_line(state, CAP_MARKER);
        state.capped = true;
        return;
    }
    // Truncate the single line if it alone would overflow the cap.
    let owned;
    let mut text = line;
    let truncated = current_len + line.len() as u64 + 1 > MAX_FILE_BYTES;
    if truncated {
        let allowed = MAX_FILE_BYTES.saturating_sub(current_len + 1) as usize;
        owned = line
            .char_indices()
            .take_while(|(i, c)| i + c.len_utf8() <= allowed)
            .map(|(_, c)| c)
            .collect::<String>();
        text = &owned;
    }
    append_line(state, text);
    state.len = current_len + text.len() as u64 + 1;
    // A truncated line fills the file (a multi-byte char can leave a few bytes short), so the
    // cap is reached now rather than on the next line.
    if truncated || state.len >= MAX_FILE_BYTES {
        append_line(state, CAP_MARKER);
        state.capped = true;
    }
}

/// Emit a rate-limited debug line. The cooldown is checked before `message`
/// runs; when disabled, on cooldown, or uninitialised, `message` never runs.
pub fn emit(id: DebugEventId, cooldown: Duration, message: impl FnOnce() -> String) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    {
        let guard = lock_state();
        if guard.file.is_none() {
            return;
        }
        if let Some(last) = guard.last_emit.get(id.0)
            && now.duration_since(*last) < cooldown
        {
            return;
        }
    }
    // Cooldown passed: build the message exactly once.
    let text = message();
    let mut guard = lock_state();
    let Some(path) = guard.file.clone() else {
        return;
    };
    // Another thread may have emitted this id while `message` ran. Re-check under the lock, so a
    // burst across threads still writes at most one line per cooldown. Single-threaded behaviour
    // is unchanged: nothing else can move `last_emit` between the two locks.
    if guard
        .last_emit
        .get(id.0)
        .is_some_and(|last| now.duration_since(*last) < cooldown)
    {
        return;
    }
    guard.last_emit.insert(id.0, now);
    write_line(&path, &format!("{} {}", id.0, text), &mut guard);
}

#[cfg(test)]
mod tests {
    use super::{debug_dir_for, enabled_for, file_for_process, lock_state, open_log, state};

    #[test]
    fn a_poisoned_logger_state_is_recovered() {
        let poisoned = std::thread::spawn(|| {
            let _held = state().lock().unwrap();
            panic!("poison the logger state");
        })
        .join();
        assert!(poisoned.is_err());
        assert!(state().is_poisoned());
        drop(lock_state());
    }

    #[test]
    fn open_log_refuses_a_symlinked_log_name() {
        let dir = std::env::temp_dir().join(format!("flamewm-nofollow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let target = dir.join("target.txt");
        std::fs::write(&target, "").expect("write target");
        let link = dir.join("wm.log");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        assert!(
            open_log(&link).is_none(),
            "a symlinked log name must not open"
        );
        assert_eq!(std::fs::read_to_string(&target).expect("read"), "");
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
    use std::ffi::OsString;
    use std::fs;

    /// A single over-long line is truncated on a char boundary so the file never exceeds the cap,
    /// even when a multi-byte character straddles the limit.
    #[test]
    fn write_line_truncation_never_exceeds_the_cap() {
        let dir = std::env::temp_dir().join(format!("flamewm-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("wm.log");
        let mut state = super::State::new();
        let line = "é".repeat(super::MAX_FILE_BYTES as usize);
        super::write_line(&path, &line, &mut state);
        let size = fs::metadata(&path).expect("log exists").len();
        // Text is at most MAX-2 bytes (+ newline), then the CAP marker line (41 bytes + newline).
        assert!(size <= super::MAX_FILE_BYTES + 41, "size {size}");
        assert!(state.capped);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// The cached handle follows the live name: after external rotation the next line lands in a
    /// new file under the live name, and a symlink swapped in at that name receives nothing.
    #[test]
    fn cached_handle_follows_rotation_and_refuses_a_swapped_symlink() {
        let dir = std::env::temp_dir().join(format!("flamewm-rotate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("wm.log");
        let mut state = super::State::new();
        super::write_line(&path, "first", &mut state);
        fs::rename(&path, dir.join("wm.log.1")).expect("rotate");
        super::write_line(&path, "second", &mut state);
        assert_eq!(fs::read_to_string(&path).expect("live log"), "second\n");
        assert_eq!(
            fs::read_to_string(dir.join("wm.log.1")).expect("rotated log"),
            "first\n"
        );

        let target = dir.join("target.txt");
        fs::write(&target, "").expect("write target");
        fs::remove_file(&path).expect("remove live log");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        super::write_line(&path, "third", &mut state);
        assert_eq!(fs::read_to_string(&target).expect("read target"), "");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn debug_dir_and_init_lifecycle() {
        // Custom dir honored (pure helper, no process env mutation).
        assert_eq!(
            debug_dir_for(Some(OsString::from("/tmp/flamewm-f20-custom-debug"))),
            std::path::PathBuf::from("/tmp/flamewm-f20-custom-debug")
        );
        // Default is .debug.
        assert_eq!(debug_dir_for(None), std::path::PathBuf::from(".debug"));
        assert!(enabled_for(Some(OsString::from("1"))));
        assert!(!enabled_for(None));
        assert_eq!(file_for_process("wm"), Some("wm.log"));
        assert_eq!(file_for_process("flamewm-desktop"), Some("desktop.log"));
        assert_eq!(file_for_process("nope"), None);

        // Enabled creates file with session header (explicit dir seam).
        let dir = std::env::temp_dir().join(format!("flamewm-f20-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        super::init_process_in(&dir, "wm", true);
        let content = fs::read_to_string(dir.join("wm.log")).expect("enabled creates file");
        assert!(
            content.contains("debug.session process=wm pid="),
            "{content}"
        );
        // Disabled creates no file.
        let dir2 = std::env::temp_dir().join(format!("flamewm-f20-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir2);
        super::init_process_in(&dir2, "wm", false);
        assert!(
            !dir2.join("wm.log").exists(),
            "disabled must not create file"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }
}
