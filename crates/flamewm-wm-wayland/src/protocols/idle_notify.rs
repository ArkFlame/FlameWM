//! ext-idle-notify-v1: tells clients (idle daemons, lock screens) when the seat has gone idle.
//!
//! Upstream reference: wlroots `types/wlr_idle_notify_v1.c` (`wlr_idle_notifier_v1_create`,
//! `wlr_idle_notifier_v1_notify_activity`, `wlr_idle_notifier_v1_set_inhibited`) and labwc
//! `src/idle.c` (`idle_manager_notify_activity`, inhibitor changes fed to `set_inhibited`).
//!
//! Smithay supplies the global, the notification objects and their per-timeout calloop timers.
//! This module owns the two calls FlameWM must make:
//! * activity, from the single input entry `State::process_input` (via [`note_activity`]). That
//!   hook is not gated on the `drm` feature, so the winit backend resets idle too;
//! * inhibition, from the idle-inhibit publish path that already feeds the DPMS timer
//!   (via [`set_inhibited`]).
//!
//! The `State` field and the registration lines are in `docs/fusion/hunks/idle-notify.md`.

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};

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
