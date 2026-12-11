//! Adaptive render-time budget for the render-retry and fence-wait paths.
//!
//! Replaces the constant `RETRY_RENDER_BUDGET` (4 ms) in `drm/mod.rs`. Pure: no clocks, no DRM.
//! The caller reports each paint's wall time with [`RenderBudget::record`] and reads
//! [`RenderBudget::budget`] when it plans the next retry.
//!
//! Estimate = `max(EWMA, nearest-rank p95 of the last WINDOW samples)`, plus 1/8 headroom, clamped
//! to `[floor, ceiling]`. Rules:
//! * The window holds heavy frames for `WINDOW` paints. A heavy/cheap alternation therefore reads
//!   one steady budget (the heavy one) instead of toggling between two.
//! * The EWMA (weight 1/4) follows a sustained load shift faster than the window forgets it.
//! * Every sample is capped at `SAMPLE_CAP`, so one stall cannot pin the budget at the ceiling
//!   for longer than the window.
//! * Output is always inside `[floor, ceiling]`. With no samples the budget is the clamped initial.
//!
//! Integrator: add `mod render_budget;` to `drm/mod.rs`, one `RenderBudget::for_vblank` per output,
//! and follow `docs/fusion/hunks/render-budget-hooks.md`.

#![allow(dead_code)]

use std::time::Duration;

/// Samples kept for the percentile.
pub(crate) const WINDOW: usize = 16;
/// EWMA weight of a new sample is `1 / 2^EWMA_SHIFT`.
const EWMA_SHIFT: u32 = 2;
/// Any single recorded sample is capped to this many nanoseconds.
const SAMPLE_CAP_NS: u64 = 100_000_000;
/// Headroom is `estimate / HEADROOM_DIVISOR` (12.5 %).
const HEADROOM_DIVISOR: u64 = 8;
/// Starting budget for an output, matching the constant it replaces.
const INITIAL_NS: u64 = 4_000_000;
/// Lower bound of the per-output budget (`docs/fusion/RENDER_PATH_V2.md` S2: 2 ms).
const FLOOR_NS: u64 = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RenderBudget {
    initial_ns: u64,
    floor_ns: u64,
    ceiling_ns: u64,
    /// Valid only while `len > 0`. Seeded by the first sample, not by zero.
    ewma_ns: u64,
    window: [u64; WINDOW],
    len: usize,
    next: usize,
}

fn to_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// Recompute the wake for an already scheduled presentation without moving its target.
/// A target that has passed must instead be planned anew.
pub(crate) fn rescheduled_render_start(
    now_ns: u64,
    target_ns: u64,
    budget: Duration,
    safety: Duration,
) -> Option<u64> {
    (target_ns > now_ns).then(|| {
        target_ns
            .saturating_sub(to_ns(budget).saturating_add(to_ns(safety)))
            .max(now_ns)
    })
}

impl RenderBudget {
    /// `initial` is used until the first sample. `floor` and `ceiling` bound every answer; a
    /// ceiling below the floor is raised to it.
    pub(crate) fn new(initial: Duration, floor: Duration, ceiling: Duration) -> Self {
        let floor_ns = to_ns(floor);
        Self {
            initial_ns: to_ns(initial),
            floor_ns,
            ceiling_ns: to_ns(ceiling).max(floor_ns),
            ewma_ns: 0,
            window: [0; WINDOW],
            len: 0,
            next: 0,
        }
    }

    /// Per-output defaults: 4 ms start, floor 2 ms, ceiling 2 vblanks (`RENDER_PATH_V2` S2).
    pub(crate) fn for_vblank(vblank: Duration) -> Self {
        Self::new(
            Duration::from_nanos(INITIAL_NS),
            Duration::from_nanos(FLOOR_NS),
            vblank.saturating_mul(2),
        )
    }

    /// Changes the bounds, for example after a refresh change. Samples are kept.
    pub(crate) fn set_bounds(&mut self, floor: Duration, ceiling: Duration) {
        self.floor_ns = to_ns(floor);
        self.ceiling_ns = to_ns(ceiling).max(self.floor_ns);
    }

    /// Records one paint's render duration. Samples above `SAMPLE_CAP` are capped.
    pub(crate) fn record(&mut self, elapsed: Duration) {
        let sample = to_ns(elapsed).min(SAMPLE_CAP_NS);
        if self.len == 0 {
            self.ewma_ns = sample;
        } else {
            let e = self.ewma_ns as i64;
            let s = sample as i64;
            self.ewma_ns = (e + (s - e) / (1i64 << EWMA_SHIFT)) as u64;
        }
        self.window[self.next] = sample;
        self.next = (self.next + 1) % WINDOW;
        self.len = (self.len + 1).min(WINDOW);
    }

    /// The render-time budget to use for the next retry. Always within `[floor, ceiling]`.
    pub(crate) fn budget(&self) -> Duration {
        let base = match self.estimate_ns() {
            Some(e) => e + e / HEADROOM_DIVISOR,
            None => self.initial_ns,
        };
        Duration::from_nanos(base.clamp(self.floor_ns, self.ceiling_ns))
    }

