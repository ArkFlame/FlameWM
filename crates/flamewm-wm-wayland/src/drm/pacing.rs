//! Frame pacing policy ported from `KWin`'s `RenderLoopPrivate::scheduleRepaint`
//! (`.vendor/kwin-master/src/core/renderloop.cpp`, lines 37-151).
//!
//! Pure arithmetic: no DRM, no timers, no clocks. The caller supplies `now_ns`
//! and keeps the returned `FrameTiming` / `PacingState` between frames.
//! Times are monotonic nanoseconds. The caller passes the exact vblank period (`FrameClock::interval_ns`,
//! `1e12 / mHz` as `KWin` computes it). Whole-Hz truncation would put 59.94 Hz on a 59 Hz grid, 1.6 % off.
//!
//! Wired into the DRM paint loop through `plan_frame_if_wanted` and `wait_for_render_start`;
//! `PacingState::record_presentation` runs on each accepted flip.

// Some variants and fields (`Async`, `AdaptiveSync`, `AdaptiveAsync`, `ScheduledFrame`) have no
// constructor yet: the VRR path renders on dirty and never plans. The pending-frame tracker is wired
// into the paint loop default-inert (`FLAMEWM_PENDING_FRAMES=1` consults it at cap 1, `>=2` relaxes the cap).
#![allow(dead_code)]

/// Mirrors `KWin`'s `PresentationMode`.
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
/// Ceiling on the env-selected cap, so a typo cannot turn the gate into no gate at all.
const MAX_PENDING_CEILING: u64 = 4;

/// Parses `FLAMEWM_PENDING_FRAMES`. Unset, empty, non-numeric or `0` is off (`0`); `1` consults the gate
/// with the default cap; `N >= 2` relaxes it to `N` frames in flight, clamped to [`MAX_PENDING_CEILING`].
pub(crate) fn parse_pending_setting(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(0, |n| n.min(MAX_PENDING_CEILING))
}

/// The setting, read once per process.
fn pending_frames_setting() -> u64 {
    static SETTING: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SETTING.get_or_init(|| {
        parse_pending_setting(std::env::var("FLAMEWM_PENDING_FRAMES").ok().as_deref())
    })
}

/// Whether the paint loop consults the pending-frame gate. Off by default; the tracker always counts.
pub(crate) fn pending_frames_enabled() -> bool {
    pending_frames_setting() > 0
}

/// Frames allowed in flight when the gate is consulted: the env value, never below the default cap.
pub(crate) fn pending_frames_max() -> u64 {
    pending_frames_setting().max(DEFAULT_MAX_PENDING)
}

/// Opt-in pending-frame tracker: a counter of flips handed to KMS whose vblank has not arrived yet.
/// Its own cap defaults to one, so [`PendingFrameTracker::can_start_next`] matches the single-frame gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingFrameTracker {
    /// Flips queued and not yet retired by a vblank. Never negative: [`clear_on_vblank`] saturates.
    pub in_flight: u64,
    /// DRM vblank sequence the oldest in-flight flip presents on. Compared with wrapping arithmetic
    /// (DRM sequences wrap at 2^32). Meaningful only while `in_flight > 0`.
    pub next_target: u32,
    /// Monotonic nanoseconds of the latest accepted queue (diagnostic only).
    pub last_queued_at: u64,
    pub max_pending: u64,
    /// Last vblank sequence seen on this output. A flip queued now presents on the next one.
    pub last_vblank: u32,
}

