//! One-shot calloop timer keyed to a deadline on the caller's millisecond clock. Shake-to-locate and
//! the hot-corner dwell each keep one, so the loop wakes at their deadline and nothing polls. The
//! registration is replaced only when the deadline moves.
//!
//! A replaced or cancelled registration is never removed from the loop: calloop reports a
//! "non-existent source" when a registration is removed after it already fired or was dropped.
//! Each registration instead captures the generation it was armed under, and a callback whose
//! generation is no longer current returns `Drop` without running `on_fire`. A stale registration
//! costs one no-op wake-up at its old deadline.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::state::State;

#[derive(Debug, Default)]
pub(crate) struct DeadlineTimer {
    /// Generation of the live registration, shared with the callbacks. Every re-arm and cancel moves it on.
    generation: Rc<Cell<u64>>,
    /// The deadline the live generation fires at; `None` while nothing is armed.
    at_ms: Option<u64>,
}

impl DeadlineTimer {
    /// Fires `on_fire` at `at_ms` on the caller's clock (`now_ms` is the current reading), or cancels
    /// the timer when `at_ms` is `None`. The armed deadline is kept as is when it does not change.
    /// `on_fire` must call [`Self::fired`] first, because the registration it runs under is gone.
    pub(crate) fn sync(
        &mut self,
        handle: &LoopHandle<'static, State>,
        at_ms: Option<u64>,
        now_ms: u64,
        on_fire: fn(&mut State),
    ) {
        if at_ms == self.at_ms {
            return;
        }
        self.cancel();
        let Some(at) = at_ms else {
            return;
        };
        // A deadline already due fires on the next turn, never with a zero-length timer spin.
        let delay = Duration::from_millis(at.saturating_sub(now_ms).max(1));
        let armed = self.generation.get();
        let live = Rc::clone(&self.generation);
        let inserted = handle.insert_source(
            Timer::from_duration(delay),
            move |_, (), state: &mut State| {
                if is_live(&live, armed) {
                    on_fire(state);
                }
                TimeoutAction::Drop
            },
        );
        match inserted {
            Ok(_) => self.at_ms = Some(at),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: deadline timer failed: {error}");
            }
        }
    }

    /// Forgets the deadline of the timer that is firing; calloop drops its registration after the callback.
    pub(crate) fn fired(&mut self) {
        self.at_ms = None;
    }

    /// Disarms the timer. The registration stays in the loop and is ignored when it fires.
    pub(crate) fn cancel(&mut self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.at_ms = None;
    }
}

impl Drop for DeadlineTimer {
    /// A dropped timer's registration must not run `on_fire` against the state that replaced it.
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Whether a registration armed under `armed` is still the current one.
fn is_live(generation: &Cell<u64>, armed: u64) -> bool {
    generation.get() == armed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_makes_an_armed_registration_stale() {
        let mut timer = DeadlineTimer::default();
        let armed = timer.generation.get();
        timer.at_ms = Some(500);
        timer.cancel();
        assert!(!is_live(&timer.generation, armed));
        assert_eq!(timer.at_ms, None);
    }

    #[test]
    fn each_cancel_makes_the_previous_generation_stale() {
        let mut timer = DeadlineTimer::default();
        timer.cancel();
        let first = timer.generation.get();
        timer.cancel();
        let second = timer.generation.get();
        assert_ne!(first, second);
        assert!(!is_live(&timer.generation, first));
        assert!(is_live(&timer.generation, second));
    }

    #[test]
    fn fired_forgets_the_deadline_and_keeps_the_generation() {
        let mut timer = DeadlineTimer::default();
        timer.at_ms = Some(500);
        let armed = timer.generation.get();
        timer.fired();
        assert_eq!(timer.at_ms, None);
        assert!(is_live(&timer.generation, armed));
    }

    #[test]
    fn dropping_the_timer_makes_its_registration_stale() {
        let timer = DeadlineTimer::default();
        let generation = Rc::clone(&timer.generation);
        let armed = generation.get();
        drop(timer);
        assert!(!is_live(&generation, armed));
    }

    #[test]
    fn cancel_wraps_without_panicking_at_the_top_of_the_range() {
        let mut timer = DeadlineTimer::default();
        timer.generation.set(u64::MAX);
        timer.cancel();
        assert_eq!(timer.generation.get(), 0);
    }
}