    /// Raw estimate before headroom and clamping, or `None` with no samples. For telemetry.
    pub(crate) fn estimate(&self) -> Option<Duration> {
        self.estimate_ns().map(Duration::from_nanos)
    }

    /// Samples currently in the window (at most `WINDOW`).
    pub(crate) fn samples(&self) -> usize {
        self.len
    }

    /// Forgets all samples. The next budget is the clamped initial value.
    pub(crate) fn reset(&mut self) {
        self.len = 0;
        self.next = 0;
        self.ewma_ns = 0;
    }

    fn estimate_ns(&self) -> Option<u64> {
        if self.len == 0 {
            return None;
        }
        Some(self.ewma_ns.max(self.p95_ns()))
    }

    /// Nearest-rank-below p95 over the window: index `floor((n - 1) * 0.95)` of the sorted samples.
    /// For 16 samples that is the second largest, so one outlier does not set the budget alone.
    fn p95_ns(&self) -> u64 {
        let n = self.len;
        let mut buf = [0u64; WINDOW];
        buf[..n].copy_from_slice(&self.window[..n]);
        buf[..n].sort_unstable();
        buf[(n - 1) * 95 / 100]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn ms(v: u64) -> Duration {
        Duration::from_nanos(v * MS)
    }

    fn budget_ns(b: &RenderBudget) -> u64 {
        b.budget().as_nanos() as u64
    }

    fn std_budget() -> RenderBudget {
        RenderBudget::new(ms(4), ms(1), ms(50))
    }

    #[test]
    fn reschedule_keeps_target_and_renders_immediately_when_late() {
        assert_eq!(
            rescheduled_render_start(5 * MS, 16 * MS, ms(4), ms(1)),
            Some(11 * MS)
        );
        assert_eq!(
            rescheduled_render_start(12 * MS, 16 * MS, ms(4), ms(1)),
            Some(12 * MS)
        );
        assert_eq!(
            rescheduled_render_start(16 * MS, 16 * MS, ms(4), ms(1)),
            None
        );
        assert_eq!(
            rescheduled_render_start(1, 2, Duration::MAX, ms(1)),
            Some(1)
        );
    }

    #[test]
    fn empty_budget_is_initial_clamped_into_bounds() {
        assert_eq!(budget_ns(&RenderBudget::new(ms(4), ms(2), ms(16))), 4 * MS);
        assert_eq!(budget_ns(&RenderBudget::new(ms(1), ms(2), ms(16))), 2 * MS);
        assert_eq!(
            budget_ns(&RenderBudget::new(ms(40), ms(2), ms(16))),
            16 * MS
        );
    }

    #[test]
    fn ceiling_below_floor_is_raised_to_floor() {
        let b = RenderBudget::new(ms(3), ms(5), ms(1));
        assert_eq!(budget_ns(&b), 5 * MS);
    }

    #[test]
    fn first_sample_seeds_the_ewma_instead_of_decaying_from_zero() {
        let mut b = std_budget();
        b.record(ms(4));
        assert_eq!(b.estimate(), Some(ms(4)));
        assert_eq!(b.samples(), 1);
    }

    #[test]
    fn constant_render_settles_to_estimate_plus_headroom() {
        let mut b = std_budget();
        for _ in 0..100 {
            b.record(ms(3));
        }
        assert_eq!(b.estimate(), Some(ms(3)));
        // 3 ms + 3 ms / 8 = 3.375 ms, exact in integer ns.
        assert_eq!(budget_ns(&b), 3_375_000);
    }

    #[test]
    fn ewma_moves_by_a_quarter_of_the_difference() {
        let mut b = std_budget();
        b.record(ms(4));
        b.record(Duration::ZERO);
        // EWMA: 4 + (0 - 4) / 4 = 3 ms. p95 over {0, 4} is 0, so the estimate is the EWMA.
        assert_eq!(b.estimate(), Some(ms(3)));
        assert_eq!(b.ewma_ns, 3 * MS);
    }

    #[test]
    fn a_single_huge_sample_is_capped_and_clamped_to_the_ceiling() {
        let mut b = std_budget();
        b.record(Duration::from_secs(10));
        assert_eq!(b.estimate(), Some(ms(100)));
        assert_eq!(budget_ns(&b), 50 * MS);
    }

    #[test]
    fn zero_renders_hold_at_the_floor() {
        let mut b = std_budget();
        for _ in 0..40 {
            b.record(Duration::ZERO);
        }
        assert_eq!(b.estimate(), Some(Duration::ZERO));
        assert_eq!(budget_ns(&b), MS);
    }

    #[test]
    fn p95_ignores_one_outlier_in_the_window() {
        // Window: one 5 ms sample first, then fifteen 1 ms samples.
        let mut b = std_budget();
        b.record(ms(5));
        for _ in 0..15 {
            b.record(ms(1));
        }
        // Sorted: 1 x15, 5. Index floor(15 * 0.95) = 14 is 1 ms.
        assert_eq!(b.p95_ns(), MS);
        // The EWMA carries the spike but it decays by 3/4 per sample: about 1.05 ms now.
        let e = b.estimate().unwrap();
        assert!(e < Duration::from_micros(1100), "estimate {e:?}");
    }

    #[test]
    fn heavy_cheap_alternation_reads_one_steady_budget_after_warm_up() {
        let mut b = RenderBudget::new(ms(4), ms(1), ms(50));
        let mut reads = Vec::new();
        for i in 0..128 {
            b.record(if i % 2 == 0 { ms(8) } else { ms(1) });
            reads.push(budget_ns(&b));
        }
        // Once the window is full it holds 8 heavy and 8 cheap, so p95 is 8 ms at every step.
        for (i, r) in reads.iter().enumerate().skip(WINDOW) {
            assert_eq!(*r, 9 * MS, "read {i} oscillated");
        }
    }

    #[test]
    fn heavy_cheap_alternation_never_drops_below_heavy_once_window_is_full() {
        let mut b = RenderBudget::new(ms(4), ms(1), ms(50));
        for i in 0..WINDOW * 2 {
            b.record(if i % 2 == 0 { ms(8) } else { ms(1) });
            if i + 1 >= WINDOW {
                assert!(budget_ns(&b) >= 9 * MS, "dropped at {i}");
            }
        }
    }

    #[test]
    fn budget_decays_after_the_heavy_frames_leave_the_window() {
        let mut b = RenderBudget::new(ms(4), ms(1), ms(50));
        for _ in 0..WINDOW {
            b.record(ms(8));
        }
        assert!(budget_ns(&b) >= 9 * MS);
        for _ in 0..WINDOW {
            b.record(ms(1));
        }
        // Window is all 1 ms; EWMA is about 1.07 ms, so the budget is about 1.2 ms.
        assert!(budget_ns(&b) < 1_500_000, "budget {}", budget_ns(&b));
        assert!(budget_ns(&b) >= MS);
    }

    #[test]
    fn window_keeps_only_the_last_sixteen_samples() {
        let mut b = RenderBudget::new(ms(4), ms(1), ms(50));
        for _ in 0..WINDOW {
            b.record(ms(1));
        }
        for _ in 0..WINDOW {
            b.record(ms(3));
        }
        assert_eq!(b.samples(), WINDOW);
        assert_eq!(b.p95_ns(), 3 * MS);
        // EWMA ~2.98 ms, p95 3 ms: estimate 3 ms, budget 3.375 ms.
        assert_eq!(budget_ns(&b), 3_375_000);
    }

    #[test]
    fn sample_count_saturates_at_window_size() {
        let mut b = std_budget();
        for _ in 0..1000 {
            b.record(ms(2));
        }
        assert_eq!(b.samples(), WINDOW);
    }

    #[test]
    fn reset_returns_to_the_clamped_initial() {
        let mut b = std_budget();
        for _ in 0..WINDOW {
            b.record(ms(20));
        }
        b.reset();
        assert_eq!(b.samples(), 0);
        assert_eq!(b.estimate(), None);
        assert_eq!(budget_ns(&b), 4 * MS);
    }

    #[test]
    fn set_bounds_clamps_the_answer_and_keeps_samples() {
        let mut b = RenderBudget::new(ms(4), ms(1), ms(50));
        b.record(ms(20));
        b.set_bounds(ms(1), ms(10));
        assert_eq!(budget_ns(&b), 10 * MS);
        assert_eq!(b.samples(), 1);
    }

    #[test]
    fn for_vblank_uses_two_vblank_ceiling_and_two_ms_floor() {
        // 60 Hz: ceiling 33_333_332 ns.
        let mut b = RenderBudget::for_vblank(Duration::from_nanos(16_666_666));
        assert_eq!(budget_ns(&b), 4 * MS);
        b.record(ms(40));
        assert_eq!(budget_ns(&b), 33_333_332);
        // 144 Hz: ceiling 13_888_888 ns, so a 9 ms render still leaves room under it.
        let mut fast = RenderBudget::for_vblank(Duration::from_nanos(6_944_444));
        fast.record(ms(9));
        assert_eq!(fast.budget(), Duration::from_nanos(9 * MS + 9 * MS / 8));
        // Floor: a quick render cannot drop the budget under 2 ms.
        let mut quick = RenderBudget::for_vblank(Duration::from_nanos(6_944_444));
        quick.record(Duration::from_micros(100));
        assert_eq!(budget_ns(&quick), 2 * MS);
    }

    #[test]
    fn budget_is_always_within_bounds_for_any_sequence() {
        let mut b = RenderBudget::new(ms(4), ms(2), ms(30));
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..5000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            b.record(Duration::from_nanos(x % 200 * MS / 10));
            let v = budget_ns(&b);
            assert!((2 * MS..=30 * MS).contains(&v), "out of bounds: {v}");
        }
    }

    #[test]
    fn extreme_duration_does_not_overflow() {
        let mut b = std_budget();
        b.record(Duration::MAX);
        assert_eq!(b.estimate(), Some(ms(100)));
        assert!(budget_ns(&b) <= 50 * MS);
    }
}
