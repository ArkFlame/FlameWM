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
//! The DRM idle timer also drives `lockTimeoutMinutes` auto-lock (`lock_session_now`, once per idle
//! episode). Auto-lock ignores idle inhibitors, so a client cannot hold the session unlocked.
//!
//! The `State` field and the registration lines are in `docs/fusion/hunks/idle-notify.md`.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::ping::{Ping, make_ping};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};

use flamewm_wm_wayland::output_power::{IdleStep, idle_step, lock_due, next_idle_delay};

use crate::state::State;

thread_local! {
    /// Wakes the inhibition re-check on the loop thread. Set once by [`init`].
    static CLIENT_GONE_WAKE: RefCell<Option<Ping>> = const { RefCell::new(None) };
}

/// Creates the `ext_idle_notifier_v1` global. The loop handle is how smithay arms the
/// per-notification idle timers, so it must belong to the same loop that runs the compositor.
///
/// Also registers the client-gone wake: see [`client_gone`].
pub fn init(
    display: &DisplayHandle,
    loop_handle: LoopHandle<'static, State>,
) -> IdleNotifierState<State> {
    match make_ping() {
        Ok((ping, source)) => {
            let inserted = loop_handle.insert_source(source, |(), (), state: &mut State| {
                state.publish_idle_inhibition();
            });
            if inserted.is_ok() {
                CLIENT_GONE_WAKE.with(|slot| *slot.borrow_mut() = Some(ping));
            } else {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: client-gone wake not registered; idle inhibit may outlive a dead client"
                );
            }
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: client-gone wake not created: {error}");
        }
    }
    IdleNotifierState::new(display, loop_handle)
}

