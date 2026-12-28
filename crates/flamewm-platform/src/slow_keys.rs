//! Slow keys: a key counts only when it stays held for the delay. Pure state machine, next to
//! [`crate::sticky_keys`]. It holds no timers and no I/O. The caller feeds each press into
//! [`SlowKeys::press`] and each release into [`SlowKeys::release`], and forwards what the verdicts say.
//!
//! The decision is taken at release, so an accepted press reaches its client late by the hold time,
//! and it carries the press time it was made at. With the feature disabled, or with a zero delay,
//! every event passes through unchanged.

/// Keys that may be held back at once. A press beyond this passes through unfiltered.
pub const SLOTS: usize = 8;

/// Hold time, in milliseconds, a key needs before it is accepted. Used until a setting provides one.
pub const DEFAULT_DELAY_MS: u32 = 300;

/// What the caller does with a key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PressVerdict {
    /// Held back. Nothing reaches a client until the release decides.
    Hold,
    /// Not filtered: forward the press now.
    Pass,
}

/// What the caller does with a key release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseVerdict {
    /// The key was held for the delay: forward the press at `press_time`, then this release.
    Deliver { press_time: u32 },
    /// A tap shorter than the delay: forward neither event.
    Drop,
    /// Not filtered: forward the release.
    Pass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    code: u32,
    time: u32,
}

/// Slow-keys state. Default is disabled.
///
/// Times are milliseconds from any clock that wraps at `u32::MAX`, as X and Wayland event times do.
/// Hold times are measured with wrapping subtraction, so a press that straddles the wrap is timed right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlowKeys {
    delay_ms: u32,
    enabled: bool,
    held: [Option<Held>; SLOTS],
}

impl Default for SlowKeys {
    fn default() -> Self {
        Self::new(false, DEFAULT_DELAY_MS)
    }
}

impl SlowKeys {
    #[must_use]
    pub const fn new(enabled: bool, delay_ms: u32) -> Self {
        Self {
            delay_ms,
            enabled,
            held: [None; SLOTS],
        }
    }

    /// Enables or disables the filter. Disabling drops every held press.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }

    /// Drops every held press. Their releases then pass through.
    pub fn clear(&mut self) {
        self.held = [None; SLOTS];
    }

    /// Processes one key press. A press while a hold for the same key is open keeps the first press
    /// time, so auto-repeat does not restart the clock.
    pub fn press(&mut self, code: u32, time: u32) -> PressVerdict {
        if !self.enabled || self.delay_ms == 0 {
            return PressVerdict::Pass;
        }
        if self.holds(code) {
            return PressVerdict::Hold;
        }
        match self.held.iter_mut().find(|slot| slot.is_none()) {
            Some(slot) => {
                *slot = Some(Held { code, time });
                PressVerdict::Hold
            }
            None => PressVerdict::Pass,
        }
    }

    /// Processes one key release. A release of a key that was not held back passes through.
    pub fn release(&mut self, code: u32, time: u32) -> ReleaseVerdict {
        match self
            .held
            .iter_mut()
            .find(|slot| matches!(slot, Some(held) if held.code == code))
            .and_then(Option::take)
        {
            Some(held) if time.wrapping_sub(held.time) >= self.delay_ms => {
                ReleaseVerdict::Deliver {
                    press_time: held.time,
                }
            }
            Some(_) => ReleaseVerdict::Drop,
            None => ReleaseVerdict::Pass,
        }
    }

