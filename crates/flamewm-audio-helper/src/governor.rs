//! Pure pacing rules that keep the equalizer from looping: a settle time before a target is used,
//! a growing wait between filter loads and default re-writes, and a circuit breaker.

use std::time::{Duration, Instant};

/// A target must be listed unchanged this long before a filter is loaded on it.
pub const SETTLE: Duration = Duration::from_secs(1);
/// Bluetooth sinks are recreated while the link and profile come up.
pub const SETTLE_BLUETOOTH: Duration = Duration::from_secs(3);
const WAIT_FIRST: Duration = Duration::from_secs(1);
const WAIT_MAX: Duration = Duration::from_secs(30);
/// The wait and the breaker count reset only after the filter stayed healthy this long.
const STABLE: Duration = Duration::from_secs(60);
const WINDOW: Duration = Duration::from_secs(120);
/// More actions than this inside [`WINDOW`] open the breaker.
const MAX_IN_WINDOW: usize = 5;
const COOL_DOWN: Duration = Duration::from_secs(600);

/// How long the same sink (name and server id) has been the wanted target.
#[derive(Default)]
pub struct Settle {
    seen: Option<(String, u32, Instant)>,
}

impl Settle {
    pub fn settled(&mut self, name: &str, id: u32, now: Instant) -> bool {
        if !matches!(&self.seen, Some((n, i, _)) if n == name && *i == id) {
            self.seen = Some((name.to_owned(), id, now));
        }
        self.ready_at().is_some_and(|at| now >= at)
    }

    pub fn ready_at(&self) -> Option<Instant> {
        self.seen.as_ref().map(|(name, _, since)| {
            *since
                + if name.starts_with("bluez_") {
                    SETTLE_BLUETOOTH
                } else {
                    SETTLE
                }
        })
    }

    pub fn clear(&mut self) {
        self.seen = None;
    }
}

/// Gate for actions that create server events: filter loads and default re-writes.
#[derive(Default)]
pub struct Governor {
    recent: Vec<Instant>,
    level: u32,
    next_at: Option<Instant>,
    stable_since: Option<Instant>,
    open_until: Option<Instant>,
}

impl Governor {
    pub fn healthy(&mut self, now: Instant) {
        self.stable_since.get_or_insert(now);
    }

    /// Ends a healthy period; only one of at least [`STABLE`] forgets the history.
    pub fn unhealthy(&mut self, now: Instant) {
        if self
            .stable_since
            .take()
            .is_some_and(|since| now.duration_since(since) >= STABLE)
        {
            self.reset();
        }
    }

    /// A user change: start over.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn is_open(&self, now: Instant) -> bool {
        self.open_until.is_some_and(|until| now < until)
    }

    pub fn ready(&self, now: Instant) -> bool {
        !self.is_open(now) && self.next_at.is_none_or(|at| now >= at)
    }

    /// Accounts for one action. `false` means the breaker just opened and the action must not run.
    pub fn take(&mut self, now: Instant) -> bool {
        self.recent.retain(|at| now.duration_since(*at) < WINDOW);
        if self.recent.len() >= MAX_IN_WINDOW {
            self.recent.clear();
            self.open_until = Some(now + COOL_DOWN);
            eprintln!(
                "flamewm-audio-helper: equalizer keeps restarting; bypassed, audio goes directly to the device (retry in {} s or on a settings change)",
                COOL_DOWN.as_secs()
            );
            return false;
        }
        self.recent.push(now);
        let wait = WAIT_FIRST
            .saturating_mul(2u32.saturating_pow(self.level))
            .min(WAIT_MAX);
        self.level = self.level.saturating_add(1);
        self.next_at = Some(now + wait);
        true
    }

    pub fn deadlines(&self) -> impl Iterator<Item = Instant> {
        self.next_at.into_iter().chain(self.open_until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn the_wait_grows_and_a_brief_success_does_not_reset_it() {
        let start = Instant::now();
        let mut governor = Governor::default();
        assert!(governor.take(start));
        assert!(!governor.ready(start));
        assert!(governor.ready(start + secs(1)));
        governor.healthy(start + secs(1));
        governor.unhealthy(start + secs(2));
        assert!(governor.take(start + secs(2)));
        assert!(!governor.ready(start + secs(3)));
        assert!(governor.ready(start + secs(4)));
    }

    #[test]
    fn a_stable_period_resets_the_wait() {
        let start = Instant::now();
        let mut governor = Governor::default();
        assert!(governor.take(start));
        assert!(governor.take(start + secs(1)));
        governor.healthy(start + secs(2));
        let later = start + secs(2) + STABLE;
        governor.unhealthy(later);
        assert!(governor.take(later));
        assert!(governor.ready(later + WAIT_FIRST));
    }

    #[test]
    fn the_breaker_opens_and_closes_after_the_cool_down_or_a_user_change() {
        let start = Instant::now();
        let mut governor = Governor::default();
        for n in 0..MAX_IN_WINDOW as u64 {
            assert!(governor.take(start + secs(n * 16)));
        }
        let now = start + secs(90);
        assert!(!governor.take(now));
        assert!(
            governor.is_open(now)
                && !governor.ready((now + COOL_DOWN).checked_sub(secs(1)).unwrap())
        );
        assert!(governor.ready(now + COOL_DOWN));
        governor.reset();
        assert!(governor.ready(now));
    }

    #[test]
    fn a_target_must_stay_put_and_bluetooth_waits_longer() {
        let start = Instant::now();
        let mut settle = Settle::default();
        assert!(!settle.settled("alsa_output.a", 1, start));
        assert!(settle.settled("alsa_output.a", 1, start + SETTLE));
        assert!(!settle.settled("bluez_output.x", 2, start + secs(2)));
        assert!(!settle.settled("bluez_output.x", 2, start + secs(4)));
        assert!(
            !settle.settled("bluez_output.x", 3, start + secs(5)),
            "new node"
        );
        assert!(settle.settled("bluez_output.x", 3, start + secs(5) + SETTLE_BLUETOOTH));
    }
}
