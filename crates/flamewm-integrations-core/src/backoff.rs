/// Shared exponential reconnect schedule used by the network and pulse controllers.
///
/// Advances `attempts` and clears `pending` once `maximum_attempts` is reached or the
/// reconnect is no longer pending. Returns the delay for this attempt, or `None` when
/// no further attempt is allowed.
pub fn next_reconnect_delay_ms(
    initial_ms: u64,
    maximum_ms: u64,
    maximum_attempts: u8,
    attempts: &mut u8,
    pending: &mut bool,
) -> Option<u64> {
    if !*pending || *attempts >= maximum_attempts {
        *pending = false;
        return None;
    }
    let shift = u32::from((*attempts).min(7));
    let delay = initial_ms.saturating_mul(1_u64 << shift).min(maximum_ms);
    *attempts = attempts.saturating_add(1);
    if *attempts >= maximum_attempts {
        *pending = false;
    }
    Some(delay)
}

/// Keep-alive retry schedule for an absent audio server. The first retry stays at 5 s; later
/// retries double up to a 60 s cap. There is no attempt limit: callers reset `attempts` on a
/// successful connection, which restores the 5 s first retry.
const SLOW_RETRY_INITIAL_MS: u64 = 5_000;
const SLOW_RETRY_MAXIMUM_MS: u64 = 60_000;

pub fn next_slow_retry_delay_ms(attempts: &mut u8) -> u64 {
    let shift = u32::from((*attempts).min(6));
    let delay = SLOW_RETRY_INITIAL_MS
        .saturating_mul(1_u64 << shift)
        .min(SLOW_RETRY_MAXIMUM_MS);
    *attempts = attempts.saturating_add(1);
    delay
}

/// Interest-gated keep-alive retry for an absent audio server.
///
/// While no consumer wants audio state the schedule is parked: `next_delay_ms` returns `None`, so
/// the caller must not arm a reactor wake. The first interest after a park makes one attempt due at
/// once (delay 0). Failed attempts then follow the slow schedule from its first step.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct InterestGatedRetry {
    attempts: u8,
    interested: bool,
    immediate_due: bool,
}

impl InterestGatedRetry {
    /// Records whether a consumer currently wants audio state. A new interest restarts the schedule.
    pub fn set_interest(&mut self, interested: bool) {
        if interested && !self.interested {
            self.attempts = 0;
            self.immediate_due = true;
        }
        if !interested {
            self.immediate_due = false;
        }
        self.interested = interested;
    }

    /// Clears the backoff after a successful connection, so the next failure starts at 5 s again.
    pub fn on_connected(&mut self) {
        self.attempts = 0;
        self.immediate_due = false;
    }

    /// Delay before the next retry, or `None` while parked. Consumes the immediate attempt.
    #[must_use]
    pub fn next_delay_ms(&mut self) -> Option<u64> {
        if !self.interested {
            return None;
        }
        if std::mem::take(&mut self.immediate_due) {
            return Some(0);
        }
        Some(next_slow_retry_delay_ms(&mut self.attempts))
    }
}

#[cfg(test)]
mod tests {
    use super::{InterestGatedRetry, next_slow_retry_delay_ms};

    #[test]
    fn slow_retry_doubles_from_five_seconds_and_caps_at_sixty() {
        let mut attempts = 0;
        let delays: Vec<u64> = (0..8)
            .map(|_| next_slow_retry_delay_ms(&mut attempts))
            .collect();
        assert_eq!(
            delays,
            [
                5_000, 10_000, 20_000, 40_000, 60_000, 60_000, 60_000, 60_000
            ]
        );
    }

    #[test]
    fn slow_retry_first_delay_is_identical_after_reset() {
        let mut attempts = 3;
        assert_eq!(next_slow_retry_delay_ms(&mut attempts), 40_000);
        attempts = 0;
        assert_eq!(next_slow_retry_delay_ms(&mut attempts), 5_000);
    }

    #[test]
    fn parked_retry_without_interest_never_arms_a_wake() {
        let mut retry = InterestGatedRetry::default();
        let before = retry;
        assert_eq!(retry.next_delay_ms(), None);
        assert_eq!(retry.next_delay_ms(), None);
        assert_eq!(retry, before);
    }

    #[test]
    fn first_interest_attempts_now_then_backs_off_from_five_seconds() {
        let mut retry = InterestGatedRetry::default();
        retry.set_interest(true);
        let delays: Vec<Option<u64>> = (0..4).map(|_| retry.next_delay_ms()).collect();
        assert_eq!(delays, [Some(0), Some(5_000), Some(10_000), Some(20_000)]);
    }

    #[test]
    fn losing_interest_parks_and_drops_the_pending_immediate_attempt() {
        let mut retry = InterestGatedRetry::default();
        retry.set_interest(true);
        retry.set_interest(false);
        assert_eq!(retry.next_delay_ms(), None);
        retry.set_interest(true);
        assert_eq!(retry.next_delay_ms(), Some(0));
    }

    #[test]
    fn new_interest_restarts_the_schedule_after_a_park() {
        let mut retry = InterestGatedRetry::default();
        retry.set_interest(true);
        let delays: Vec<Option<u64>> = (0..3).map(|_| retry.next_delay_ms()).collect();
        assert_eq!(delays, [Some(0), Some(5_000), Some(10_000)]);
        retry.set_interest(false);
        retry.set_interest(true);
        assert_eq!(retry.next_delay_ms(), Some(0));
        assert_eq!(retry.next_delay_ms(), Some(5_000));
    }

    #[test]
    fn successful_connection_resets_the_backoff_while_interested() {
        let mut retry = InterestGatedRetry::default();
        retry.set_interest(true);
        let delays: Vec<Option<u64>> = (0..4).map(|_| retry.next_delay_ms()).collect();
        assert_eq!(delays, [Some(0), Some(5_000), Some(10_000), Some(20_000)]);
        retry.on_connected();
        assert_eq!(retry.next_delay_ms(), Some(5_000));
    }
}
