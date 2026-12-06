//! Hard ceiling on full-scene builds (see docs/PERF_TECHNIQUES_2026-12-06.md, scene-build-budget).

use std::time::{Duration, Instant};

/// Length of the accounting window of [`BuildBudget`].
pub(crate) const BUILD_BUDGET_WINDOW: Duration = Duration::from_secs(1);
/// Full-scene build time allowed inside one window.
pub(crate) const BUILD_BUDGET_PER_SEC: Duration = Duration::from_millis(250);
/// Full-scene builds admitted inside one window.
pub(crate) const BUILD_CAP_PER_SEC: u32 = 60;

/// Rolling one-second allowance for full-scene builds. Pure: the caller injects the instants and the
/// measured build durations, so the arithmetic needs no clock and no GPU.
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) struct BuildBudget {
    window_start: Option<Instant>,
    spent: Duration,
    builds: u32,
}

impl BuildBudget {
    /// Admits a build that starts at `now`, or returns the instant the next window opens. An admitted
    /// build takes one of the window's slots whatever its duration turns out to be.
    pub(crate) fn admit(&mut self, now: Instant) -> Result<(), Instant> {
        let start = match self.window_start {
            Some(start) if now.saturating_duration_since(start) < BUILD_BUDGET_WINDOW => start,
            _ => {
                self.window_start = Some(now);
                self.spent = Duration::ZERO;
                self.builds = 0;
                now
            }
        };
        if self.spent >= BUILD_BUDGET_PER_SEC || self.builds >= BUILD_CAP_PER_SEC {
            return Err(start + BUILD_BUDGET_WINDOW);
        }
        self.builds += 1;
        Ok(())
    }

    /// Adds the measured time of an admitted build to the current window.
    pub(crate) fn record(&mut self, elapsed: Duration) {
        self.spent = self.spent.saturating_add(elapsed);
    }
}

#[cfg(test)]
mod build_budget_tests {
    use super::*;

    #[test]
    fn cheap_builds_run_up_to_the_cap_then_wait_for_the_next_window() {
        let start = Instant::now();
        let mut budget = BuildBudget::default();
        for n in 0..BUILD_CAP_PER_SEC {
            let now = start + Duration::from_millis(u64::from(n));
            assert_eq!(budget.admit(now), Ok(()));
            budget.record(Duration::from_micros(10));
        }
        assert_eq!(
            budget.admit(start + Duration::from_millis(60)),
            Err(start + BUILD_BUDGET_WINDOW)
        );
        assert_eq!(budget.admit(start + BUILD_BUDGET_WINDOW), Ok(()));
    }

    #[test]
    fn slow_builds_exhaust_the_time_budget_before_the_cap() {
        let start = Instant::now();
        let mut budget = BuildBudget::default();
        assert_eq!(budget.admit(start), Ok(()));
        budget.record(BUILD_BUDGET_PER_SEC);
        assert_eq!(
            budget.admit(start + Duration::from_millis(1)),
            Err(start + BUILD_BUDGET_WINDOW)
        );
    }

    #[test]
    fn a_build_under_budget_is_admitted_immediately() {
        let start = Instant::now();
        let mut budget = BuildBudget::default();
        assert_eq!(budget.admit(start), Ok(()));
        budget.record(Duration::from_millis(249));
        assert_eq!(budget.admit(start + Duration::from_millis(2)), Ok(()));
    }
}
