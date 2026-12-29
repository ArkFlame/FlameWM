//! Per-output frame clock, render path v2 stage S1 (`docs/fusion/RENDER_PATH_V2.md`).
//!
//! Pure state machine: no DRM, no timers, no clock reads. The caller feeds every flip
//! completion as `on_flip(seq, ts_ns)` and asks for a schedule with an explicit `now_ns`.
//! Times are monotonic nanoseconds. Refresh is in millihertz so 59.94 Hz is exact.
//!
//! Rules:
//! * The vblank grid is anchored at the last real flip timestamp and stepped by the interval
//!   from the mode. The interval is never measured from flips, so a flip sequence that skips
//!   vblanks cannot pull the clock to half rate.
//! * Missed vblanks come from the CRTC sequence gap, not from a timer guess.
//! * Sequence numbers must strictly increase and timestamps must not go backwards. A repeated
//!   or older flip is ignored.
//! * Present deadline = next grid vblank - render estimate - safety margin. A frame whose render
//!   cannot finish before the nearest vblank moves to the next grid vblank, never to a fixed
//!   16 ms retry. The render estimate is clamped to 2 vblanks, as `KWin` does.
//! * VRR: a flip may land at any instant in `[last + min_gap, last + max_gap]`. The shortest gap
//!   comes from the highest refresh, the forced-refresh deadline from the lowest.
//!
//! Integrator: add `mod frame_clock;` to `crates/flamewm-wm-wayland/src/drm/mod.rs`.
//! This file is deliberately not registered by its author.

#![allow(dead_code)]

/// `1e12`: nanoseconds times millihertz, so `NS_TIMES_MHZ / mhz` is one period in ns.
const NS_TIMES_MHZ: u64 = 1_000_000_000_000;
/// Refresh floor (1 Hz). Lower values are clamped so the period stays finite.
const MIN_REFRESH_MHZ: u32 = 1_000;
/// Render estimates are clamped to this many vblanks.
const RENDER_CLAMP_VBLANKS: u64 = 2;
/// A fixed-mode flip whose timestamp misses the predicted grid point by more than a quarter
/// vblank counts as a drift resync: the grid re-anchors on it, and the event is recorded.
const DRIFT_RESYNC_DIVISOR: u64 = 4;

/// Output mode as the clock sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Fixed refresh in millihertz (60 Hz = `60_000`, 59.94 Hz = `59_940`).
    Fixed { refresh_mhz: u32 },
    /// Variable refresh. The panel accepts flips whose cadence lies in `[min_mhz, max_mhz]`.
    Vrr { min_mhz: u32, max_mhz: u32 },
}

impl Mode {
    fn normalized(self) -> Self {
        match self {
            Mode::Fixed { refresh_mhz } => Mode::Fixed {
                refresh_mhz: refresh_mhz.max(MIN_REFRESH_MHZ),
            },
            Mode::Vrr { min_mhz, max_mhz } => {
                let min = min_mhz.max(MIN_REFRESH_MHZ);
                Mode::Vrr {
                    min_mhz: min,
                    max_mhz: max_mhz.max(min),
                }
            }
        }
    }
}

/// One real flip: the CRTC sequence number and its hardware timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Flip {
    pub seq: u64,
    pub ts_ns: u64,
}

/// What [`FrameClock::on_flip`] did with a flip event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlipOutcome {
    /// First flip after creation or a mode change. The phase is anchored, nothing is missed.
    Anchored,
    /// Accepted. `missed` vblanks were skipped between the previous and this sequence number.
    Advanced { missed: u64 },
    /// Repeated, older or time-reversed flip. Ignored, state unchanged.
    Stale,
}

/// A schedule for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// When the frame should hit the screen.
    pub present_at_ns: u64,
    /// When the render should start. Never earlier than `now_ns`.
    pub render_start_ns: u64,
    /// Fixed mode: grid vblanks skipped because the render could not make the nearest one.
    pub skipped_vblanks: u64,
    /// True when the schedule could not be met as asked: the nearest vblank was skipped (fixed),
    /// or the render cannot finish before the forced-refresh deadline (VRR).
    pub late: bool,
}