/// A client disconnected. A client killed while inhibiting never sends `uninhibit`, and smithay
/// gives no callback for its dead surface, so the inhibit level stays set and the idle-off timer
/// stays absent until the next input. Wakes the loop to re-check liveness. Called from
/// `ClientData::disconnected`, which runs on the loop thread; the check runs on the next iteration,
/// after the dead client's objects are gone.
pub fn client_gone() {
    CLIENT_GONE_WAKE.with(|slot| {
        if let Some(ping) = slot.borrow().as_ref() {
            ping.ping();
        }
    });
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

/// How long a lock launch gets before the session is checked again. A locker that does not take the
/// session (no client, a failed spawn, a crash) is launched again on each check, so it is retried.
const LOCK_RETRY: Duration = Duration::from_secs(10);

/// The display-off delay in force now: the idle setting, or the screensaver's while locked,
/// whichever comes first.
fn display_off_after(state: &State) -> Option<Duration> {
    let locked = state.locked_off_after.filter(|_| state.session_locked);
    [state.idle_off_after, locked].into_iter().flatten().min()
}

/// Delay to the next idle action. Display-off is pending only while no inhibitor is alive and some
/// output is still on. Auto-lock is pending until it has taken hold, and ignores inhibitors on
/// purpose: a client holding an idle inhibitor must not keep the session unlocked.
fn pending_idle_delay(state: &State) -> Option<Duration> {
    let off_after = display_off_after(state).filter(|_| {
        !state.output_power.idle_inhibited() && state.output_power.has_idle_candidates()
    });
    // A lock check owns its own deadline. The idle deadline is already past until the check runs,
    // so counting it here would fire the timer again at once.
    let check = state
        .idle_lock_retry_at
        .map(|at| at.saturating_duration_since(Instant::now()));
    let lock_after = if state.idle_lock_latched || check.is_some() {
        None
    } else {
        state.idle_lock_after
    };
    retry_floor(
        [
            next_idle_delay(state.idle_last_input.elapsed(), off_after, lock_after),
            check,
        ]
        .into_iter()
        .flatten()
        .min(),
    )
}

/// Delay a due idle timer is re-armed with. A display-off commit that fails puts the output
/// back to on, and the re-arm then finds its deadline already past. Without a floor that timer
/// fires at zero delay, so the commit is retried as fast as the loop can run (100% CPU and a
/// `failed` event per pass). A one-second retry bounds the cost instead.
const IDLE_RETRY_FLOOR: Duration = Duration::from_secs(1);

/// Raises a due (zero) delay to [`IDLE_RETRY_FLOOR`]. A pending delay and `None` pass unchanged, so a
/// short but real deadline still fires on time.
fn retry_floor(delay: Option<Duration>) -> Option<Duration> {
    delay.map(|delay| {
        if delay.is_zero() {
            IDLE_RETRY_FLOOR
        } else {
            delay
        }
    })
}

/// Locks the session once per idle episode, as X11 does. The episode is done only when the session
/// is locked; a launch that did not take hold is checked again after [`LOCK_RETRY`].
fn lock_when_idle(state: &mut State) {
    if state
        .idle_lock_retry_at
        .is_some_and(|at| Instant::now() < at)
    {
        return;
    }
    state.idle_lock_retry_at = None;
    if !lock_due(
        state.idle_last_input.elapsed(),
        state.idle_lock_after,
        state.idle_lock_latched,
    ) {
        return;
    }
    if state.session_locked {
        state.idle_lock_latched = true;
    } else {
        state.lock_session_now();
        state.idle_lock_retry_at = Some(Instant::now() + LOCK_RETRY);
    }
}

/// Arms the idle timer for the nearest pending idle action when none is armed. Shared by the DRM
/// input and commit paths, so every arm uses the same deadline.
pub(crate) fn arm(state: &mut State) {
    if state.idle_timer.is_some() {
        return;
    }
    let Some(delay) = pending_idle_delay(state) else {
        return;
    };
    state.idle_timer = state
        .loop_handle
        .insert_source(Timer::from_duration(delay), |_, (), state: &mut State| {
            fire_idle_timer(state)
        })
        .ok();
}

/// Idle timer callback for display-off and auto-lock. Shared shape with the DRM arm path
/// (`drm/outputs.rs`), which delegates to [`arm`].
///
/// Re-arms itself for whatever is still pending, so input that arrived after it was armed simply
/// moves the deadline. While inhibited only auto-lock is pending, so display-off waits for the
/// inhibitor release edge to re-arm it.
pub fn fire_idle_timer(state: &mut State) -> TimeoutAction {
    lock_when_idle(state);
    if let Some(after) = display_off_after(state) {
        // Liveness, not the cached level: a dead inhibitor leaves the level stale until the next publish,
        // and a stale `inhibited` would drop this timer with nothing left to re-arm it.
        let inhibited = state.sync_idle_inhibition_liveness();
        if let IdleStep::Off = idle_step(state.idle_last_input.elapsed(), after, inhibited) {
            let off = state.output_power.idle_timeout();
            if !off.is_empty() {
                state.output_power.enqueue(off);
                state.request_redraw();
            }
        }
    }
    if let Some(delay) = pending_idle_delay(state) {
        return TimeoutAction::ToDuration(delay);
    }
    state.idle_timer = None;
    TimeoutAction::Drop
}

/// Replaces the idle timer with one due at the nearest pending deadline. Event-driven: called on an
/// inhibitor edge and on a settings change, so an elapsed deadline acts immediately.
pub fn reschedule_idle_timer(state: &mut State) {
    if let Some(token) = state.idle_timer.take() {
        state.loop_handle.remove(token);
    }
    arm(state);
}

/// Called after the inhibitor set is published. Both edges change which deadlines are pending.
pub fn on_inhibit_changed(state: &mut State, was: bool, now: bool) {
    if was != now {
        reschedule_idle_timer(state);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{IDLE_RETRY_FLOOR, client_gone, retry_floor};

    #[test]
    fn client_gone_without_an_installed_wake_is_a_no_op() {
        // Clients can disconnect before `init` runs in a unit test thread; the wake must not panic.
        client_gone();
    }

    #[test]
    fn a_due_idle_delay_is_raised_to_the_retry_floor() {
        assert_eq!(retry_floor(Some(Duration::ZERO)), Some(IDLE_RETRY_FLOOR));
        assert_eq!(
            retry_floor(Some(Duration::from_millis(300))),
            Some(Duration::from_millis(300)),
            "a short real deadline must fire on time, not be stretched to the floor"
        );
        assert_eq!(
            retry_floor(Some(Duration::from_secs(90))),
            Some(Duration::from_secs(90))
        );
        assert_eq!(retry_floor(None), None);
    }
}
