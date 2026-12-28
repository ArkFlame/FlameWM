//! Idle dim on X11. After `idleDimMinutes` without input the outputs dim to `IDLE_DIM_PERCENT` of their
//! level through the gamma ramp, and the next input restores them. Nothing is stored, so a crash or a
//! restart starts undimmed.
//!
//! The threshold is a pair of SYNC transition alarms on the `IDLETIME` counter, the same mechanism the
//! lock timer uses. An alarm event only sets a flag; the next turn re-creates the pair and reads the
//! counter to set the dim, so the direction of the event is not needed. Nothing polls. Without the
//! SYNC extension there is no idle signal, so there is no dim.

use std::cell::RefCell;
use std::error::Error;

use x11rb::rust_connection::RustConnection;

use crate::idle::{AlarmPair, arm_pair, destroy_pair, probe_idle_counter, query_counter_ms};

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

#[derive(Default)]
struct State {
    /// `idleDimMinutes` from the live settings. Zero is off.
    configured: u16,
    /// The armed pair, with the timeout it was made for and the counter it watches.
    armed: Option<(u16, u32, AlarmPair)>,
    /// A timeout whose arming failed. It is not retried until the timeout or the inhibition changes.
    failed: Option<u16>,
    /// Set by an event from the armed pair. The next turn reads the counter.
    edge: bool,
}

/// Idle time, in milliseconds, at which the outputs dim for `minutes`.
fn threshold_ms(minutes: u16) -> u64 {
    u64::from(minutes) * 60_000
}

/// Whether an idle time of `idle_ms` is at or past the dim threshold for `minutes`. Zero is never dimmed.
fn is_dimmed(idle_ms: u64, minutes: u16) -> bool {
    minutes > 0 && idle_ms >= threshold_ms(minutes)
}

/// Sets the live `idleDimMinutes`. The next turn re-arms if it changed.
pub(crate) fn set_live(minutes: u16) {
    STATE.with_borrow_mut(|state| state.configured = minutes);
}

/// Records an event from the event stream when it belongs to the armed dim pair. Other ids are ignored.
pub(crate) fn note_alarm(alarm: u32) {
    STATE.with_borrow_mut(|state| {
        if let Some((_, _, pair)) = state.armed {
            if alarm != 0 && (alarm == pair.positive || alarm == pair.negative) {
                state.edge = true;
            }
        }
    });
}

/// Arms, re-arms or drops the dim pair to match the live timeout and the inhibitions, and sets the dim
/// from the counter after an event. Costs one thread-local read unless one of those changed.
pub(crate) fn turn(conn: &RustConnection) -> Result<(), Box<dyn Error>> {
    let inhibited = crate::inhibit::is_inhibited();
    let (desired, edge, armed, failed) = STATE.with_borrow_mut(|state| {
        let desired = if inhibited { 0 } else { state.configured };
        (
            desired,
            std::mem::take(&mut state.edge),
            state.armed,
            state.failed,
        )
    });
    if desired == 0 {
        disarm(conn);
        return Ok(());
    }
    // An edge re-creates the pair, as the lock timer does: a transition alarm may go inactive once it
    // fires, and then no later idle period would be seen. The counter is read after the new pair exists.
    if let Some((timeout, _, _)) = armed {
        if timeout == desired && !edge {
            return Ok(());
        }
    }
    if failed == Some(desired) {
        return Ok(());
    }
    disarm(conn);
    let counter = match probe_idle_counter(conn) {
        Ok(Some(counter)) => counter,
        // No IDLETIME counter: there is no idle signal to dim on. Not retried until the timeout changes.
        Ok(None) => {
            remember_failure(desired);
            return Ok(());
        }
        Err(error) => {
            remember_failure(desired);
            return Err(error);
        }
    };
    let pair = match arm_pair(conn, counter, desired) {
        Ok(pair) => pair,
        Err(error) => {
            remember_failure(desired);
            return Err(error);
        }
    };
    // Read after the alarms exist: a crossing in between fires an event, and the next turn reads again.
    let idle_ms = match query_counter_ms(conn, counter) {
        Ok(idle_ms) => idle_ms,
        Err(error) => {
            destroy_pair(conn, pair);
            remember_failure(desired);
            return Err(error);
        }
    };
    STATE.with_borrow_mut(|state| {
        state.armed = Some((desired, counter, pair));
        state.failed = None;
    });
    crate::output_brightness::set_idle_dim(is_dimmed(idle_ms, desired));
    Ok(())
}

/// Destroys the armed pair and restores the outputs. Clears a remembered failure, so the next enable retries.
fn disarm(conn: &RustConnection) {
    let armed = STATE.with_borrow_mut(|state| {
        state.failed = None;
        state.armed.take()
    });
    if let Some((_, _, pair)) = armed {
        destroy_pair(conn, pair);
    }
    crate::output_brightness::set_idle_dim(false);
}

fn remember_failure(desired: u16) {
    STATE.with_borrow_mut(|state| state.failed = Some(desired));
    crate::output_brightness::set_idle_dim(false);
}

#[cfg(test)]
mod tests {
    use super::{is_dimmed, threshold_ms};

    #[test]
    fn threshold_is_the_minutes_in_milliseconds() {
        assert_eq!(threshold_ms(5), 300_000);
        assert_eq!(threshold_ms(240), 14_400_000);
    }

    #[test]
    fn dims_at_and_past_the_threshold_only() {
        assert!(!is_dimmed(299_999, 5));
        assert!(is_dimmed(300_000, 5));
        assert!(is_dimmed(u64::MAX, 5));
    }

    #[test]
    fn zero_minutes_never_dims() {
        assert!(!is_dimmed(u64::MAX, 0));
    }
}
