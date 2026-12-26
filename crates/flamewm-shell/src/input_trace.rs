//! Opt-in trace of context-menu clicks, for diagnosing menu rows that do nothing on real hardware.
//!
//! Enabled by `FLAMEWM_INPUT_TRACE=1`, or by the flag file `flamewm/input-trace` under
//! `$XDG_CONFIG_HOME` (falling back to `$HOME/.config`), the same switch as the compositor's wheel
//! trace. Read once per process. When off, `enabled()` is one atomic load and callers do nothing
//! else. Lines are capped at 100 per second; the overflow is counted and reported with the next
//! window. No window titles, file paths or keys are written.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;

const LINES_PER_SECOND: u64 = 100;

static ENABLED: OnceLock<bool> = OnceLock::new();
/// Whole seconds since the epoch of the current window; lines already written in it; lines dropped.
static WINDOW_SECOND: AtomicU64 = AtomicU64::new(0);
static WINDOW_LINES: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);

/// Whether the trace is on. The first call decides it for the whole process.
#[inline]
pub(crate) fn enabled() -> bool {
    *ENABLED.get_or_init(detect)
}

fn detect() -> bool {
    if std::env::var("FLAMEWM_INPUT_TRACE").is_ok_and(|value| value == "1") {
        return true;
    }
    config_dir().is_some_and(|dir| dir.join("flamewm").join("input-trace").exists())
}

fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

/// Writes one trace line when the trace is on and the per-second cap allows it.
/// Call sites check `enabled()` first so the format arguments are never built when off.
pub(crate) fn emit(args: std::fmt::Arguments<'_>) {
    if !enabled() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    if WINDOW_SECOND.swap(now, Ordering::Relaxed) != now {
        WINDOW_LINES.store(0, Ordering::Relaxed);
        let dropped = DROPPED.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            flamewm_api::diag_eprintln!("input-trace: {dropped} lines over the cap dropped");
        }
    }
    if u64::from(WINDOW_LINES.fetch_add(1, Ordering::Relaxed)) >= LINES_PER_SECOND {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    flamewm_api::diag_eprintln!("input-trace {args}");
}

/// `trace!` writes one line through `emit` only when the trace is on.
macro_rules! trace {
    ($($arg:tt)*) => {
        if $crate::input_trace::enabled() {
            $crate::input_trace::emit(format_args!($($arg)*));
        }
    };
}
pub(crate) use trace;
