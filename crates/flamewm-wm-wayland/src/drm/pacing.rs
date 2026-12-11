//! Frame pacing policy ported from KWin's `RenderLoopPrivate::scheduleRepaint`
//! (`.vendor/kwin-master/src/core/renderloop.cpp`, lines 37-151).
//!
//! Pure arithmetic: no DRM, no timers, no clocks. The caller supplies `now_ns`
//! and keeps the returned `FrameTiming` / `PacingState` between frames.
//! Times are monotonic nanoseconds. KWin keeps refresh in millihertz and its
//! vblank divisor is `1e12 / mHz`; here refresh is whole Hz, so the divisor is
//! `1e9 / Hz`.
//!
//! Wired into the DRM paint loop through `plan_frame_if_wanted` and `wait_for_render_start`;
//! `PacingState::record_presentation` runs on each accepted flip.

// Some variants and fields (`Async`, `AdaptiveSync`, `AdaptiveAsync`, `ScheduledFrame`) have no
// constructor yet: the VRR path renders on dirty and never plans. The pending-frame tracker is wired
// into the paint loop default-inert (`FLAMEWM_PENDING_FRAMES=1` turns its consult on).
#![allow(dead_code)]

/// Mirrors KWin's `PresentationMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentationMode {
    /// Pageflips happen only on vblank boundaries.
    VSync,
    /// Tearing: pageflips happen as soon as a frame is ready.
    Async,
    /// VRR: a pageflip is at least one vblank after the previous one.
    AdaptiveSync,
    /// VRR with tearing allowed.
    AdaptiveAsync,
}

/// Frame already scheduled and not yet presented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScheduledFrame {
    pub next_present_ns: u64,
    pub present_not_before_ns: u64,
}

/// Default cap on frames in flight: one, which preserves today's single-frame behavior.
pub(crate) const DEFAULT_MAX_PENDING: u64 = 1;

/// `FLAMEWM_PENDING_FRAMES=1` lets the paint loop consult [`PendingFrameTracker::can_start_next`].
/// Read once per process; off by default. With it off the tracker is bookkeeping only.
pub(crate) fn pending_frames_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_PENDING_FRAMES").is_ok_and(|v| v == "1"))
}

/// A frame queued for a target vblank (KWin's `pendingFrameCount` bookkeeping).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PendingFrame {
    /// Monotonic nanoseconds when the frame was queued (flip clock; 0 before its epoch).
    pub queued_at: u64,
    /// DRM vblank sequence this frame presents on. DRM sequences wrap at 2^32, so this is
    /// compared with wrapping arithmetic only.
    pub target_vblank: u32,
}

/// Opt-in pending-frame tracker. The default tracks nothing and allows one frame in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingFrameTracker {
    pub pending: Option<PendingFrame>,
    pub max_pending: u64,
    /// Last vblank sequence seen on this output. A flip queued now presents on the next one.
    pub last_vblank: u32,
}

impl Default for PendingFrameTracker {
    fn default() -> Self {
        Self {
            pending: None,
            max_pending: DEFAULT_MAX_PENDING,
            last_vblank: 0,
        }
    }
}

impl PendingFrameTracker {
    pub(crate) fn with_max_pending(max_pending: u64) -> Self {
        Self {
            max_pending: max_pending.max(1),
            ..Self::default()
        }
    }

    pub(crate) fn pending_count(&self) -> u64 {
        u64::from(self.pending.is_some())
    }

    /// KWin's `pendingFrameCount < effectiveMaxPendingFrameCount` gate.
    pub(crate) fn can_start_next(&self) -> bool {
        can_start_next(self.pending_count(), self.max_pending)
    }

    /// Records an accepted `queue_frame` at `queued_at_ns`. It presents on the next vblank.
    pub(crate) fn note_queued(&mut self, queued_at_ns: u64) {
        self.pending = Some(PendingFrame {
            queued_at: queued_at_ns,
            target_vblank: self.last_vblank.wrapping_add(1),
        });
    }

    /// Every vblank event of this output. `None` (no DRM metadata, or a failed submission) clears
    /// the frame unconditionally, so a missing sequence can never strand the gate.
    pub(crate) fn note_vblank(&mut self, sequence: Option<u32>) {
        match sequence {
            Some(seq) => {
                self.last_vblank = seq;
                self.clear_on_vblank(seq);
            }
            None => self.pending = None,
        }
    }

