//! Pure per-second repaint cap for pointer-driven resize, with a trailing edge.
//!
//! Ported from `crates/flamewm-wm-x11/src/wm/resize_raster.rs`: the same "queue latest, paint once
//! per cadence, always paint the last" rule, as a typed gate with an injected clock and no timer of
//! its own. Reference precedent: `.vendor/smithay-master/smallvil/src/grabs/resize_grab.rs:135`
//! sends a configure on every motion; `.vendor/cosmic-epoch/cosmic-comp/src/shell/layout/floating/
//! grabs/resize.rs:177` gates a configure on `latest_size_committed()`. `FlameWM` already coalesces
//! configures once per paint, so the gate belongs on the repaint that drives that paint.

use std::time::{Duration, Instant};

/// Maximum repaints admitted in any one-second window during a resize drag.
pub(super) const RESIZE_PAINT_CAP_PER_SEC: u32 = 60;

/// Minimum spacing, rounded *up* to whole milliseconds so a 1 kHz motion stream cannot exceed the
/// cap in one second, including the trailing flush.
#[allow(clippy::cast_lossless)]
pub(super) const RESIZE_PAINT_INTERVAL: Duration =
    Duration::from_millis(1_000_u64.div_ceil(RESIZE_PAINT_CAP_PER_SEC as u64));

/// Full-scene rebuild ceiling, in mHz. A scene rebuild follows the output refresh up to this cap; the
/// cap is a CPU budget guard, not a refresh assumption (240 Hz covers every panel `FlameWM` targets).
pub(super) const SCENE_PAINT_MAX_MHZ: i32 = 240_000;

/// Pixel-only game fast path ceiling, in mHz. It rebuilds one window's run, so it may follow faster
/// panels than a full scene rebuild.
pub(super) const PIXEL_PAINT_MAX_MHZ: i32 = 360_000;

/// Lowest refresh the pacing will trust, in mHz. Anything below falls back to 60 Hz.
const MIN_PAINT_MHZ: i32 = 30_000;

/// Outputs whose flip grid is kept. A session has a handful of panels; the cap only bounds the
/// handles kept alive by unplugged outputs.
const MAX_TRACKED_OUTPUTS: usize = 8;

/// Scene repaint ceiling derived from the output refresh, in mHz.
///
/// `None` (no mode known yet) and out-of-range values fall back to 60 Hz. A 60 Hz output gets 60,
/// a 75 Hz output gets 75 and a 144 Hz output gets 144: the ceiling follows the panel instead of
/// capping it. The result is clamped to the full-scene or pixel-path maximum.
pub(super) fn scene_paint_ceiling_mhz(refresh_mhz: Option<i32>, pixel_fast: bool) -> i32 {
    let max = if pixel_fast {
        PIXEL_PAINT_MAX_MHZ
    } else {
        SCENE_PAINT_MAX_MHZ
    };
    let refresh = match refresh_mhz {
        Some(mhz) if mhz > 0 => mhz,
        _ => 60_000,
    };
    refresh.clamp(MIN_PAINT_MHZ, max)
}

/// Exact frame period for a refresh in mHz (`1e12 / mHz` nanoseconds). A zero or negative refresh
/// returns the 60 Hz period.
pub(super) fn frame_period(refresh_mhz: i32) -> Duration {
    let mhz = if refresh_mhz > 0 { refresh_mhz } else { 60_000 };
    Duration::from_nanos(1_000_000_000_000 / u64::try_from(mhz).unwrap_or(60_000))
}

/// Spacing of paced repaints on one output: its own refresh, clamped to the scene or pixel ceiling.
/// The refresh is the output the repaint is drawn on, so a second panel keeps its own rate.
pub(super) fn paced_period(refresh_mhz: Option<i32>, pixel_fast: bool) -> Duration {
    frame_period(scene_paint_ceiling_mhz(refresh_mhz, pixel_fast))
}

