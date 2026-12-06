//! Pure per-second repaint cap for pointer-driven resize, with a trailing edge.
//!
//! Ported from `crates/flamewm-wm-x11/src/wm/resize_raster.rs`: the same "queue latest, paint once
//! per cadence, always paint the last" rule, as a typed gate with an injected clock and no timer of
//! its own. Reference precedent: `.vendor/smithay-master/smallvil/src/grabs/resize_grab.rs:135`
//! sends a configure on every motion; `.vendor/cosmic-epoch/cosmic-comp/src/shell/layout/floating/
//! grabs/resize.rs:177` gates a configure on `latest_size_committed()`. FlameWM already coalesces
//! configures once per paint, so the gate belongs on the repaint that drives that paint.

use std::time::{Duration, Instant};

/// Maximum repaints admitted in any one-second window during a resize drag.
pub(super) const RESIZE_PAINT_CAP_PER_SEC: u32 = 60;

/// Minimum spacing, rounded *up* to whole milliseconds so a 1 kHz motion stream cannot exceed the
/// cap in one second, including the trailing flush.
#[allow(clippy::cast_lossless)]
pub(super) const RESIZE_PAINT_INTERVAL: Duration =
    Duration::from_millis(1_000_u64.div_ceil(RESIZE_PAINT_CAP_PER_SEC as u64));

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
    #[must_use]
    pub(super) fn take_due(&mut self, now: Instant) -> Option<T> {
        if self.trailing.as_ref().is_some_and(|(due, _)| now >= *due) {
            self.last_paint = Some(now);
            self.trailing.take().map(|(_, geometry)| geometry)
        } else {
            None
        }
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
}