/// Frame clock for one output. Copy-cheap; the caller owns it per CRTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameClock {
    mode: Mode,
    anchor: Option<Flip>,
    missed: u64,
    resyncs: u64,
    /// Fixed-mode flips whose gap from the previous flip exceeded 1.5 vblanks with no vblank skipped:
    /// the flip itself came late. Lifetime count, like `resyncs`.
    late: u64,
    /// Presentation target of the frame planned for the next paint. A late wake reschedules its render
    /// start against this target instead of planning a new vblank. Cleared on submit, cancel and mode change.
    held_target_ns: Option<u64>,
}

impl FrameClock {
    pub(crate) fn new(mode: Mode) -> Self {
        Self {
            mode: mode.normalized(),
            anchor: None,
            missed: 0,
            resyncs: 0,
            late: 0,
            held_target_ns: None,
        }
    }

    /// The presentation target of the planned frame, or `None` when no frame is held.
    pub(crate) fn held_target(&self) -> Option<u64> {
        self.held_target_ns
    }

    /// Stores (`Some`) or clears (`None`) the presentation target of the frame being planned.
    pub(crate) fn set_held_target(&mut self, target_ns: Option<u64>) {
        self.held_target_ns = target_ns;
    }

    /// Fixed-mode flips whose timestamp drifted off the predicted grid point by more than a
    /// quarter vblank (panel clock drift, timestamp jump). Lifetime count, kept across mode changes.
    pub(crate) fn drift_resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Fixed-mode flips that arrived more than 1.5 vblanks after the previous flip with none skipped
    /// (see `FrameClock::late`). Lifetime count.
    pub(crate) fn late_flips(&self) -> u64 {
        self.late
    }

    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// The last accepted flip, or `None` before the first flip after creation or a mode change.
    pub(crate) fn last_flip(&self) -> Option<Flip> {
        self.anchor
    }

    /// Total vblanks skipped over the clock's lifetime (sum of sequence gaps).
    pub(crate) fn missed_flips(&self) -> u64 {
        self.missed
    }

    /// Grid step: the fixed vblank period, or the shortest VRR frame gap (highest refresh).
    pub(crate) fn interval_ns(&self) -> u64 {
        match self.mode {
            Mode::Fixed { refresh_mhz } => period_ns(refresh_mhz),
            Mode::Vrr { max_mhz, .. } => period_ns(max_mhz),
        }
    }

    /// Records one flip completion. Sequence gaps add to [`Self::missed_flips`].
    pub(crate) fn on_flip(&mut self, seq: u64, ts_ns: u64) -> FlipOutcome {
        let Some(prev) = self.anchor else {
            self.anchor = Some(Flip { seq, ts_ns });
            return FlipOutcome::Anchored;
        };
        if seq <= prev.seq || ts_ns < prev.ts_ns {
            return FlipOutcome::Stale;
        }
        let missed = seq - prev.seq - 1;
        self.missed += missed;
        if missed == 0
            && let Mode::Fixed { .. } = self.mode
        {
            let step = self.interval_ns();
            let predicted = prev.ts_ns.saturating_add(step);
            let drift = ts_ns.abs_diff(predicted);
            if drift > step / DRIFT_RESYNC_DIVISOR {
                self.resyncs += 1;
            }
            // Same rule as `frame_timing::classify`: a gap over 1.5 periods with no skipped vblank.
            if ts_ns.saturating_sub(prev.ts_ns).saturating_mul(2) > step.saturating_mul(3) {
                self.late += 1;
            }
        }
        self.anchor = Some(Flip { seq, ts_ns });
        FlipOutcome::Advanced { missed }
    }

    /// Records a flip whose sequence is the DRM 32-bit vblank counter. The counter wraps at 2^32;
    /// the sequence is unwrapped against the last accepted flip, so a wrap is an advance, not a
    /// stale flip. Behind-the-anchor values (delta <= 0 in wrapping i32 arithmetic) are stale.
    pub(crate) fn on_flip_u32(&mut self, seq: u32, ts_ns: u64) -> FlipOutcome {
        let widened = match self.anchor {
            None => u64::from(seq),
            Some(prev) => {
                let delta = seq.wrapping_sub(prev.seq as u32) as i32;
                if delta <= 0 {
                    return FlipOutcome::Stale;
                }
                prev.seq.wrapping_add(u64::from(delta as u32))
            }
        };
        self.on_flip(widened, ts_ns)
    }

