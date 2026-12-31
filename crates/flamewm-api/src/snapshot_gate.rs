//! Send pacing for bus signals that carry a whole snapshot (window list, system state).
//!
//! Every send copies the full snapshot onto the bus, and the bus charges each queued copy until the
//! subscriber reads it. A send is therefore allowed only once `SNAPSHOT_MIN_INTERVAL` has passed since
//! the previous send of the same signal. A change inside that interval is held by the caller, which
//! must wake at `deadline` (or after `wait_until_due`) so the held change still goes out.

use std::time::{Duration, Instant};

/// Smallest spacing between two sends of one whole-snapshot signal.
pub const SNAPSHOT_MIN_INTERVAL: Duration = Duration::from_millis(100);

/// `true` when a snapshot may be sent at `now`: never sent yet, or the interval has passed since `last`.
#[must_use]
pub fn is_due(last: Option<Instant>, now: Instant) -> bool {
    wait_until_due(last, now).is_none()
}

/// `None` when a send is due at `now`; otherwise the time left until the interval ends.
#[must_use]
pub fn wait_until_due(last: Option<Instant>, now: Instant) -> Option<Duration> {
    let last = last?;
    let elapsed = now.saturating_duration_since(last);
    SNAPSHOT_MIN_INTERVAL
        .checked_sub(elapsed)
        .filter(|left| !left.is_zero())
}

/// The instant the interval after `last` ends, or `None` when nothing was sent yet.
#[must_use]
pub fn deadline(last: Option<Instant>) -> Option<Instant> {
    last.map(|last| last + SNAPSHOT_MIN_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_send_is_never_held() {
        let now = Instant::now();
        assert!(is_due(None, now));
        assert_eq!(wait_until_due(None, now), None);
        assert_eq!(deadline(None), None);
    }

    #[test]
    fn send_is_held_until_the_interval_passes() {
        let last = Instant::now();
        let just_before =
            last + (SNAPSHOT_MIN_INTERVAL.checked_sub(Duration::from_millis(1))).unwrap();
        assert!(!is_due(Some(last), last));
        assert!(!is_due(Some(last), just_before));
        assert!(is_due(Some(last), last + SNAPSHOT_MIN_INTERVAL));
        assert_eq!(
            wait_until_due(Some(last), just_before),
            Some(Duration::from_millis(1))
        );
        assert_eq!(
            wait_until_due(Some(last), last + SNAPSHOT_MIN_INTERVAL),
            None
        );
    }

    #[test]
    fn deadline_is_the_end_of_the_interval() {
        let last = Instant::now();
        assert_eq!(deadline(Some(last)), Some(last + SNAPSHOT_MIN_INTERVAL));
    }
}
