//! Opt-in wheel trace for diagnosing lost scroll on real hardware.
//!
//! Enabled by `FLAMEWM_INPUT_TRACE=1`, or by the flag file `flamewm/input-trace` under
//! `$XDG_CONFIG_HOME` (falling back to `$HOME/.config`). Both are read once at startup, so a restart
//! applies a change. When off, `enabled()` is one atomic load and every hook does nothing else.
//!
//! When on, only axis (wheel and touchpad scroll) events are traced:
//! - `arrival`: the libinput report as `drm/input.rs` receives it (time, vertical and horizontal amount);
//! - `forward`: the axis as it is sent to the seat, with the focused surface's protocol id;
//! - `focus`: a pointer focus change within 200 ms after an axis, with the old and new surface ids.
//!
//! No keys, no coordinates. Output is capped at 100 lines per second; lines over the cap are counted
//! and reported when the next window starts.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

const LINES_PER_SECOND: u32 = 100;
const RECENT_AXIS: Duration = Duration::from_millis(200);
const WINDOW: Duration = Duration::from_secs(1);

static ENABLED: OnceLock<bool> = OnceLock::new();

#[derive(Default)]
struct Gate {
    window_start: Option<Instant>,
    lines: u32,
    dropped: u32,
    last_axis: Option<Instant>,
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    window_start: None,
    lines: 0,
    dropped: 0,
    last_axis: None,
});

/// Whether the trace is on. The first call decides it for the whole process.
#[inline]
pub fn enabled() -> bool {
    *ENABLED.get_or_init(detect)
}

fn detect() -> bool {
    enabled_by(
        std::env::var("FLAMEWM_INPUT_TRACE").is_ok_and(|value| value == "1"),
        crate::greeter::is_active(),
        || config_dir().is_some_and(|dir| dir.join("flamewm").join("input-trace").exists()),
    )
}

/// The trace switch: the environment flag, or the marker file in the user's config directory. Greeter
/// mode never reads that directory, so only the environment flag can turn the trace on there.
fn enabled_by(env_flag: bool, greeter: bool, marker_exists: impl FnOnce() -> bool) -> bool {
    env_flag || (!greeter && marker_exists())
}

fn config_dir() -> Option<PathBuf> {
    flamewm_api::paths::xdg_dir("XDG_CONFIG_HOME", ".config")
}

fn lock() -> std::sync::MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether stderr takes a short write without blocking. It is a pipe to the session log writer, and a
/// stalled disk there must not park the event loop on a trace line. An unanswered poll counts as
/// writable.
fn stderr_writable() -> bool {
    let stderr = std::io::stderr();
    let mut fds = [PollFd::new(&stderr, PollFlags::OUT)];
    !matches!(
        poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 0
            })
        ),
        Ok(0)
    )
}

/// Writes one line, subject to the per-second cap. Callers check `enabled()` first.
fn emit(now: Instant, text: std::fmt::Arguments<'_>) {
    let mut gate = lock();
    let window_open = gate
        .window_start
        .is_some_and(|start| now.duration_since(start) < WINDOW);
    if !window_open {
        if gate.dropped > 0 {
            flamewm_api::diag_eprintln!(
                "input-trace: {} lines over the cap or with the log pipe full dropped",
                gate.dropped
            );
        }
        gate.window_start = Some(now);
        gate.lines = 0;
        gate.dropped = 0;
    }
    if gate.lines >= LINES_PER_SECOND || !stderr_writable() {
        gate.dropped += 1;
        return;
    }
    gate.lines += 1;
    flamewm_api::diag_eprintln!("input-trace {text}");
}

/// A libinput axis report reached the main loop. Amounts are the raw libinput values.
pub fn arrival(time_ms: u32, vertical: Option<f64>, horizontal: Option<f64>) {
    let now = Instant::now();
    lock().last_axis = Some(now);
    emit(
        now,
        format_args!("arrival t={time_ms} v={vertical:?} h={horizontal:?}"),
    );
}

/// An axis is sent to the seat; `focus` is the surface it is delivered to, if any.
pub fn forward(focus: Option<&WlSurface>) {
    emit(
        Instant::now(),
        format_args!("forward focus={}", surface_id(focus)),
    );
}

/// The pointer focus changed. Logged only when an axis arrived within the last 200 ms, so ordinary
/// motion across windows stays out of the trace.
pub fn focus_change(old: Option<&WlSurface>, new: Option<&WlSurface>) {
    let now = Instant::now();
    let Some(last_axis) = lock().last_axis else {
        return;
    };
    let since = now.duration_since(last_axis);
    if since > RECENT_AXIS {
        return;
    }
    emit(
        now,
        format_args!(
            "focus {}->{} {}ms after axis",
            surface_id(old),
            surface_id(new),
            since.as_millis()
        ),
    );
}

fn surface_id(surface: Option<&WlSurface>) -> String {
    surface.map_or_else(
        || "none".to_owned(),
        |surface| surface.id().protocol_id().to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::enabled_by;

    #[test]
    fn greeter_mode_never_reads_the_marker_file() {
        assert!(!enabled_by(false, true, || panic!(
            "marker read in greeter mode"
        )));
        assert!(enabled_by(true, true, || false));
    }

    #[test]
    fn user_session_honours_the_marker_file_and_the_env_flag() {
        assert!(enabled_by(false, false, || true));
        assert!(enabled_by(true, false, || false));
        assert!(!enabled_by(false, false, || false));
    }
}
