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

#[cfg(test)]
mod tests {
    use super::next_slow_retry_delay_ms;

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
}
