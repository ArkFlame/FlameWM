//! Bounded retry for a failed `RandR` topology refresh.
//!
//! The refresh clears its "owed" flag before it queries the server. Without a retry, one failed
//! snapshot leaves the panels on the old layout until the next `RandR` event. The retry budget is
//! finite so a server that keeps failing cannot keep the loop awake.

use std::time::Duration;

/// Refresh attempts after the first failure before the change waits for the next `RandR` event.
pub(super) const RETRY_LIMIT: u8 = 3;

/// Delay before each retry, so a busy server has time to answer.
pub(super) const RETRY_DELAY: Duration = Duration::from_millis(250);

/// The attempt count after one more failed refresh: `Some(next)` while retries remain, `None` once
/// the budget is spent.
pub(super) fn after_failure(attempts: u8) -> Option<u8> {
    if attempts < RETRY_LIMIT {
        Some(attempts + 1)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_refresh_is_retried_exactly_the_limit_then_dropped() {
        let mut attempts = 0;
        let mut retries = 0;
        while let Some(next) = after_failure(attempts) {
            attempts = next;
            retries += 1;
        }
        assert_eq!(retries, RETRY_LIMIT);
        assert_eq!(after_failure(RETRY_LIMIT), None);
    }

    #[test]
    fn the_retry_delay_is_short_and_nonzero() {
        assert!(RETRY_DELAY > Duration::ZERO);
        assert!(RETRY_DELAY <= Duration::from_secs(1));
    }
}
