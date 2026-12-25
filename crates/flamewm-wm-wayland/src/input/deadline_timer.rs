//! One-shot calloop timer keyed to a deadline on the caller's millisecond clock. Shake-to-locate and
//! the hot-corner dwell each keep one, so the loop wakes at their deadline and nothing polls. The
//! registration is replaced only when the deadline moves.

use std::time::Duration;

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{LoopHandle, RegistrationToken};

use crate::state::State;

#[derive(Debug, Default)]
pub(crate) struct DeadlineTimer {
    token: Option<RegistrationToken>,
    /// The deadline the registration fires at; `None` while nothing is armed.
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
        self.cancel(handle);
        let Some(at) = at_ms else {
            return;
        };
        // A deadline already due fires on the next turn, never with a zero-length timer spin.
        let delay = Duration::from_millis(at.saturating_sub(now_ms).max(1));
        let inserted = handle.insert_source(
            Timer::from_duration(delay),
            move |_, (), state: &mut State| {
                on_fire(state);
                TimeoutAction::Drop
            },
        );
        match inserted {
            Ok(token) => {
                self.token = Some(token);
                self.at_ms = Some(at);
            }
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-wayland: deadline timer failed: {error}");
            }
        }
    }

    /// Forgets the registration of the timer that is firing; calloop drops it after the callback.
    pub(crate) fn fired(&mut self) {
        self.token = None;
        self.at_ms = None;
    }

    /// Removes the registration, if one is armed.
    pub(crate) fn cancel(&mut self, handle: &LoopHandle<'static, State>) {
        if let Some(token) = self.token.take() {
            handle.remove(token);
        }
        self.at_ms = None;
    }
}