    /// Applies a mode. A different mode drops the phase: a modeset restarts the CRTC sequence,
    /// so predictions wait for the next real flip. The same mode is a no-op.
    pub(crate) fn set_mode(&mut self, mode: Mode) {
        let mode = mode.normalized();
        if mode != self.mode {
            self.mode = mode;
            self.anchor = None;
            self.held_target_ns = None;
        }
    }

    /// Fixed: first grid vblank strictly after `now_ns`. VRR: earliest legal flip at or after
    /// `now_ns`. `None` before the first flip.
    pub(crate) fn next_vblank(&self, now_ns: u64) -> Option<u64> {
        let anchor = self.anchor?;
        let step = self.interval_ns();
        match self.mode {
            Mode::Fixed { .. } => Some(grid_after(anchor.ts_ns, step, now_ns)),
            Mode::Vrr { .. } => Some(anchor.ts_ns.saturating_add(step).max(now_ns)),
        }
    }

    /// Schedules one frame. `render_ns` is the render estimate, `safety_ns` the margin.
    /// The present deadline is `next_vblank - render - safety`, and the render starts there.
    pub(crate) fn plan(&self, now_ns: u64, render_ns: u64, safety_ns: u64) -> Plan {
        let step = self.interval_ns();
        let need = render_ns
            .min(RENDER_CLAMP_VBLANKS.saturating_mul(step))
            .saturating_add(safety_ns);
        match self.mode {
            Mode::Fixed { .. } => self.plan_fixed(now_ns, need, step),
            Mode::Vrr { min_mhz, .. } => self.plan_vrr(now_ns, need, period_ns(min_mhz)),
        }
    }

    fn plan_fixed(&self, now_ns: u64, need: u64, step: u64) -> Plan {
        let Some(anchor) = self.anchor else {
            // No phase yet: present as soon as the render allows.
            return Plan {
                present_at_ns: now_ns.saturating_add(need),
                render_start_ns: now_ns,
                skipped_vblanks: 0,
                late: false,
            };
        };
        let first = grid_after(anchor.ts_ns, step, now_ns);
        let earliest_ok = now_ns.saturating_add(need);
        let (present, skipped) = if first >= earliest_ok {
            (first, 0)
        } else {
            // Step whole vblanks until the render fits again: the next grid vblank, not a timer.
            let deficit = earliest_ok - first;
            let steps = deficit.div_ceil(step);
            (first.saturating_add(steps.saturating_mul(step)), steps)
        };
        Plan {
            present_at_ns: present,
            render_start_ns: present.saturating_sub(need).max(now_ns),
            skipped_vblanks: skipped,
            late: skipped > 0,
        }
    }

    fn plan_vrr(&self, now_ns: u64, need: u64, max_gap_ns: u64) -> Plan {
        let ideal = now_ns.saturating_add(need);
        let Some(anchor) = self.anchor else {
            return Plan {
                present_at_ns: ideal,
                render_start_ns: now_ns,
                skipped_vblanks: 0,
                late: false,
            };
        };
        let min_gap = self.interval_ns();
        let earliest = anchor.ts_ns.saturating_add(min_gap);
        let latest = anchor.ts_ns.saturating_add(max_gap_ns);
        let mut present = ideal.max(earliest);
        if present > latest {
            // The panel would time out. Refresh at the forced deadline even if the render overruns.
            present = latest.max(now_ns);
        }
        Plan {
            present_at_ns: present,
            render_start_ns: present.saturating_sub(need).max(now_ns),
            skipped_vblanks: 0,
            late: present.saturating_sub(need) < now_ns,
        }
    }
}

fn period_ns(mhz: u32) -> u64 {
    NS_TIMES_MHZ / u64::from(mhz.max(MIN_REFRESH_MHZ))
}

