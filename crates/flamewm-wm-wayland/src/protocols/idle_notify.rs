//! ext-idle-notify-v1: tells clients (idle daemons, lock screens) when the seat has gone idle.
//!
//! Upstream reference: wlroots `types/wlr_idle_notify_v1.c` (`wlr_idle_notifier_v1_create`,
//! `wlr_idle_notifier_v1_notify_activity`, `wlr_idle_notifier_v1_set_inhibited`) and labwc
//! `src/idle.c` (`idle_manager_notify_activity`, inhibitor changes fed to `set_inhibited`).
//!
//! Smithay supplies the global, the notification objects and their per-timeout calloop timers.
//! This module owns the two calls `FlameWM` must make:
//! * activity, from the single input entry `State::process_input` (via [`note_activity`]). That
//!   hook is not gated on the `drm` feature, so the winit backend resets idle too;
//! * inhibition, from the idle-inhibit publish path that already feeds the DPMS timer
//!   (via [`set_inhibited`]).
//!
//! The `State` field and the registration lines are in `docs/fusion/hunks/idle-notify.md`.

use std::time::Duration;

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};

use flamewm_wm_wayland::output_power::{IdleStep, idle_step, inhibit_released, release_delay};

use crate::state::State;

/// Creates the `ext_idle_notifier_v1` global. The loop handle is how smithay arms the
/// per-notification idle timers, so it must belong to the same loop that runs the compositor.
pub fn init(
    display: &DisplayHandle,
    loop_handle: LoopHandle<'static, State>,
) -> IdleNotifierState<State> {
    IdleNotifierState::new(display, loop_handle)
}

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notify
    }
}

// smithay 0.7 exports `delegate_idle_notify!` (wayland/idle_notify/mod.rs:371). It registers the
// ext-idle-notifier global and the notification objects for `State`. Invoked once for the whole State.
smithay::delegate_idle_notify!(State);

/// Input arrived on the seat: resumes notifications that already fired and re-arms the rest.
///
/// Smithay removes and re-inserts one calloop timer per notification on every call, so this runs
/// once per input event and no more. Any throttle must keep the last event, see the hunk doc.
pub fn note_activity(state: &mut State) {
    let seat = state.seat.clone();
    state.idle_notify.notify_activity(&seat);
}

/// Mirrors the idle-inhibit level into ext-idle-notify. Smithay ignores repeated identical
/// values, so callers may pass the freshly computed level on every change.
pub fn set_inhibited(state: &mut State, inhibited: bool) {
    state.idle_notify.set_is_inhibited(inhibited);
}

pub(crate) const fn idle_timer_arm_allowed(inhibited: bool, wanted: bool) -> bool {
    !inhibited && wanted
}

/// Idle-off timer callback. Shared shape with the DRM arm path (`drm/outputs.rs`), which should
/// delegate here (see `docs/fusion/hunks/dpms-hooks.md`).
///
/// No polling while inhibited: the timer drops and the inhibitor release edge reschedules it.
pub fn fire_idle_timer(state: &mut State) -> TimeoutAction {
    let Some(after) = state.idle_off_after else {
        state.idle_timer = None;
        return TimeoutAction::Drop;
    };
    // Liveness, not the cached level: a dead inhibitor leaves the level stale until the next publish,
    // and a stale `inhibited` would drop this timer with nothing left to re-arm it.
    let inhibited = state.sync_idle_inhibition_liveness();
    match idle_step(state.idle_last_input.elapsed(), after, inhibited) {
        // Input arrived after this timer was armed: keep the same source for the rest of the period.
        IdleStep::Wait(rest) => TimeoutAction::ToDuration(rest),
        IdleStep::Recheck(_) => {
            state.idle_timer = None;
            TimeoutAction::Drop
        }
        IdleStep::Off => {
            let off = state.output_power.idle_timeout();
            if !off.is_empty() {
                state.output_power.enqueue(off);
                state.request_redraw();
            }
            state.idle_timer = None;
            TimeoutAction::Drop
        }
    }
}

/// Replaces the idle-off timer with one due at the remaining idle time. Event-driven: called on the
/// inhibitor release edge, so an elapsed deadline turns outputs off immediately.
pub fn reschedule_idle_timer(state: &mut State) {
    if let Some(token) = state.idle_timer.take() {
        state.loop_handle.remove(token);
    }
    let Some(after) = state.idle_off_after else {
        return;
    };
    if !state.output_power.has_idle_candidates() {
        return;
    }
    let delay: Duration = release_delay(state.idle_last_input.elapsed(), after);
    state.idle_timer = state
        .loop_handle
        .insert_source(Timer::from_duration(delay), |_, (), state: &mut State| {
            fire_idle_timer(state)
        })
        .ok();
}

/// Called after the inhibitor set is published.
pub fn on_inhibit_changed(state: &mut State, was: bool, now: bool) {
    if !was && now {
        if let Some(token) = state.idle_timer.take() {
            state.loop_handle.remove(token);
        }
    } else if inhibit_released(was, now) {
        reschedule_idle_timer(state);
    }
}

#[cfg(test)]
mod tests {
    use super::idle_timer_arm_allowed;

    #[test]
    fn idle_timer_arm_requires_no_inhibitor_and_a_wanted_timer() {
        assert!(idle_timer_arm_allowed(false, true));
        assert!(!idle_timer_arm_allowed(true, true));
        assert!(!idle_timer_arm_allowed(false, false));
        assert!(!idle_timer_arm_allowed(true, false));
    }
}
