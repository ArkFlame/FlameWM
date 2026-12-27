//! A released output slider value, held on screen until the WM publishes that output again.
//!
//! Brightness and scale are shown from the WM's last published state. That state lags a release by
//! one control round trip, so without a hold the slider snapped back to the old level in that gap.

use std::time::{Duration, Instant};

/// Longest a released value stays on screen without the WM publishing a new level for its output.
pub(crate) const OUTPUT_HOLD_TIMEOUT: Duration = Duration::from_secs(2);

/// A value released on one output's slider. `baseline` is the level the WM published when the value
/// was released. Any other published level ends the hold, and so does the timeout.
#[derive(Clone, Debug)]
pub(crate) struct OutputHold<K, V> {
    pub(crate) key: K,
    baseline: Option<V>,
    value: V,
    since: Instant,
}

impl<K, V: Copy + PartialEq> OutputHold<K, V> {
    pub(crate) fn new(key: K, baseline: Option<V>, value: V, since: Instant) -> Self {
        Self {
            key,
            baseline,
            value,
            since,
        }
    }

    /// The value to show at `now`, given the level the WM last published for the output. `None` once
    /// the WM has published a different level, or the hold has reached `OUTPUT_HOLD_TIMEOUT`.
    pub(crate) fn shown(&self, published: Option<V>, now: Instant) -> Option<V> {
        let within = now.saturating_duration_since(self.since) < OUTPUT_HOLD_TIMEOUT;
        (within && published == self.baseline).then_some(self.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_value_shows_until_the_wm_publishes_a_different_level() {
        let t0 = Instant::now();
        let hold = OutputHold::new("DP-1".to_owned(), Some(40u8), 70u8, t0);
        assert_eq!(hold.shown(Some(40), t0), Some(70));
        assert_eq!(
            hold.shown(Some(40), t0 + Duration::from_millis(500)),
            Some(70)
        );
        assert_eq!(hold.shown(Some(70), t0 + Duration::from_millis(500)), None);
    }

    #[test]
    fn the_hold_ends_at_the_timeout_without_any_publish() {
        let t0 = Instant::now();
        let hold = OutputHold::new(String::from("DP-1"), Some(100u16), 110u16, t0);
        let just_before = (t0 + OUTPUT_HOLD_TIMEOUT)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert_eq!(hold.shown(Some(100), just_before), Some(110));
        assert_eq!(hold.shown(Some(100), t0 + OUTPUT_HOLD_TIMEOUT), None);
    }

    #[test]
    fn a_level_appearing_where_none_was_published_ends_the_hold() {
        let t0 = Instant::now();
        let hold = OutputHold::new(String::from("DP-1"), None, 55u8, t0);
        assert_eq!(hold.shown(None, t0), Some(55));
        assert_eq!(hold.shown(Some(55), t0), None);
    }
}