/// Smallest `origin + k * step` (k >= 0) that is strictly after `now`, or `origin` if it is ahead.
fn grid_after(origin: u64, step: u64, now: u64) -> u64 {
    if origin > now {
        return origin;
    }
    // `step` is a period (>= 1 ns by `period_ns`); the guard keeps the divide total on any input.
    let k = ((now - origin) / step.max(1)).saturating_add(1);
    origin.saturating_add(k.saturating_mul(step))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn fixed(mhz: u32) -> FrameClock {
        FrameClock::new(Mode::Fixed { refresh_mhz: mhz })
    }

    fn vrr(min_mhz: u32, max_mhz: u32) -> FrameClock {
        FrameClock::new(Mode::Vrr { min_mhz, max_mhz })
    }

    const RATES: [u32; 5] = [60_000, 75_000, 90_000, 144_000, 59_940];

    #[test]
    fn periods_match_refresh_rates() {
        assert_eq!(fixed(60_000).interval_ns(), 16_666_666);
        assert_eq!(fixed(75_000).interval_ns(), 13_333_333);
        assert_eq!(fixed(90_000).interval_ns(), 11_111_111);
        assert_eq!(fixed(144_000).interval_ns(), 6_944_444);
        assert_eq!(fixed(59_940).interval_ns(), 16_683_350);
    }

    #[test]
    fn zero_refresh_is_clamped_to_one_hz() {
        assert_eq!(fixed(0).interval_ns(), 1_000_000_000);
    }

    #[test]
    fn no_prediction_before_first_flip() {
        let c = fixed(60_000);
        assert_eq!(c.next_vblank(5 * MS), None);
        let p = c.plan(5 * MS, 2 * MS, MS);
        assert_eq!(p.present_at_ns, 8 * MS);
        assert_eq!(p.render_start_ns, 5 * MS);
        assert!(!p.late);
    }

    #[test]
    fn next_vblank_is_strictly_after_now_at_every_rate() {
        for mhz in RATES {
            let mut c = fixed(mhz);
            c.on_flip(1, 1_000);
            let v = c.interval_ns();
            assert_eq!(c.next_vblank(1_000), Some(1_000 + v), "{mhz}");
            assert_eq!(c.next_vblank(1_000 + v - 1), Some(1_000 + v), "{mhz}");
            assert_eq!(c.next_vblank(1_000 + v), Some(1_000 + 2 * v), "{mhz}");
            for i in 0..300u64 {
                let now = 1_000 + i * v / 7 + i;
                let n = c.next_vblank(now).unwrap();
                assert!(n > now && n <= now + v, "{mhz} now={now} n={n}");
                assert_eq!((n - 1_000) % v, 0, "{mhz} off grid");
            }
        }
    }

    #[test]
    fn drift_error_stays_one_flip_wide_because_grid_reanchors() {
        // Panel runs 50 us slower than the mode says, so every interval is 50 us long.
        for sign in [1i64, -1i64] {
            let mut c = fixed(60_000);
            let v = c.interval_ns();
            let period = (v as i64 + sign * 50_000) as u64;
            for seq in 1..=1000u64 {
                let t = seq * period;
                let expect = if seq == 1 {
                    FlipOutcome::Anchored
                } else {
                    FlipOutcome::Advanced { missed: 0 }
                };
                assert_eq!(c.on_flip(seq, t), expect);
                let predicted = c.next_vblank(t).unwrap() as i64;
                let actual_next = (t + period) as i64;
                // Error is the single-period difference, never accumulated over the 1000 flips.
                assert_eq!(predicted - actual_next, -sign * 50_000, "seq={seq}");
            }
            assert_eq!(c.missed_flips(), 0);
        }
    }

    #[test]
    fn sequence_gap_counts_missed_vblanks() {
        let mut c = fixed(144_000);
        let v = c.interval_ns();
        assert_eq!(c.on_flip(10, 0), FlipOutcome::Anchored);
        assert_eq!(c.on_flip(11, v), FlipOutcome::Advanced { missed: 0 });
        assert_eq!(c.on_flip(14, 4 * v), FlipOutcome::Advanced { missed: 2 });
        assert_eq!(c.missed_flips(), 2);
        assert_eq!(c.next_vblank(4 * v), Some(5 * v));
    }

    #[test]
    fn half_rate_flips_do_not_halve_the_grid() {
        // Flips arrive every second vblank. The interval still comes from the mode.
        let mut c = fixed(60_000);
        let v = c.interval_ns();
        c.on_flip(1, 0);
        for k in 1..=20u64 {
            assert_eq!(
                c.on_flip(1 + 2 * k, 2 * k * v),
                FlipOutcome::Advanced { missed: 1 }
            );
        }
        assert_eq!(c.interval_ns(), v);
        assert_eq!(c.missed_flips(), 20);
        assert_eq!(c.next_vblank(40 * v), Some(41 * v));
    }

    #[test]
    fn repeated_or_reversed_flips_are_ignored() {
        let mut c = fixed(60_000);
        c.on_flip(5, 1_000);
        assert_eq!(c.on_flip(5, 2_000), FlipOutcome::Stale);
        assert_eq!(c.on_flip(4, 3_000), FlipOutcome::Stale);
        assert_eq!(c.on_flip(6, 999), FlipOutcome::Stale);
        assert_eq!(
            c.last_flip(),
            Some(Flip {
                seq: 5,
                ts_ns: 1_000
            })
        );
        assert_eq!(c.missed_flips(), 0);
    }

    #[test]
    fn mode_change_drops_phase_until_next_flip() {
        let mut c = fixed(60_000);
        c.on_flip(1, 0);
        c.on_flip(2, 16_666_666);
        c.set_mode(Mode::Fixed {
            refresh_mhz: 144_000,
        });
        assert_eq!(c.last_flip(), None);
        assert_eq!(c.next_vblank(20 * MS), None);
        assert_eq!(c.plan(20 * MS, 0, 0).present_at_ns, 20 * MS);
        // A modeset restarts the CRTC sequence, so seq 1 is accepted again.
        assert_eq!(c.on_flip(1, 100 * MS), FlipOutcome::Anchored);
        assert_eq!(c.interval_ns(), 6_944_444);
        assert_eq!(c.next_vblank(100 * MS), Some(100 * MS + 6_944_444));
    }

    #[test]
    fn same_mode_is_a_no_op() {
        let mut c = fixed(60_000);
        c.on_flip(1, 0);
        c.set_mode(Mode::Fixed {
            refresh_mhz: 60_000,
        });
        assert_eq!(c.last_flip(), Some(Flip { seq: 1, ts_ns: 0 }));
    }

    #[test]
    fn plan_targets_nearest_vblank_when_render_fits() {
        let mut c = fixed(60_000);
        let v = c.interval_ns();
        c.on_flip(1, 0);
        let now = v + MS; // 1 ms after the first vblank
        let (render, safety) = (4 * MS, v / 4);
        let p = c.plan(now, render, safety);
        assert_eq!(p.present_at_ns, 2 * v);
        assert_eq!(p.render_start_ns, 2 * v - render - safety);
        assert_eq!(p.skipped_vblanks, 0);
        assert!(!p.late);
    }

    #[test]
    fn retry_requested_one_ms_before_vblank_lands_on_next_grid_vblank() {
        let mut c = fixed(60_000);
        let v = c.interval_ns();
        c.on_flip(1, 0);
        let now = 2 * v - MS;
        let p = c.plan(now, 2 * MS, 0);
        assert_eq!(p.present_at_ns, 3 * v);
        assert_eq!(p.skipped_vblanks, 1);
        assert!(p.late);
        assert_eq!(p.render_start_ns, 3 * v - 2 * MS);
        assert!(p.render_start_ns >= now);
    }

    #[test]
    fn render_start_never_precedes_now_and_precedes_its_vblank() {
        for mhz in RATES {
            let mut c = fixed(mhz);
            c.on_flip(1, 500);
            let v = c.interval_ns();
            for i in 0..400u64 {
                let now = 500 + i * v / 13;
                for render in [0, v / 5, v / 2, v, 3 * v] {
                    let p = c.plan(now, render, v / 4);
                    assert!(p.render_start_ns >= now, "{mhz} now={now}");
                    assert!(p.present_at_ns > now, "{mhz} now={now}");
                    assert_eq!((p.present_at_ns - 500) % v, 0, "{mhz} off grid");
                    // The timer fires before its target vblank whenever a margin exists.
                    assert!(p.render_start_ns < p.present_at_ns, "{mhz} now={now}");
                }
            }
        }
    }

    #[test]
    fn render_estimate_is_clamped_to_two_vblanks() {
        let mut c = fixed(60_000);
        let v = c.interval_ns();
        c.on_flip(1, 0);
        // A 10 vblank estimate clamps to 2 vblanks, so the grid steps over two vblanks.
        let p = c.plan(v + MS, 10 * v, 0);
        assert_eq!(p.present_at_ns, 4 * v);
        assert_eq!(p.skipped_vblanks, 2);
        assert!(p.late);
    }

    #[test]
    fn vrr_waits_for_min_gap_when_render_is_quick() {
        let mut c = vrr(48_000, 144_000);
        assert_eq!(c.interval_ns(), 6_944_444);
        c.on_flip(1, 0);
        assert_eq!(c.next_vblank(MS), Some(6_944_444));
        let p = c.plan(MS, 2 * MS, MS / 2);
        assert_eq!(p.present_at_ns, 6_944_444);
        assert_eq!(p.render_start_ns, 6_944_444 - 2 * MS - MS / 2);
        assert_eq!(p.skipped_vblanks, 0);
        assert!(!p.late);
    }

    #[test]
    fn vrr_presents_right_after_render_once_gap_has_passed() {
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 0);
        let now = 12 * MS;
        let p = c.plan(now, 2 * MS, 500_000);
        assert_eq!(p.present_at_ns, now + 2 * MS + 500_000);
        assert_eq!(p.render_start_ns, now);
        assert!(!p.late);
    }

    #[test]
    fn vrr_forced_refresh_at_max_gap_clamps_and_marks_late() {
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 0);
        let max_gap = 20_833_333; // 1e12 / 48000
        let now = 19_900_000;
        let p = c.plan(now, 2 * MS, MS / 2);
        assert_eq!(p.present_at_ns, max_gap);
        assert_eq!(p.render_start_ns, now);
        assert!(p.late);
    }

    #[test]
    fn vrr_overdue_presents_now_and_is_late() {
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 0);
        let now = 25 * MS;
        let p = c.plan(now, 2 * MS, MS / 2);
        assert_eq!(p.present_at_ns, now);
        assert_eq!(p.render_start_ns, now);
        assert!(p.late);
    }

    #[test]
    fn vrr_without_phase_presents_after_render() {
        let c = vrr(48_000, 144_000);
        let p = c.plan(3 * MS, 2 * MS, MS / 2);
        assert_eq!(p.present_at_ns, 5_500_000);
        assert_eq!(p.render_start_ns, 3 * MS);
        assert!(!p.late);
    }

    #[test]
    fn vrr_mode_change_to_fixed_uses_grid_again() {
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 0);
        c.set_mode(Mode::Fixed {
            refresh_mhz: 60_000,
        });
        assert_eq!(c.last_flip(), None);
        c.on_flip(1, 0);
        assert_eq!(c.next_vblank(MS), Some(16_666_666));
    }

    #[test]
    fn vrr_deadline_is_last_flip_plus_min_interval_not_a_grid() {
        // 144 Hz max: min interval 6_944_444. Any `now` yields the same pattern, never a grid point.
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 1_000_003);
        let min_gap = 6_944_444u64;
        for now in [
            1_000_003u64,
            2_000_000,
            1_000_003 + 3 * MS,
            1_000_003 + min_gap + 7,
        ] {
            let n = c.next_vblank(now).unwrap();
            assert_eq!(n, (1_000_003 + min_gap).max(now), "now={now}");
        }
        // Not projected on a fixed grid from the anchor: a late `now` is returned as is.
        let late = 1_000_003 + 2 * min_gap + 5;
        assert_eq!(c.next_vblank(late), Some(late));
    }

    #[test]
    fn same_interval_mode_toggle_drops_the_anchor() {
        // Fixed 60 Hz and VRR with a 60 Hz ceiling share one interval; toggling VRR must still
        // invalidate the phase, so the planner restarts its origin (see sync_frame_clock).
        let mut c = fixed(60_000);
        c.on_flip(1, 0);
        assert!(c.last_flip().is_some());
        let before = c.mode();
        c.set_mode(Mode::Vrr {
            min_mhz: 40_000,
            max_mhz: 60_000,
        });
        assert_ne!(c.mode(), before);
        assert_eq!(c.interval_ns(), 16_666_666);
        assert!(c.last_flip().is_none());
    }

    #[test]
    fn vrr_rate_ranges_for_59_94_60_75_144() {
        // A 59.94..144 range: the shortest gap follows 144, the forced refresh follows 59.94.
        let c = vrr(59_940, 144_000);
        assert_eq!(c.interval_ns(), 6_944_444);
        let mut d = vrr(59_940, 60_000);
        d.on_flip(1, 0);
        // The forced refresh is 1e12/59940 = 16_683_350; a 60 Hz-ceiling render cannot pass it.
        let p = d.plan(MS, 2 * MS, 0);
        assert_eq!(p.present_at_ns, 16_666_666);
        let q = d.plan(16_000_000, 2 * MS, 0);
        assert_eq!(q.present_at_ns, 16_683_350);
    }

    #[test]
    fn vrr_render_fits_inside_range_is_not_late() {
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 0);
        let p = c.plan(7 * MS, 3 * MS, MS);
        assert!(!p.late);
        assert!(p.present_at_ns <= 20_833_333);
        assert!(p.render_start_ns >= 7 * MS);
    }

    #[test]
    fn u32_sequence_wrap_is_an_advance_not_stale() {
        let mut c = fixed(60_000);
        let v = c.interval_ns();
        assert_eq!(c.on_flip_u32(u32::MAX - 1, 0), FlipOutcome::Anchored);
        assert_eq!(
            c.on_flip_u32(u32::MAX, v),
            FlipOutcome::Advanced { missed: 0 }
        );
        assert_eq!(c.on_flip_u32(0, 2 * v), FlipOutcome::Advanced { missed: 0 });
        assert_eq!(c.on_flip_u32(2, 4 * v), FlipOutcome::Advanced { missed: 1 });
        assert_eq!(c.missed_flips(), 1);
        assert_eq!(c.last_flip().unwrap().seq, (u64::from(u32::MAX)) + 3);
    }

    #[test]
    fn u32_stale_and_reversed_flips_across_wrap_are_ignored() {
        let mut c = fixed(60_000);
        c.on_flip_u32(u32::MAX - 1, 0);
        c.on_flip_u32(1, MS);
        let before = c.last_flip();
        // Older than the anchor (wrapped backwards by more than half the range): stale.
        assert_eq!(c.on_flip_u32(u32::MAX - 5, 2 * MS), FlipOutcome::Stale);
        // Same sequence again: stale.
        assert_eq!(c.on_flip_u32(1, 3 * MS), FlipOutcome::Stale);
        // Timestamp reversed: stale.
        assert_eq!(c.on_flip_u32(2, MS / 2), FlipOutcome::Stale);
        assert_eq!(c.last_flip(), before);
    }

    #[test]
    fn half_range_delta_is_treated_as_stale_not_a_huge_skip() {
        let mut c = fixed(60_000);
        c.on_flip_u32(10, 0);
        assert_eq!(
            c.on_flip_u32(10u32.wrapping_add(1 << 31), MS),
            FlipOutcome::Stale
        );
        assert_eq!(c.missed_flips(), 0);
    }

    #[test]
    fn drift_beyond_quarter_vblank_counts_as_resync() {
        let mut c = fixed(60_000);
        let v = c.interval_ns();
        c.on_flip(1, 0);
        c.on_flip(2, v); // on grid
        assert_eq!(c.drift_resyncs(), 0);
        c.on_flip(3, 2 * v + v / 2); // half a vblank late: resync, re-anchored
        assert_eq!(c.drift_resyncs(), 1);
        assert_eq!(c.next_vblank(2 * v + v / 2), Some(3 * v + v / 2));
    }

    #[test]
    fn small_jitter_is_not_counted_as_resync() {
        let mut c = fixed(144_000);
        let v = c.interval_ns();
        c.on_flip(1, 0);
        for seq in 2..=500u64 {
            c.on_flip(seq, (seq - 1) * v + (seq % 3) * 20_000);
        }
        assert_eq!(c.drift_resyncs(), 0);
    }

    #[test]
    fn vrr_flips_never_count_as_resync() {
        let mut c = vrr(48_000, 144_000);
        c.on_flip(1, 0);
        c.on_flip(2, 3 * MS);
        c.on_flip(3, 40 * MS);
        assert_eq!(c.drift_resyncs(), 0);
    }
}