    /// Drops the queued frame once `vblank` has reached its target (wrap-aware).
    pub(crate) fn clear_on_vblank(&mut self, vblank: u32) {
        if self
            .pending
            .is_some_and(|p| vblank.wrapping_sub(p.target_vblank) < (1 << 31))
        {
            self.pending = None;
        }
    }
}

/// KWin's pending-frame gate. A zero cap still admits one frame so the loop cannot deadlock.
pub(crate) fn can_start_next(pending_count: u64, max_pending: u64) -> bool {
    pending_count < max_pending.max(1)
}

/// One vblank presents at most one queued frame, so the count drops by one.
pub(crate) fn clear_on_vblank(pending_count: u64) -> u64 {
    pending_count.saturating_sub(1)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PacingInput {
    pub now_ns: u64,
    pub refresh_hz: u32,
    pub mode: PresentationMode,
    /// Earliest useful presentation, e.g. the damage or input time that triggered the repaint.
    /// `None` means "as soon as possible", which KWin spells as `now`.
    pub present_not_before_ns: Option<u64>,
    /// Target of the previous scheduled frame (KWin `nextPresentationTimestamp` argument).
    pub last_target_ns: u64,
    /// Measured render cost plus safety margin (KWin `renderJournal.result() + safetyMargin`).
    pub expected_render_ns: u64,
    /// Upper bound on frames in flight (KWin `maxPendingFrameCount`), at least 1.
    pub max_pending_frames: u64,
    /// The frame currently scheduled, if any.
    pub pending: Option<ScheduledFrame>,
}

/// Mutable state carried across frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PacingState {
    /// Timestamp of the last pageflip (KWin `lastPresentationTimestamp`).
    pub last_presentation_ns: u64,
    /// Hysteresis flag for triple buffering (KWin `wasTripleBuffering`).
    pub triple_buffering: bool,
    /// Frames since the last render-time spike (KWin `doubleBufferingCounter`).
    pub double_buffering_counter: u32,
}