/// Last completed flip of each output, keyed by output. Every paced repaint is anchored on the grid
/// of the output it lands on, so a flip on one panel never moves another panel's grid. Lookup is a
/// linear scan: a session has a handful of outputs.
#[derive(Debug, Clone)]
pub(super) struct OutputGrids<K> {
    flips: Vec<(K, Instant)>,
}

impl<K> Default for OutputGrids<K> {
    fn default() -> Self {
        Self { flips: Vec::new() }
    }
}

impl<K: PartialEq + Clone> OutputGrids<K> {
    /// Records the latest completed flip of `output`, replacing that output's entry only.
    pub(super) fn note_flip(&mut self, output: &K, at: Instant) {
        if let Some(entry) = self.flips.iter_mut().find(|(key, _)| key == output) {
            entry.1 = at;
            return;
        }
        if self.flips.len() == MAX_TRACKED_OUTPUTS {
            self.flips.remove(0);
        }
        self.flips.push((output.clone(), at));
    }

    /// Last completed flip of `output`, or `None` before its first flip.
    #[must_use]
    pub(super) fn anchor(&self, output: &K) -> Option<Instant> {
        self.flips
            .iter()
            .find(|(key, _)| key == output)
            .map(|(_, at)| *at)
    }
}

/// Moves `due` onto the vblank grid: the first `anchor + k * period` at or after `due`.
///
/// `anchor` is a known vblank instant. When it is `None` the deadline is returned unchanged, so an
/// unknown grid never delays a paint. A `due` at or before the anchor lands on the anchor itself.
pub(super) fn snap_to_vblank_grid(
    due: Instant,
    anchor: Option<Instant>,
    period: Duration,
) -> Instant {
    let Some(anchor) = anchor else {
        return due;
    };
    let period_ns = period.as_nanos();
    if period_ns == 0 {
        return due;
    }
    if due <= anchor {
        return anchor;
    }
    let steps = due.duration_since(anchor).as_nanos().div_ceil(period_ns);
    match u64::try_from(steps * period_ns) {
        Ok(offset_ns) => anchor + Duration::from_nanos(offset_ns),
        Err(_) => due,
    }
}

/// What one resize motion's repaint request does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PaintDecision {
    /// Paint this motion now; one slot was consumed.
    Now,
    /// Hold the newest payload until this instant and paint then.
    Wait(Instant),
}

/// Typed facade over resize repaint timing. `T` is the geometry payload; the gate never inspects it,
/// it only guarantees the newest queued value wins. `Copy` so `State` can keep it in a `Cell`.
#[derive(Debug, Clone, Copy)]
pub(super) struct ResizePaintGate<T: Copy> {
    interval: Duration,
    last_paint: Option<Instant>,
    trailing: Option<(Instant, T)>,
}

impl<T: Copy> Default for ResizePaintGate<T> {
    fn default() -> Self {
        Self {
            interval: RESIZE_PAINT_INTERVAL,
            last_paint: None,
            trailing: None,
        }
    }
}

impl<T: Copy> ResizePaintGate<T> {
    /// Spacing between admitted paints; follows the output refresh rate (never above the cap).
    pub(super) fn set_interval(&mut self, interval: Duration) {
        self.interval = interval.max(Duration::from_millis(1));
    }

    /// Records one resize motion. `Now` means this motion may request a paint; `Wait` means the
    /// payload is retained as the trailing edge until the deadline.
    #[must_use]
    pub(super) fn note(&mut self, now: Instant, geometry: T) -> PaintDecision {
        match self.last_paint {
            Some(last) if now.saturating_duration_since(last) < self.interval => {
                let due = last + self.interval;
                self.trailing = Some((due, geometry)); // newest motion wins
                PaintDecision::Wait(due)
            }
            _ => {
                self.last_paint = Some(now);
                self.trailing = None;
                PaintDecision::Now
            }
        }
    }

