//! Env-gated composition counters for the compositor's event-loop thread.
//!
//! `FLAMEWM_PROFILE_COMPOSE=1` turns the profiler on and arms a one-second timer that prints
//! `FLAMEWM-WAYLAND-COMPOSE` followed by the profiler's span/counter window to stderr. The window
//! ranks the in-thread subsystems (Wayland dispatch, control/D-Bus, input, render, timers,
//! `XWayland`) by total wall time, which is what tells the next unit where the idle second goes.
//! Disabled, every helper returns an inert guard: one relaxed atomic load per span.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use flamewm_profiler::{ProfilePoint, SpanGuard, report_window};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::stall_watch::Phase;
use crate::state::State;

/// Resolve each label once, then reuse the registry slot instead of rescanning the labels.
fn start(slot: &'static OnceLock<ProfilePoint>, label: &'static str, span: Phase) -> SpanGuard {
    // The stall reporter names the span the loop is in; one relaxed store when nothing stalls.
    crate::stall_watch::phase(span);
    slot.get_or_init(|| ProfilePoint::new(label)).start()
}

/// One `wl_display` client dispatch turn.
pub(crate) fn wayland_dispatch() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.wayland", Phase::WaylandDispatch)
}

/// Flushing client events after a loop turn.
pub(crate) fn wayland_flush() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.flush", Phase::WaylandFlush)
}

/// The control service's post-dispatch hooks and D-Bus turns.
pub(crate) fn control() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.control", Phase::Control)
}

/// Host input (pointer, keyboard, touch) handed to the compositor.
pub(crate) fn input() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.input", Phase::Input)
}

/// A host window resize.
pub(crate) fn resize() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.resize", Phase::Resize)
}

/// A host-driven frame: scene rebuild, draw and submit.
pub(crate) fn render() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.render", Phase::Render)
}

/// A converted `XWayland` event and the Dock property watcher.
pub(crate) fn xwayland() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.dispatch.xwayland", Phase::Xwayland)
}

/// A timer-driven callback (frame pacing, reaping, deadlines).
pub(crate) fn timer() -> SpanGuard {
    static P: OnceLock<ProfilePoint> = OnceLock::new();
    start(&P, "wmwayland.timer", Phase::Timer)
}

/// Declare the process name so the profiler writes `flamewm-wayland.profile.log`. Cheap and
/// idempotent; called before the loop and inert unless a profiling variable is set.
pub(crate) fn init() {
    if flamewm_profiler::enabled() {
        flamewm_profiler::init_process("flamewm-wayland");
    }
}

/// Arms the one-second composition dump when `FLAMEWM_PROFILE_COMPOSE=1`.
///
/// The timer replaces the profiler's default long window for this process only: each tick drains
/// the spans, prints the ranked composition, and re-arms itself. The timer's own cost is not
/// spanned so it cannot inflate the "timers" share it is meant to report.
pub(crate) fn install_compose_dump(handle: &LoopHandle<'static, State>) {
    let compose = std::env::var("FLAMEWM_PROFILE_COMPOSE").is_ok_and(|value| value == "1");
    if !compose || !flamewm_profiler::enabled() {
        return;
    }
    let mut ticks = 0_u64;
    let inserted = handle.insert_source(
        Timer::from_duration(Duration::from_secs(1)),
        move |_, (), state| {
            ticks = ticks.saturating_add(1);
            let report = report_window();
            if report.is_empty() {
                // A fully parked loop records no spans: the window is all wait, which is the win.
                flamewm_api::diag_eprintln!(
                    "FLAMEWM-WAYLAND-COMPOSE tick={ticks} window=1000ms \
                     share=wait:100.0 (no spans: no subsystem ran)"
                );
            } else {
                flamewm_api::diag_eprintln!("FLAMEWM-WAYLAND-COMPOSE tick={ticks} window=1000ms");
                flamewm_api::diag_eprint!("{report}");
            }
            // Frames painted in this window and their per-stage split (elements, draw, submit,
            // callbacks), then reset so the next line covers only the next second.
            flamewm_api::diag_eprintln!(
                "FLAMEWM-WAYLAND-FRAMES tick={ticks} {}",
                crate::render::stage_timers::report()
            );
            crate::render::stage_timers::reset();
            // The pointer path of the same second: motion coalescing, paint kinds and plane moves.
            let cursor = state.cursors.path().label();
            flamewm_api::diag_eprintln!("{}", crate::pointer_stats::take().line(ticks, cursor));
            // Import-cache composition of the same second: hits, misses and cross-GPU imports.
            let (hits, misses, cross_gpu) = crate::dmabuf::take_import_cache_stats();
            if std::env::var_os("FLAMEWM_WAYLAND_DMABUF").is_some() {
                flamewm_api::diag_eprintln!(
                    "FLAMEWM-WAYLAND-DMABUF tick={ticks} hits={hits} misses={misses} cross_gpu={cross_gpu}"
                );
            }
            TimeoutAction::ToDuration(Duration::from_secs(1))
        },
    );
    if inserted.is_err() {
        flamewm_api::diag_eprintln!("flamewm-wayland: compose dump timer unavailable");
    }
}

// --- Gated phase-latency timing (input -> scene -> flip) -------------------
//
// These helpers share one rule: no clock read and no stored timestamp while
// profiling is off. `record_phase` itself is gated, but capturing a timestamp
// must be gated too so the production path keeps its single-branch cost.

/// Capture one phase boundary. `None` when profiling is off (no clock read).
pub(crate) fn phase_start() -> Option<Instant> {
    flamewm_profiler::enabled().then(Instant::now)
}

/// Pure recording decision: a phase is owed only when its start was captured
/// and the corresponding action actually happened. Kept clock-free for tests.
pub(crate) const fn phase_owed(start_present: bool, action_happened: bool) -> bool {
    start_present && action_happened
}

/// Record the elapsed span between two captured boundaries. No-op unless both
/// are present; the caller decides whether the action really happened.
pub(crate) fn phase_between(label: &'static str, start: Option<Instant>, end: Option<Instant>) {
    if let (Some(start), Some(end)) = (start, end) {
        flamewm_profiler::record_phase(label, ns_between(start, end));
    }
}

/// Record a stored boundary to now and consume it. `take()` at the call site
/// keeps a stale request from producing a sample on an unrelated later paint.
pub(crate) fn phase_finish(label: &'static str, start: Option<Instant>) {
    if let Some(start) = start {
        flamewm_profiler::record_phase(label, ns_between(start, Instant::now()));
    }
}

fn ns_between(start: Instant, end: Instant) -> u64 {
    u64::try_from(end.saturating_duration_since(start).as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod phase_tests {
    use super::phase_owed;

    #[test]
    fn a_phase_is_owed_only_for_a_real_action_with_a_captured_start() {
        assert!(phase_owed(true, true));
        assert!(!phase_owed(false, true));
        assert!(!phase_owed(true, false));
        assert!(!phase_owed(false, false));
    }
}