    fn holds(&self, code: u32) -> bool {
        self.held
            .iter()
            .any(|slot| matches!(slot, Some(held) if held.code == code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> SlowKeys {
        SlowKeys::new(true, 300)
    }

    #[test]
    fn default_is_disabled_with_the_default_delay() {
        assert_eq!(SlowKeys::default(), SlowKeys::new(false, DEFAULT_DELAY_MS));
    }

    #[test]
    fn disabled_passes_every_event() {
        let mut slow = SlowKeys::new(false, 300);
        assert_eq!(slow.press(30, 0), PressVerdict::Pass);
        assert_eq!(slow.release(30, 500), ReleaseVerdict::Pass);
    }

    #[test]
    fn zero_delay_passes_every_event() {
        let mut slow = SlowKeys::new(true, 0);
        assert_eq!(slow.press(30, 0), PressVerdict::Pass);
        assert_eq!(slow.release(30, 0), ReleaseVerdict::Pass);
    }

    #[test]
    fn key_held_for_the_delay_is_delivered_with_its_press_time() {
        let mut slow = on();
        assert_eq!(slow.press(30, 1000), PressVerdict::Hold);
        assert_eq!(
            slow.release(30, 1300),
            ReleaseVerdict::Deliver { press_time: 1000 },
            "exactly the delay counts"
        );
    }

    #[test]
    fn short_tap_is_dropped() {
        let mut slow = on();
        slow.press(30, 1000);
        assert_eq!(slow.release(30, 1299), ReleaseVerdict::Drop);
    }

    #[test]
    fn release_without_a_held_press_passes_through() {
        let mut slow = on();
        assert_eq!(slow.release(30, 1000), ReleaseVerdict::Pass);
    }

    #[test]
    fn second_release_passes_once_the_first_consumed_the_hold() {
        let mut slow = on();
        slow.press(30, 0);
        slow.release(30, 400);
        assert_eq!(slow.release(30, 500), ReleaseVerdict::Pass);
    }

    #[test]
    fn keys_are_timed_independently() {
        let mut slow = on();
        slow.press(30, 0);
        slow.press(31, 200);
        assert_eq!(
            slow.release(30, 300),
            ReleaseVerdict::Deliver { press_time: 0 }
        );
        assert_eq!(slow.release(31, 400), ReleaseVerdict::Drop);
    }

    #[test]
    fn auto_repeat_keeps_the_first_press_time() {
        let mut slow = on();
        slow.press(30, 0);
        assert_eq!(slow.press(30, 200), PressVerdict::Hold);
        assert_eq!(
            slow.release(30, 300),
            ReleaseVerdict::Deliver { press_time: 0 }
        );
    }

    #[test]
    fn hold_time_survives_a_clock_wrap() {
        let mut slow = on();
        // Pressed 100 ms before the wrap, released 200 ms after it: 300 ms held.
        slow.press(30, u32::MAX - 99);
        assert_eq!(
            slow.release(30, 200),
            ReleaseVerdict::Deliver {
                press_time: u32::MAX - 99
            }
        );
    }

    #[test]
    fn presses_beyond_the_slot_count_pass_and_a_freed_slot_is_reused() {
        let mut slow = on();
        for code in 0..SLOTS as u32 {
            assert_eq!(slow.press(code + 10, 0), PressVerdict::Hold);
        }
        assert_eq!(slow.press(99, 0), PressVerdict::Pass);
        assert_eq!(slow.release(99, 500), ReleaseVerdict::Pass);
        assert_eq!(
            slow.release(10, 500),
            ReleaseVerdict::Deliver { press_time: 0 }
        );
        assert_eq!(slow.press(99, 600), PressVerdict::Hold, "slot 10 is free");
    }

    #[test]
    fn disabling_drops_held_presses_and_their_releases_pass() {
        let mut slow = on();
        slow.press(30, 0);
        slow.set_enabled(false);
        assert_eq!(slow.press(31, 0), PressVerdict::Pass);
        slow.set_enabled(true);
        assert_eq!(slow.release(30, 500), ReleaseVerdict::Pass);
    }

    #[test]
    fn clear_drops_held_presses_but_keeps_the_feature_on() {
        let mut slow = on();
        slow.press(30, 0);
        slow.clear();
        assert_eq!(slow.release(30, 500), ReleaseVerdict::Pass);
        assert_eq!(slow.press(30, 600), PressVerdict::Hold);
    }
}