    /// Takes the trailing payload once its deadline elapsed. The flush consumes the next slot.
    /// The slot is booked at its scheduled deadline, not at the wake: a late wake must not move the
    /// next deadline, or every late wake would push the whole cadence out by its lateness and paint
    /// a 60 Hz panel slightly slower and, over time, skip a vblank. A stall of a full interval or more
    /// books the slot at `now`, so it cannot be followed by a burst of paints.
    #[must_use]
    pub(super) fn take_due(&mut self, now: Instant) -> Option<T> {
        let due = match self.trailing {
            Some((due, _)) if now >= due => due,
            _ => return None,
        };
        let late = now.saturating_duration_since(due);
        self.last_paint = Some(if late < self.interval { due } else { now });
        self.trailing.take().map(|(_, geometry)| geometry)
    }

    /// Remaining time until a queued trailing paint. `None` while idle, so no timer is armed.
    #[must_use]
    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        self.trailing
            .as_ref()
            .map(|(due, _)| due.saturating_duration_since(now))
    }

    /// Drops pending state when the drag ends or is aborted.
    pub(super) fn clear(&mut self) {
        self.trailing = None;
        self.last_paint = None;
    }

    /// Timer deadline for a queued trailing paint. `snap` asks for vblank alignment; the caller sets
    /// it only for a scene rebuild during a pointer resize (`redraw.rs`), which keeps its grid.
    /// `flip` is the drawn output's last completed flip (see [`OutputGrids`]). Before that output's
    /// first flip the last admitted paint is the only phase known.
    /// Every other deadline stays exact: a timer wake is always a few microseconds late, and
    /// snapping that late deadline (`due = last_paint + interval`) to the grid pushes it a whole
    /// vblank out, so a 60 Hz client committing every frame is painted every other vblank.
    #[must_use]
    pub(super) fn wait_target(&self, due: Instant, snap: bool, flip: Option<Instant>) -> Instant {
        if snap {
            snap_to_vblank_grid(due, flip.or(self.last_paint), self.interval)
        } else {
            due
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_motion_paints_now_and_a_burst_waits_until_the_deadline() {
        let start = Instant::now();
        let mut gate = ResizePaintGate::default();
        assert_eq!(gate.note(start, 1), PaintDecision::Now);
        assert_eq!(
            gate.note(start + Duration::from_millis(5), 2),
            PaintDecision::Wait(start + RESIZE_PAINT_INTERVAL)
        );
        assert_eq!(
            gate.note(start + RESIZE_PAINT_INTERVAL, 3),
            PaintDecision::Now
        );
    }

    #[test]
    fn one_second_of_1khz_motions_never_exceeds_the_cap_and_ends_on_final_geometry() {
        let start = Instant::now();
        let mut gate = ResizePaintGate::<u32>::default();
        let mut paints = 0u32;
        let mut pending = None;
        for ms in 0..1_000u64 {
            let now = start + Duration::from_millis(ms);
            let geometry = ms as u32;
            // The real caller drains a due trailing paint before it records the next motion.
            if let Some((due, _)) = pending
                && now >= due
            {
                assert!(gate.take_due(now).is_some());
                paints += 1;
            }
            match gate.note(now, geometry) {
                PaintDecision::Now => {
                    paints += 1;
                    pending = None;
                }
                PaintDecision::Wait(due) => pending = Some((due, geometry)),
            }
        }
        assert!(
            paints <= RESIZE_PAINT_CAP_PER_SEC,
            "1 kHz resize emitted {paints} paints, cap is {RESIZE_PAINT_CAP_PER_SEC}"
        );
        assert!(paints > 0, "the first motion must paint immediately");
        let (due, geometry) = pending.expect("the last motion stays queued");
        assert_eq!(geometry, 999, "the newest geometry wins");
        paints += 1;
        assert!(
            paints <= RESIZE_PAINT_CAP_PER_SEC,
            "trailing flush pushed paints to {paints}"
        );
        assert_eq!(
            gate.take_due(due),
            Some(geometry),
            "final geometry is painted once"
        );
    }

    #[test]
    fn trailing_edge_carries_the_latest_geometry_and_lands_on_its_deadline() {
        let start = Instant::now();
        let mut gate = ResizePaintGate::default();
        assert_eq!(gate.note(start, 10), PaintDecision::Now);
        let deadline = start + RESIZE_PAINT_INTERVAL;
        assert_eq!(
            gate.note(start + Duration::from_millis(5), 11),
            PaintDecision::Wait(deadline)
        );
        assert_eq!(
            gate.note(start + Duration::from_millis(10), 12),
            PaintDecision::Wait(deadline)
        );
        assert_eq!(
            gate.remaining(start + Duration::from_millis(10)),
            Some(deadline.saturating_duration_since(start + Duration::from_millis(10)))
        );
        assert_eq!(gate.take_due(start + Duration::from_millis(10)), None);
        assert_eq!(gate.take_due(deadline), Some(12), "latest geometry wins");
        assert!(gate.take_due(deadline).is_none(), "a flush is one-shot");
    }

    #[test]
    fn idle_gate_arms_no_timer_and_clear_drops_pending_state() {
        let start = Instant::now();
        let mut gate = ResizePaintGate::default();
        assert_eq!(gate.remaining(start), None);
        assert_eq!(gate.note(start, 1), PaintDecision::Now);
        assert_eq!(
            gate.note(start + Duration::from_millis(1), 2),
            PaintDecision::Wait(start + RESIZE_PAINT_INTERVAL)
        );
        gate.clear();
        assert_eq!(gate.remaining(start), None);
        assert_eq!(gate.take_due(start + Duration::from_secs(1)), None);
        assert_eq!(
            gate.note(start + Duration::from_secs(1), 3),
            PaintDecision::Now
        );
    }

    #[test]
    fn scene_ceiling_follows_the_output_refresh_at_60_75_and_144_hz() {
        assert_eq!(scene_paint_ceiling_mhz(Some(60_000), false), 60_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(75_000), false), 75_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(144_000), false), 144_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(144_000), true), 144_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(360_000), true), 360_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(360_000), false), 240_000);
    }

    #[test]
    fn unknown_or_implausible_refresh_falls_back_to_60_hz() {
        assert_eq!(scene_paint_ceiling_mhz(None, false), 60_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(0), false), 60_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(-5), true), 60_000);
        assert_eq!(scene_paint_ceiling_mhz(Some(10_000), false), 30_000);
    }

    #[test]
    fn frame_period_is_exact_at_60_75_and_144_hz() {
        assert_eq!(frame_period(60_000), Duration::from_nanos(16_666_666));
        assert_eq!(frame_period(75_000), Duration::from_nanos(13_333_333));
        assert_eq!(frame_period(144_000), Duration::from_nanos(6_944_444));
        assert_eq!(frame_period(0), frame_period(60_000));
    }

    #[test]
    fn vblank_snap_rounds_up_to_the_next_grid_point() {
        let anchor = Instant::now();
        let period = Duration::from_nanos(6_944_444); // 144 Hz
        // No known vblank: the deadline is untouched.
        let due = anchor + Duration::from_millis(3);
        assert_eq!(snap_to_vblank_grid(due, None, period), due);
        // Mid-period deadline moves up to the next vblank.
        let snapped = snap_to_vblank_grid(due, Some(anchor), period);
        assert_eq!(snapped, anchor + period);
        // A deadline already on the grid stays put.
        let on_grid = anchor + period * 3;
        assert_eq!(snap_to_vblank_grid(on_grid, Some(anchor), period), on_grid);
        // A deadline before the anchor lands on the anchor.
        assert_eq!(
            snap_to_vblank_grid(
                anchor.checked_sub(Duration::from_millis(1)).unwrap(),
                Some(anchor),
                period
            ),
            anchor
        );
    }

    #[test]
    fn snapped_deadline_is_never_earlier_than_the_gate_deadline_and_within_one_period() {
        let anchor = Instant::now();
        for hz in [60_000, 75_000, 144_000] {
            let period = frame_period(hz);
            for step in 1..200u64 {
                let due = anchor + Duration::from_micros(step * 137);
                let snapped = snap_to_vblank_grid(due, Some(anchor), period);
                assert!(snapped >= due, "{hz} mHz snapped before the deadline");
                assert!(
                    snapped.duration_since(due) < period,
                    "{hz} mHz snap moved more than one period"
                );
            }
        }
    }

    #[test]
    fn cursor_and_drag_repaints_keep_their_exact_deadline() {
        let start = Instant::now();
        let mut gate = ResizePaintGate::<u32>::default();
        gate.set_interval(frame_period(144_000));
        assert_eq!(gate.note(start, 1), PaintDecision::Now);
        let due = start + Duration::from_millis(2);
        let PaintDecision::Wait(gate_due) = gate.note(due, 2) else {
            panic!("a second motion inside the interval must wait");
        };
        assert_eq!(gate.wait_target(gate_due, false, None), gate_due);
        assert!(gate.wait_target(gate_due, true, None) >= gate_due);
    }

    #[test]
    fn a_late_timer_deadline_is_not_pushed_a_vblank_out_without_resize() {
        let start = Instant::now();
        let period = frame_period(60_000);
        let mut gate = ResizePaintGate::<()>::default();
        let mut grids = OutputGrids::<u32>::default();
        gate.set_interval(period);
        grids.note_flip(&1, start);
        assert_eq!(gate.note(start, ()), PaintDecision::Now);
        // First commit inside the interval waits for the first grid slot; the timer wakes 50 us late.
        let PaintDecision::Wait(first_due) = gate.note(start + Duration::from_millis(8), ()) else {
            panic!("a commit inside the interval must wait");
        };
        assert_eq!(first_due, start + period);
        let fired = first_due + Duration::from_micros(50);
        grids.note_flip(&1, start + period);
        assert!(gate.take_due(fired).is_some());
        // The next commit inside the interval: the slot stays on the scheduled grid, one period after
        // the previous deadline. The 50 us late wake must not push it out.
        let PaintDecision::Wait(due) = gate.note(fired + Duration::from_millis(8), ()) else {
            panic!("a commit inside the interval must wait");
        };
        assert_eq!(due, first_due + period);
        // The exact deadline is `due`. The resize grid snap is a no-op here: the flip anchor sits on
        // the same grid, so snapping does not add a vblank.
        assert_eq!(gate.wait_target(due, false, grids.anchor(&1)), due);
        assert_eq!(gate.wait_target(due, true, grids.anchor(&1)), due);
    }

    #[test]
    fn scene_repaints_at_144_hz_are_paced_by_the_panel_not_60() {
        let start = Instant::now();
        let mut gate = ResizePaintGate::<u32>::default();
        gate.set_interval(frame_period(144_000));
        let mut paints = 0u32;
        let mut pending = None;
        for us in (0..1_000_000u64).step_by(1_000) {
            let now = start + Duration::from_micros(us);
            if let Some((due, _)) = pending
                && now >= due
            {
                assert!(gate.take_due(now).is_some());
                paints += 1;
                pending = None;
            }
            match gate.note(now, us as u32) {
                PaintDecision::Now => paints += 1,
                PaintDecision::Wait(due) => pending = Some((due, us as u32)),
            }
        }
        assert!(
            paints > 60,
            "144 Hz must exceed the old 60/s ceiling, got {paints}"
        );
        assert!(paints <= 144, "144 Hz ceiling exceeded: {paints}");
    }

    #[test]
    fn output_flip_becomes_the_vblank_grid_anchor() {
        let start = Instant::now();
        let period = frame_period(60_000);
        let period_ns = period.as_nanos();
        let mut gate = ResizePaintGate::<()>::default();
        let mut grids = OutputGrids::<u32>::default();
        gate.set_interval(period);
        let flip = start + Duration::from_millis(3);
        grids.note_flip(&1, flip);
        assert_eq!(grids.anchor(&1), Some(flip));
        assert!(matches!(gate.note(start, ()), PaintDecision::Now));
        let PaintDecision::Wait(due) = gate.note(start + Duration::from_millis(1), ()) else {
            panic!("a motion inside the interval must wait");
        };
        let target = gate.wait_target(due, true, grids.anchor(&1));
        assert!(target >= due && target < due + period);
        // The scene paint lands on the panel phase of the flip, not on the last paint's phase.
        assert_eq!(target.duration_since(flip).as_nanos() % period_ns, 0);
    }

    #[test]
    fn a_flip_on_one_output_does_not_move_another_outputs_grid() {
        let start = Instant::now();
        let mut grids = OutputGrids::<u32>::default();
        assert_eq!(grids.anchor(&2), None, "no flip reported yet");
        grids.note_flip(&1, start);
        let other = start + Duration::from_millis(5);
        grids.note_flip(&2, other);
        grids.note_flip(&1, start + Duration::from_millis(9));
        assert_eq!(grids.anchor(&2), Some(other));
        assert_eq!(grids.anchor(&1), Some(start + Duration::from_millis(9)));
    }

    #[test]
    fn primary_60_and_secondary_144_pace_each_ring_on_its_own_refresh() {
        assert_eq!(paced_period(Some(144_000), false), frame_period(144_000));
        assert_eq!(
            paced_period(Some(144_000), false),
            Duration::from_nanos(6_944_444)
        );
        assert_eq!(
            paced_period(Some(60_000), false),
            Duration::from_nanos(16_666_666)
        );
        assert_eq!(paced_period(None, false), frame_period(60_000));
    }

    #[test]
    fn snap_lands_on_the_drawn_outputs_own_grid() {
        let start = Instant::now();
        let period = paced_period(Some(144_000), false);
        let mut gate = ResizePaintGate::<()>::default();
        gate.set_interval(period);
        let mut grids = OutputGrids::<u32>::default();
        // Primary flips at `start`; the 144 Hz secondary flips 3 ms later, off the primary's phase.
        grids.note_flip(&1, start);
        grids.note_flip(&2, start + Duration::from_millis(3));
        assert!(matches!(gate.note(start, ()), PaintDecision::Now));
        let PaintDecision::Wait(due) = gate.note(start + Duration::from_millis(1), ()) else {
            panic!("a motion inside the interval must wait");
        };
        let secondary = grids.anchor(&2).expect("secondary flipped");
        let target = gate.wait_target(due, true, Some(secondary));
        assert!(target >= due && target < due + period);
        assert_eq!(
            target.duration_since(secondary).as_nanos() % period.as_nanos(),
            0,
            "the snapped deadline sits on the secondary's grid"
        );
    }

    #[test]
    fn flip_serves_a_passed_trailing_paint_exactly_once_and_idle_flips_cost_nothing() {
        let start = Instant::now();
        let period = frame_period(60_000);
        let mut gate = ResizePaintGate::<u32>::default();
        gate.set_interval(period);
        // Idle flip: no trailing payload, so no slot is consumed and nothing is due.
        assert_eq!(gate.take_due(start), None);
        assert!(matches!(gate.note(start, 1), PaintDecision::Now));
        let PaintDecision::Wait(due) = gate.note(start + Duration::from_millis(1), 2) else {
            panic!("a motion inside the interval must wait");
        };
        // A flip before the deadline does not serve it; the flip at or after it does, once.
        assert_eq!(gate.take_due(start + Duration::from_millis(2)), None);
        assert_eq!(gate.take_due(due + Duration::from_micros(10)), Some(2));
        assert_eq!(gate.take_due(due + Duration::from_micros(10)), None);
    }
}