impl PacingState {
    /// Call on every pageflip completion with its timestamp.
    pub(crate) fn record_presentation(&mut self, presented_at_ns: u64) {
        self.last_presentation_ns = presented_at_ns;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameTiming {
    /// When the frame should hit the screen.
    pub present_at_ns: u64,
    /// When compositing should start (never earlier than `now_ns`).
    pub render_start_ns: u64,
    /// Recorded in `ScheduledFrame` so later hints can be compared against it.
    pub present_not_before_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Replace the pending frame with this timing and arm the render timer.
    Reschedule(FrameTiming),
    /// A frame is already scheduled no later than this hint needs. Keep it.
    /// The caller must still store `present_not_before_ns` in its `ScheduledFrame`.
    KeepExisting { present_not_before_ns: u64 },
}

/// KWin switches back from triple buffering only after this many calm frames.
const DOUBLE_BUFFERING_HYSTERESIS: u32 = 10;
/// KWin treats a gap of more than this many vblanks as a low-power GPU and renders early.
const LOW_POWER_PAGEFLIP_GAP: u64 = 100;
/// KWin's `1us`, in nanoseconds.
const ONE_MICROSECOND_NS: u64 = 1_000;

fn round_div(numerator: u64, denominator: u64) -> u64 {
    // Round-half-up, matching std::round on the non-negative quotients KWin feeds it.
    (numerator + denominator / 2) / denominator
}

/// Port of `RenderLoopPrivate::scheduleRepaint`. The outer
/// `scheduleNextRepaint` guard (`preparingNewFrame`, terminating) belongs to the caller.
pub(crate) fn plan_frame(state: &mut PacingState, input: PacingInput) -> Decision {
    let vblank = 1_000_000_000u64 / u64::from(input.refresh_hz.max(1));
    let now = input.now_ns;
    let last = state.last_presentation_ns;
    let not_before = input.present_not_before_ns.unwrap_or(now).max(now);
    let max_pending = input.max_pending_frames.max(1);
    let mut expected = input.expected_render_ns.min(2 * vblank);

    let target = match input.mode {
        PresentationMode::VSync => {
            let pageflips_to_now = now.saturating_sub(last) / vblank;
            let pageflips_to_target = not_before.saturating_sub(last) / vblank + 1;
            let pageflips_to_last_target =
                round_div(input.last_target_ns.saturating_sub(last), vblank) + 1;

            if pageflips_to_target > LOW_POWER_PAGEFLIP_GAP {
                expected = expected.max(vblank.saturating_sub(ONE_MICROSECOND_NS));
            }
            let mut in_advance = (expected / vblank + 1).min(max_pending);

            if in_advance > 1 {
                state.triple_buffering = true;
                state.double_buffering_counter = 0;
            } else if state.triple_buffering {
                if state.double_buffering_counter >= DOUBLE_BUFFERING_HYSTERESIS {
                    state.triple_buffering = false;
                } else if expected * 100 >= vblank * 95 {
                    in_advance = 2;
                    state.double_buffering_counter = 0;
                    expected = vblank;
                } else {
                    state.double_buffering_counter += 1;
                    in_advance = 2;
                    expected = vblank;
                }
            }

            match input.pending {
                Some(p) if not_before >= p.present_not_before_ns => {
                    // Same refresh cycle, updated hint: keep the cycle, the render start moves.
                    let intervals = round_div(p.next_present_ns.saturating_sub(last), vblank);
                    last + intervals * vblank
                }
                _ => {
                    let cycles = (pageflips_to_now + in_advance)
                        .max(pageflips_to_last_target)
                        .max(pageflips_to_target);
                    last + cycles * vblank
                }
            }
        }
        PresentationMode::Async | PresentationMode::AdaptiveAsync => {
            state.triple_buffering = false;
            state.double_buffering_counter = 0;
            not_before
        }
        PresentationMode::AdaptiveSync => {
            state.triple_buffering = false;
            state.double_buffering_counter = 0;
            not_before.max(last + vblank)
        }
    };

    let next_present = match input.pending {
        Some(p) if not_before >= p.present_not_before_ns => target,
        Some(p) if target < p.next_present_ns => target,
        Some(_) => {
            return Decision::KeepExisting {
                present_not_before_ns: not_before,
            };
        }
        None => target,
    };

    Decision::Reschedule(FrameTiming {
        present_at_ns: next_present,
        render_start_ns: next_present.saturating_sub(expected).max(now),
        present_not_before_ns: not_before,
    })
}

/// Event-driven gate in front of [`plan_frame`]: `plan_frame` always returns a schedule, so a caller
/// that invoked it on every loop turn would arm a render timer on an idle output. With `wanted` false
/// (no damage, no owed callback, no pending repaint) this returns `None` and nothing may be armed.
pub(crate) fn plan_frame_if_wanted(
    state: &mut PacingState,
    input: PacingInput,
    wanted: bool,
) -> Option<Decision> {
    if wanted {
        Some(plan_frame(state, input))
    } else {
        None
    }
}

/// Paint-loop gate: how long an output must wait before its render can start, or `None` when it may
/// paint now. Only a reschedule whose render start is still in the future waits; `None` decisions
/// (nothing wanted) and past render starts paint immediately.
pub(crate) fn wait_for_render_start(decision: Option<Decision>, now_ns: u64) -> Option<u64> {
    match decision {
        Some(Decision::Reschedule(t)) if t.render_start_ns > now_ns => {
            Some(t.render_start_ns - now_ns)
        }
        _ => None,
    }
}

/// Whether a retry-timer wake spends one attempt of an output's escalation budget. A pacing hold
/// is a scheduled wait for the planner's render start, not a failed paint, so it never spends one.
pub(crate) fn retry_spends_budget(held_by_pacing: bool) -> bool {
    !held_by_pacing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_hold_never_spends_retry_budget() {
        assert!(!retry_spends_budget(true));
        assert!(retry_spends_budget(false));
    }

    #[test]
    fn wait_gate_only_waits_for_a_future_render_start() {
        let t = |render_start_ns| {
            Some(Decision::Reschedule(FrameTiming {
                present_at_ns: render_start_ns + 1_000,
                render_start_ns,
                present_not_before_ns: 0,
            }))
        };
        assert_eq!(wait_for_render_start(t(1_500), 1_000), Some(500));
        assert_eq!(wait_for_render_start(t(1_000), 1_000), None);
        assert_eq!(wait_for_render_start(t(900), 1_000), None);
        assert_eq!(wait_for_render_start(None, 1_000), None);
        let keep = Some(Decision::KeepExisting {
            present_not_before_ns: 5,
        });
        assert_eq!(wait_for_render_start(keep, 1_000), None);
    }

    #[test]
    fn idle_gate_plans_nothing_and_never_waits() {
        let mut st = PacingState::default();
        let decision = plan_frame_if_wanted(&mut st, base(1_000), false);
        assert_eq!(wait_for_render_start(decision, 1_000), None);
    }

    const HZ: u32 = 60;
    const VBLANK: u64 = 1_000_000_000 / 60; // 16_666_666

    fn base(now: u64) -> PacingInput {
        PacingInput {
            now_ns: now,
            refresh_hz: HZ,
            mode: PresentationMode::VSync,
            present_not_before_ns: None,
            last_target_ns: 0,
            expected_render_ns: 2_000_000,
            max_pending_frames: 3,
            pending: None,
        }
    }

    fn timing(d: Decision) -> FrameTiming {
        match d {
            Decision::Reschedule(t) => t,
            Decision::KeepExisting { .. } => panic!("expected a reschedule"),
        }
    }

    #[test]
    fn vsync_targets_a_vblank_boundary_after_last_presentation() {
        let mut st = PacingState {
            last_presentation_ns: 1_000_000_000,
            ..Default::default()
        };
        let now = 1_000_000_000 + VBLANK / 2;
        let t = timing(plan_frame(&mut st, base(now)));
        assert_eq!((t.present_at_ns - 1_000_000_000) % VBLANK, 0);
        assert!(t.present_at_ns > now);
    }

    /// An idle output (nothing wanted) yields no schedule, so no render timer can be armed; a wanted
    /// output schedules exactly what `plan_frame` does and leaves the state untouched when skipped.
    #[test]
    fn idle_output_arms_no_render_timer() {
        let mut st = PacingState::default();
        assert_eq!(plan_frame_if_wanted(&mut st, base(1_000), false), None);
        assert_eq!(st, PacingState::default());
        assert!(matches!(
            plan_frame_if_wanted(&mut st, base(1_000), true),
            Some(Decision::Reschedule(_))
        ));
    }

    #[test]
    fn render_start_never_precedes_now() {
        let mut st = PacingState::default();
        let mut input = base(5_000_000_000);
        input.expected_render_ns = 50_000_000;
        let t = timing(plan_frame(&mut st, input));
        assert!(t.render_start_ns >= 5_000_000_000);
    }

    #[test]
    fn long_idle_gap_renders_early_and_never_skips_a_vblank_into_the_past() {
        let mut st = PacingState::default();
        let now = 200 * VBLANK;
        let t = timing(plan_frame(&mut st, base(now)));
        assert!(t.present_at_ns >= now);
        assert!(t.present_at_ns - now < 3 * VBLANK);
    }

    #[test]
    fn async_presents_at_the_hint_not_a_vblank() {
        let mut st = PacingState::default();
        let mut input = base(1_000);
        input.mode = PresentationMode::Async;
        input.present_not_before_ns = Some(7_777_777);
        let t = timing(plan_frame(&mut st, input));
        assert_eq!(t.present_at_ns, 7_777_777);
    }

    #[test]
    fn adaptive_sync_waits_at_least_one_vblank_after_last_flip() {
        let mut st = PacingState {
            last_presentation_ns: 10_000_000,
            ..Default::default()
        };
        let mut input = base(10_500_000);
        input.mode = PresentationMode::AdaptiveSync;
        let t = timing(plan_frame(&mut st, input));
        assert_eq!(t.present_at_ns, 10_000_000 + VBLANK);
    }

    #[test]
    fn hint_earlier_than_pending_but_target_later_keeps_existing_schedule() {
        // Pending frame was armed for present at 0 with a hint of 2 ms.
        // A new hint of 1.5 ms is earlier than that hint, and the computed
        // target (one vblank after 0) is not earlier than 0, so KWin keeps the old schedule.
        let mut st = PacingState::default();
        let mut input = base(1_000_000);
        input.present_not_before_ns = Some(1_500_000);
        input.pending = Some(ScheduledFrame {
            next_present_ns: 0,
            present_not_before_ns: 2_000_000,
        });
        match plan_frame(&mut st, input) {
            Decision::KeepExisting {
                present_not_before_ns,
            } => {
                assert_eq!(present_not_before_ns, 1_500_000);
            }
            Decision::Reschedule(t) => panic!("expected KeepExisting, got {t:?}"),
        }
    }

    #[test]
    fn earlier_hint_in_same_cycle_moves_render_start_only() {
        let mut st = PacingState::default();
        let first = timing(plan_frame(&mut st, base(1_000_000)));
        let mut input = base(1_000_000);
        input.present_not_before_ns = Some(first.present_not_before_ns + 1);
        input.pending = Some(ScheduledFrame {
            next_present_ns: first.present_at_ns,
            present_not_before_ns: first.present_not_before_ns,
        });
        let t = timing(plan_frame(&mut st, input));
        assert_eq!(t.present_at_ns, first.present_at_ns);
    }

    #[test]
    fn record_presentation_updates_the_vsync_origin() {
        let mut st = PacingState::default();
        st.record_presentation(42);
        assert_eq!(st.last_presentation_ns, 42);
    }

    #[test]
    fn pending_frame_defaults_allow_one_frame_in_flight() {
        let tracker = PendingFrameTracker::default();
        assert_eq!(tracker.max_pending, DEFAULT_MAX_PENDING);
        assert_eq!(tracker.pending_count(), 0);
        assert!(tracker.can_start_next());
        assert!(can_start_next(0, 1));
        assert!(!can_start_next(1, 1));
        assert!(can_start_next(1, 2));
    }

    #[test]
    fn pending_gate_treats_a_zero_cap_as_one() {
        assert_eq!(PendingFrameTracker::with_max_pending(0).max_pending, 1);
        assert!(can_start_next(0, 0));
        assert!(!can_start_next(1, 0));
    }

    #[test]
    fn vblank_releases_at_most_one_pending_frame() {
        assert_eq!(clear_on_vblank(0), 0);
        assert_eq!(clear_on_vblank(1), 0);
        assert_eq!(clear_on_vblank(3), 2);
    }

    #[test]
    fn tracker_clears_only_when_the_target_vblank_is_reached() {
        let queued = PendingFrame {
            queued_at: 1_000,
            target_vblank: 7,
        };
        let mut tracker = PendingFrameTracker::default();
        tracker.pending = Some(queued);
        assert!(!tracker.can_start_next());
        tracker.clear_on_vblank(6);
        assert_eq!(tracker.pending, Some(queued));
        tracker.clear_on_vblank(7);
        assert_eq!(tracker.pending, None);
        assert!(tracker.can_start_next());
    }

    #[test]
    fn queued_frame_presents_on_the_next_vblank_only() {
        let mut tracker = PendingFrameTracker::default();
        tracker.note_vblank(Some(10));
        tracker.note_queued(5);
        assert!(!tracker.can_start_next());
        // The vblank that was already seen does not clear it.
        tracker.note_vblank(Some(10));
        assert!(!tracker.can_start_next());
        tracker.note_vblank(Some(11));
        assert!(tracker.can_start_next());
    }

    #[test]
    fn missing_sequence_clears_so_the_gate_is_never_stranded() {
        let mut tracker = PendingFrameTracker::default();
        tracker.note_queued(1);
        assert!(!tracker.can_start_next());
        tracker.note_vblank(None);
        assert!(tracker.can_start_next());
    }

    #[test]
    fn vblank_sequence_wraps_at_two_pow_32() {
        let mut tracker = PendingFrameTracker::default();
        tracker.note_vblank(Some(u32::MAX));
        tracker.note_queued(1);
        assert_eq!(tracker.pending.map(|p| p.target_vblank), Some(0));
        tracker.note_vblank(Some(u32::MAX));
        assert!(!tracker.can_start_next());
        tracker.note_vblank(Some(0));
        assert!(tracker.can_start_next());
    }

    #[test]
    fn zero_cap_still_admits_one_frame() {
        let tracker = PendingFrameTracker::with_max_pending(0);
        assert_eq!(tracker.max_pending, 1);
        assert!(tracker.can_start_next());
    }
}