impl Default for PendingFrameTracker {
    fn default() -> Self {
        Self {
            in_flight: 0,
            next_target: 0,
            last_queued_at: 0,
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
        self.in_flight
    }

    /// `KWin`'s `pendingFrameCount < effectiveMaxPendingFrameCount` gate, with the tracker's own cap.
    pub(crate) fn can_start_next(&self) -> bool {
        can_start_next(self.in_flight, self.max_pending)
    }

    /// The same gate with an explicit cap (the env-selected one in the paint loop).
    pub(crate) fn can_start_with(&self, max_pending: u64) -> bool {
        can_start_next(self.in_flight, max_pending)
    }

    /// Records an accepted `queue_frame` at `queued_at_ns`. The flip presents on the vblank after the
    /// newest in-flight flip, so the targets of queued flips stay consecutive.
    pub(crate) fn note_queued(&mut self, queued_at_ns: u64) {
        if self.in_flight == 0 {
            self.next_target = self.last_vblank.wrapping_add(1);
        }
        self.in_flight = self.in_flight.saturating_add(1);
        self.last_queued_at = queued_at_ns;
    }

    /// Every vblank event of this output. `None` (no DRM metadata) drops every in-flight flip, so a
    /// missing sequence can never strand the gate.
    pub(crate) fn note_vblank(&mut self, sequence: Option<u32>) {
        match sequence {
            Some(seq) => {
                self.last_vblank = seq;
                self.clear_on_vblank(seq);
            }
            None => self.reset(),
        }
    }

    /// Retires the oldest in-flight flip once `vblank` has reached its target (wrap-aware). A vblank
    /// retires at most one flip, as [`clear_on_vblank`] does; after a gap, later vblanks catch up.
    pub(crate) fn clear_on_vblank(&mut self, vblank: u32) {
        if self.in_flight > 0 && vblank.wrapping_sub(self.next_target) < (1 << 31) {
            self.in_flight = clear_on_vblank(self.in_flight);
            self.next_target = self.next_target.wrapping_add(1);
        }
    }

    /// Forgets every in-flight flip. Called wherever those flips stop existing: pause, mode change,
    /// device loss and a failed submission. `last_vblank` is kept, so the next queue targets correctly.
    pub(crate) fn reset(&mut self) {
        self.in_flight = 0;
    }
}

/// `KWin`'s pending-frame gate. A zero cap still admits one frame so the loop cannot deadlock.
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
    /// Exact vblank period in nanoseconds (never zero; the planner clamps to 1).
    pub vblank_ns: u64,
    pub mode: PresentationMode,
    /// Earliest useful presentation, e.g. the damage or input time that triggered the repaint.
    /// `None` means "as soon as possible", which `KWin` spells as `now`.
    pub present_not_before_ns: Option<u64>,
    /// Target of the previous scheduled frame (`KWin` `nextPresentationTimestamp` argument).
    pub last_target_ns: u64,
    /// Measured render cost plus safety margin (`KWin` `renderJournal.result() + safetyMargin`).
    pub expected_render_ns: u64,
    /// Upper bound on frames in flight (`KWin` `maxPendingFrameCount`), at least 1.
    pub max_pending_frames: u64,
    /// The frame currently scheduled, if any.
    pub pending: Option<ScheduledFrame>,
}

/// Mutable state carried across frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PacingState {
    /// Timestamp of the last pageflip (`KWin` `lastPresentationTimestamp`).
    pub last_presentation_ns: u64,
    /// Hysteresis flag for triple buffering (`KWin` `wasTripleBuffering`).
    pub triple_buffering: bool,
    /// Frames since the last render-time spike (`KWin` `doubleBufferingCounter`).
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

/// `KWin` switches back from triple buffering only after this many calm frames.
const DOUBLE_BUFFERING_HYSTERESIS: u32 = 10;
/// `KWin` treats a gap of more than this many vblanks as a low-power GPU and renders early.
const LOW_POWER_PAGEFLIP_GAP: u64 = 100;
/// `KWin`'s `1us`, in nanoseconds.
const ONE_MICROSECOND_NS: u64 = 1_000;

fn round_div(numerator: u64, denominator: u64) -> u64 {
    // Round-half-up, matching std::round on the non-negative quotients KWin feeds it.
    numerator.saturating_add(denominator / 2) / denominator.max(1)
}

