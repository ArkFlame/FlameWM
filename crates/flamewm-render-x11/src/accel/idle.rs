//! Idle release policy of the GPU helper, as a pure state machine over caller-supplied instants.
//!
//! A device unused for [`IDLE_RELEASE`] is dropped. After that, an isolated request (a clock tick,
//! an icon hover) stays on the CPU path: only [`WAKE_REQUESTS`] requests within [`WAKE_WINDOW`], as
//! an animation or drag makes, start a helper again. This keeps a sparse repaint from restarting
//! the driver over and over.

use std::time::{Duration, Instant};

pub(super) const IDLE_RELEASE: Duration = Duration::from_secs(30);
pub(super) const WAKE_WINDOW: Duration = Duration::from_millis(500);
pub(super) const WAKE_REQUESTS: u32 = 3;

#[derive(Debug, Clone, Copy)]
pub(crate) enum IdleGate {
    /// Requests go to the device; `last_use` is the newest one.
    Awake { last_use: Option<Instant> },
    /// The device was released. `burst` is the start and size of the current run of requests.
    Dormant { burst: Option<(Instant, u32)> },
}

impl IdleGate {
    pub(crate) const fn new() -> Self {
        Self::Awake { last_use: None }
    }

    /// Records one request. `true` lets it use (or open) the device; `false` keeps it on the CPU.
    pub(super) fn request(&mut self, now: Instant) -> bool {
        if let Self::Dormant { burst } = *self {
            let (start, count) = match burst {
                Some((start, count)) if now.saturating_duration_since(start) <= WAKE_WINDOW => {
                    (start, count + 1)
                }
                _ => (now, 1),
            };
            if count < WAKE_REQUESTS {
                *self = Self::Dormant {
                    burst: Some((start, count)),
                };
                return false;
            }
        }
        *self = Self::Awake {
            last_use: Some(now),
        };
        true
    }

    /// When a held device becomes idle. `None` when nothing is held, so the loop can sleep.
    pub(super) fn deadline(&self, holding: bool) -> Option<Instant> {
        match *self {
            Self::Awake { last_use } if holding => last_use.map(|at| at + IDLE_RELEASE),
            _ => None,
        }
    }

    /// `true` once when the held device is due for release; the gate then turns dormant.
    pub(super) fn expire(&mut self, now: Instant, holding: bool) -> bool {
        let due = self.deadline(holding).is_some_and(|at| now >= at);
        if due {
            *self = Self::Dormant { burst: None };
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn released(t0: Instant) -> (IdleGate, Instant) {
        let mut gate = IdleGate::new();
        assert!(gate.request(t0));
        let later = t0 + IDLE_RELEASE;
        assert!(gate.expire(later, true));
        (gate, later)
    }

    #[test]
    fn a_held_device_expires_only_after_the_idle_period_since_its_last_use() {
        let t0 = Instant::now();
        let mut gate = IdleGate::new();
        assert_eq!(gate.deadline(true), None, "never used");
        assert!(gate.request(t0));
        assert!(gate.request(t0 + MS));
        assert_eq!(gate.deadline(true), Some(t0 + MS + IDLE_RELEASE));
        assert!(!gate.expire(t0 + IDLE_RELEASE, true));
        assert!(gate.expire(t0 + MS + IDLE_RELEASE, true));
        assert_eq!(gate.deadline(true), None);
        assert!(!gate.expire(t0 + IDLE_RELEASE * 3, true), "fires once");
    }

    #[test]
    fn nothing_held_means_no_wakeup_and_no_release() {
        let t0 = Instant::now();
        let mut gate = IdleGate::new();
        assert!(gate.request(t0));
        assert_eq!(gate.deadline(false), None);
        assert!(!gate.expire(t0 + IDLE_RELEASE * 2, false));
    }

    #[test]
    fn sparse_requests_after_release_stay_on_the_cpu() {
        let (mut gate, mut now) = released(Instant::now());
        for _ in 0..10 {
            now += Duration::from_secs(60);
            assert!(!gate.request(now));
            assert!(!gate.request(now + MS), "a two-op repaint is not a burst");
        }
    }

    #[test]
    fn a_burst_after_release_wakes_the_device_again() {
        let (mut gate, now) = released(Instant::now());
        assert!(!gate.request(now));
        assert!(!gate.request(now + 16 * MS));
        assert!(gate.request(now + 32 * MS));
        assert!(gate.request(now + Duration::from_secs(5)), "stays awake");
        assert_eq!(
            gate.deadline(true),
            Some(now + Duration::from_secs(5) + IDLE_RELEASE)
        );
    }
}