/// Port of `RenderLoopPrivate::scheduleRepaint`. The outer
/// `scheduleNextRepaint` guard (`preparingNewFrame`, terminating) belongs to the caller.
pub(crate) fn plan_frame(state: &mut PacingState, input: PacingInput) -> Decision {
    let vblank = input.vblank_ns.max(1);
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

    const VBLANK: u64 = 1_000_000_000 / 60; // 16_666_666
    /// 59.94 Hz: `1e12 / 59_940` ns, the exact NTSC-style period the frame clock hands the planner.
    const VBLANK_NTSC: u64 = 16_683_350;

    fn base(now: u64) -> PacingInput {
        PacingInput {
            now_ns: now,
            vblank_ns: VBLANK,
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

    /// Composition over one simulated second at 59.94 Hz: every planned present lands on the exact
    /// vblank grid. Whole-Hz truncation (59 Hz) would present 1.6 % late, one vblank per ~60 frames.
    #[test]
    fn ntsc_refresh_keeps_the_exact_vblank_grid_for_one_second() {
        let mut st = PacingState::default();
        let mut last_target = 0u64;
        for frame in 1..=60u64 {
            let now = (frame - 1) * VBLANK_NTSC + 3_000_000; // render starts 3 ms after the last flip
            let mut input = base(now);
            input.vblank_ns = VBLANK_NTSC;
            input.last_target_ns = last_target;
            let t = timing(plan_frame(&mut st, input));
            assert_eq!(
                t.present_at_ns,
                frame * VBLANK_NTSC,
                "frame {frame} off the grid"
            );
            st.record_presentation(t.present_at_ns);
            last_target = t.present_at_ns;
        }
        assert_eq!(st.last_presentation_ns, 60 * VBLANK_NTSC);
    }

    /// A 10-vblank stall (a dropped paint, a slow GPU) must not replay the missed frames: the next
    /// frame presents on the first vblank after the stall, and the one after it on the next.
    #[test]
    fn stall_recovers_in_one_frame_without_replaying_missed_vblanks() {
        let mut st = PacingState {
            last_presentation_ns: 0,
            ..Default::default()
        };
        let now = 10 * VBLANK + VBLANK / 4; // woke a quarter vblank into the 10th vblank
        let t = timing(plan_frame(&mut st, base(now)));
        assert_eq!(
            t.present_at_ns,
            11 * VBLANK,
            "must present on the next vblank, not replay"
        );
        assert!(t.render_start_ns >= now);
        st.record_presentation(t.present_at_ns);
        let next = timing(plan_frame(&mut st, base(t.present_at_ns + 1_000_000)));
        assert_eq!(
            next.present_at_ns,
            12 * VBLANK,
            "back to one frame per vblank"
        );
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
        let mut tracker = PendingFrameTracker::default();
        tracker.note_vblank(Some(6));
        tracker.note_queued(1_000);
        assert_eq!(tracker.next_target, 7);
        assert!(!tracker.can_start_next());
        tracker.clear_on_vblank(6);
        assert_eq!(tracker.in_flight, 1);
        tracker.clear_on_vblank(7);
        assert_eq!(tracker.in_flight, 0);
        assert!(tracker.can_start_next());
    }

    #[test]
    fn counter_underflow_saturates_at_zero() {
        assert_eq!(clear_on_vblank(0), 0);
        let mut tracker = PendingFrameTracker::default();
        for seq in 0..10 {
            tracker.note_vblank(Some(seq));
        }
        tracker.note_vblank(None);
        assert_eq!(tracker.in_flight, 0);
        assert_eq!(tracker.pending_count(), 0);
        assert!(tracker.can_start_next());
    }

    #[test]
    fn counter_counts_two_flips_and_retires_them_one_vblank_apart() {
        let mut tracker = PendingFrameTracker::with_max_pending(2);
        tracker.note_vblank(Some(20));
        tracker.note_queued(1);
        tracker.note_queued(2);
        assert_eq!(tracker.in_flight, 2);
        assert_eq!(tracker.next_target, 21);
        assert!(!tracker.can_start_next());
        tracker.note_vblank(Some(21));
        assert_eq!(tracker.in_flight, 1);
        assert!(tracker.can_start_next());
        tracker.note_vblank(Some(22));
        assert_eq!(tracker.in_flight, 0);
    }

    #[test]
    fn reset_drops_every_flip_and_the_next_queue_targets_from_the_last_vblank() {
        let mut tracker = PendingFrameTracker::with_max_pending(3);
        tracker.note_vblank(Some(5));
        tracker.note_queued(1);
        tracker.note_queued(2);
        tracker.note_queued(3);
        assert_eq!(tracker.in_flight, 3);
        tracker.reset();
        assert_eq!(tracker.in_flight, 0);
        assert!(tracker.can_start_next());
        tracker.note_queued(4);
        assert_eq!(tracker.in_flight, 1);
        assert_eq!(tracker.next_target, 6);
    }

    #[test]
    fn explicit_cap_selects_the_gate_without_changing_the_default() {
        let mut tracker = PendingFrameTracker::default();
        tracker.note_queued(1);
        assert_eq!(tracker.max_pending, DEFAULT_MAX_PENDING);
        assert!(!tracker.can_start_with(DEFAULT_MAX_PENDING));
        assert!(tracker.can_start_with(2));
        assert!(!tracker.can_start_with(1));
    }

    #[test]
    fn env_setting_parses_to_off_default_or_relaxed_cap() {
        assert_eq!(parse_pending_setting(None), 0);
        assert_eq!(parse_pending_setting(Some("")), 0);
        assert_eq!(parse_pending_setting(Some("0")), 0);
        assert_eq!(parse_pending_setting(Some("x")), 0);
        assert_eq!(parse_pending_setting(Some("1")), 1);
        assert_eq!(parse_pending_setting(Some(" 2 ")), 2);
        assert_eq!(parse_pending_setting(Some("9")), MAX_PENDING_CEILING);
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
        assert_eq!(tracker.next_target, 0);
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
