use super::*;

/// An idle output spends no frame; a dirty one paints only when no flip is in flight, and a
/// request made during a flip survives as `Deferred` for the vblank to re-plan.
#[test]
fn pacing_defers_a_dirty_output_and_never_paints_an_idle_one() {
    assert_eq!(plan_frame(false, false, false, false), FrameDecision::Idle);
    assert_eq!(plan_frame(false, true, false, false), FrameDecision::Draw);
    assert_eq!(
        plan_frame(true, true, false, false),
        FrameDecision::Deferred
    );
    assert_eq!(
        plan_frame(true, false, true, false),
        FrameDecision::Deferred
    );
    assert_eq!(plan_frame(false, false, true, true), FrameDecision::Idle);
}

/// A callback owed on a clean output is answered without a render: `CallbackOnly`, never `Draw`.
/// A dirty output with a callback still draws once, and a callback that arrives during a flip waits.
#[test]
fn callback_only_answers_without_drawing() {
    assert_eq!(
        plan_frame(false, false, true, false),
        FrameDecision::CallbackOnly
    );
    assert_eq!(plan_frame(false, true, true, false), FrameDecision::Draw);
    assert_eq!(
        plan_frame(true, false, true, false),
        FrameDecision::Deferred
    );
    assert_eq!(plan_frame(false, false, true, true), FrameDecision::Idle);
}

/// A build budget deferral keeps the scene owed, and only a real sync wait or failure arms the
/// bounded retry: a clean or merely empty frame never starts a periodic paint.
#[test]
fn only_sync_debt_arms_a_bounded_retry() {
    assert!(!arm_retry(false, true, false));
    assert!(!arm_retry(true, true, false));
    assert!(arm_retry(true, false, false));
    assert!(!arm_retry(true, false, true));
    assert!(!retry_owed(false, true, 0, false));
    assert!(retry_owed(false, true, 1, false));
    assert!(retry_owed(true, true, 0, false));
    assert!(!retry_owed(true, true, 1, true));
}

/// Explicit sync is bounded: a fence that already signalled may be queued, one inside the
/// budget is waited for, a later one is deferred, and a cumulative one is wedged.
#[test]
fn explicit_sync_has_wait_defer_and_fail_bands() {
    assert_eq!(
        sync_wait_decision(false, SYNC_WAIT_LIMIT_MS),
        SyncWait::Wait
    );
    assert_eq!(sync_wait_decision(true, 0), SyncWait::Wait);
    assert_eq!(
        sync_wait_decision(true, SYNC_WAIT_BUDGET_MS - 1),
        SyncWait::Wait
    );
    assert_eq!(
        sync_wait_decision(true, SYNC_WAIT_BUDGET_MS),
        SyncWait::Defer
    );
    assert_eq!(sync_wait_decision(true, SYNC_WAIT_LIMIT_MS), SyncWait::Fail);
    // A caller-supplied budget moves only the defer edge; the wedged edge stays fixed.
    assert_eq!(sync_wait_decision_with_budget(true, 7, 8), SyncWait::Wait);
    assert_eq!(sync_wait_decision_with_budget(true, 8, 8), SyncWait::Defer);
    assert_eq!(
        sync_wait_decision_with_budget(true, SYNC_WAIT_LIMIT_MS, 8),
        SyncWait::Fail
    );
}

/// `KWin` present-not-before: a late reschedule keeps the already targeted vblank and the
/// original decision; only an earlier hint may pull the target in.
#[test]
fn late_reschedule_is_rejected_without_changing_the_decision() {
    let start = Instant::now();
    let target = start + Duration::from_millis(16);
    assert_eq!(
        present_not_before(Some(target), target + Duration::from_millis(5)),
        target
    );
    assert_eq!(
        present_not_before(Some(target), start + Duration::from_millis(5)),
        start + Duration::from_millis(5)
    );
    assert_eq!(present_not_before(None, target), target);
    let (decision, kept) = plan_frame_not_before(
        false,
        true,
        false,
        false,
        Some(target),
        target + Duration::from_millis(8),
    );
    assert_eq!(decision, FrameDecision::Draw);
    assert_eq!(kept, Some(target));
    let (decision, kept) = plan_frame_not_before(
        true,
        true,
        false,
        false,
        Some(target),
        target + Duration::from_millis(8),
    );
    assert_eq!(decision, FrameDecision::Deferred);
    assert_eq!(kept, Some(target));
    let (owed, kept) = retry_owed_not_before(
        true,
        true,
        0,
        false,
        Some(target),
        target + Duration::from_millis(8),
    );
    assert!(owed);
    assert_eq!(kept, Some(target));
}

/// The render-time journal is bounded by 2 vblanks and floored at 2 ms, starts with the fixed
/// budget, compensates for a low-power GPU and does not jump on one outlier.
#[test]
fn render_time_journal_is_bounded_and_stable() {
    let vblank = Duration::from_millis(16);
    let mut journal = RenderTimeJournal::default();
    assert_eq!(journal.estimate(vblank, false), None);
    assert_eq!(
        sync_wait_budget(journal.estimate(vblank, false)),
        SYNC_WAIT_BUDGET
    );
    for _ in 0..RENDER_JOURNAL_CAP {
        journal.add(Duration::from_millis(1));
    }
    let estimate = journal.estimate(vblank, false).unwrap();
    assert!(estimate >= MIN_RENDER_ESTIMATE);
    assert!(estimate <= vblank.saturating_mul(2));
    assert_eq!(sync_wait_budget(Some(estimate)), estimate);
    journal.add(Duration::from_secs(1));
    assert!(journal.estimate(vblank, false).unwrap() <= vblank.saturating_mul(2));
    let low_power = journal.estimate(vblank, true).unwrap();
    assert!(low_power >= vblank.checked_sub(Duration::from_micros(1)).unwrap());
    assert!(low_power <= vblank.saturating_mul(2));
    assert_eq!(low_power, vblank.saturating_mul(2));
    assert_eq!(
        sync_wait_budget(Some(Duration::from_secs(1))),
        SYNC_WAIT_BUDGET
    );
    assert_eq!(
        sync_wait_budget(Some(Duration::from_micros(1))),
        MIN_RENDER_ESTIMATE
    );
}

/// No owed retry means no deadline, even when a target instant was carried along; an owed one keeps it.
#[test]
fn unowed_retry_arms_no_deadline() {
    let target = Instant::now() + Duration::from_millis(5);
    let (owed, kept) = retry_owed_not_before(false, false, 0, false, Some(target), target);
    assert_eq!(retry_deadline(owed, kept), None);
    assert_eq!(retry_deadline(true, Some(target)), Some(target));
    assert_eq!(retry_deadline(true, None), None);
}

/// A cached scene and no scene change is the only cursor-only build.
#[test]
fn scene_build_reuses_a_cached_scene_only_without_a_scene_change() {
    assert_eq!(scene_build(false, false), SceneBuild::Full);
    assert_eq!(scene_build(true, true), SceneBuild::Full);
    assert_eq!(scene_build(true, false), SceneBuild::CursorOnly);
}

/// A host-drawn pointer with nothing else pending is the one case that spends no frame.
#[test]
fn idle_nested_opportunity_paints_nothing() {
    assert_eq!(
        nested_frame(false, false, false, true, false),
        NestedFrame::Idle
    );
}

/// Each of the owed inputs on its own forces a paint, including a client cursor surface.
#[test]
fn every_owed_change_forces_a_nested_paint() {
    assert_eq!(
        nested_frame(true, false, false, true, false),
        NestedFrame::Paint
    );
    assert_eq!(
        nested_frame(false, true, false, true, false),
        NestedFrame::Paint
    );
    assert_eq!(
        nested_frame(false, false, true, true, false),
        NestedFrame::Paint
    );
    assert_eq!(
        nested_frame(false, false, false, false, false),
        NestedFrame::Paint
    );
}

/// A frame-only commit on a host-drawn pointer still paints, so its frame callback is sent.
/// This is the decision that stopped nested clients from stalling after a frame-only commit.
#[test]
fn frame_only_commit_paints_so_its_callback_is_sent() {
    assert_eq!(
        nested_frame(false, false, false, true, true),
        NestedFrame::Paint
    );
}

/// Several owed changes collapse to one paint, never to an idle frame.
#[test]
fn combined_nested_changes_still_paint_once() {
    assert_eq!(
        nested_frame(true, true, true, false, true),
        NestedFrame::Paint
    );
}

/// The journal is per output: a slow output's samples cannot tighten a fast output's budget.
#[test]
fn render_time_journal_is_per_output() {
    let mut slow = OutputFrames::default();
    let fast = OutputFrames::default();
    slow.render_times.add(Duration::from_millis(200));
    let vblank = Duration::from_millis(16);
    let slow_budget = sync_wait_budget(slow.render_times.estimate(vblank, false));
    let fast_budget = sync_wait_budget(fast.render_times.estimate(vblank, false));
    assert_eq!(fast_budget, SYNC_WAIT_BUDGET);
    assert!(slow_budget > Duration::from_millis(2) && slow_budget <= SYNC_WAIT_BUDGET);
    // A late retry hint keeps the earlier target; an unowed retry does not move it.
    let target = Instant::now() + Duration::from_millis(5);
    let (owed, kept) = retry_owed_not_before(
        false,
        false,
        0,
        false,
        Some(target),
        target + Duration::from_millis(3),
    );
    assert!(!owed);
    assert_eq!(kept, Some(target));
}

/// A FIFO holding one flip of `generation`, queued now: what a depth-1 surface holds.
fn one_flip(generation: u64) -> FlipFifo {
    let mut flips = FlipFifo::default();
    flips.push(generation, Instant::now());
    flips
}

/// `frame_submitted` answering `None` is not a presentation: the queued flip survives.
#[test]
fn vblank_without_submitted_keeps_queued() {
    let mut frames = OutputFrames::default();
    frames.queue();
    let mut flips = one_flip(7);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 7, VblankSubmission::None),
        VblankDisposition::Ignored
    );
    assert!(frames.queued);
    assert!(!flips.is_empty());
    assert_eq!(flips.oldest().map(|slot| slot.generation), Some(7));
}

/// A second vblank for the same flip cannot present it twice: the generation tag was retired.
#[test]
fn duplicate_vblank_does_not_double_present() {
    let mut frames = OutputFrames::default();
    frames.queue();
    let mut flips = one_flip(3);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 3, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
    assert!(!frames.queued);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 3, VblankSubmission::Completed),
        VblankDisposition::Ignored
    );
    assert!(!frames.queued);
}

/// A submission error parks the flip, leaves a full repaint owed, and fences the generation.
#[test]
fn err_parks_and_bumps_generation() {
    let mut frames = OutputFrames::default();
    frames.queue();
    let mut flips = one_flip(5);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 5, VblankSubmission::Failed),
        VblankDisposition::Failed
    );
    assert!(!frames.queued);
    assert!(frames.dirty);
    assert_eq!(flips.len(), 0);
    assert_eq!(next_generation(5), 6);
}

/// Reset empties the FIFO, so a vblank that follows a reset has nothing to answer.
#[test]
fn reset_clears_every_flip_in_flight() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    frames.queue();
    flips.push(1, Instant::now());
    frames.queue();
    flips.push(1, Instant::now());
    frames.park(&mut flips);
    frames.wake(&mut flips);
    assert_eq!(flips.len(), 0);
    assert!(!frames.queued);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 1, VblankSubmission::Completed),
        VblankDisposition::Ignored
    );
}

/// Depth 2 disagreement: a deferred fence on a pass that queued nothing must not hide the flip
/// still in flight. `queued` stays set while the FIFO owes a vblank, and the vblank clears it.
#[test]
fn defer_sync_keeps_queued_while_a_flip_is_in_flight() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    frames.queue();
    flips.push(4, Instant::now());
    frames.dirty = true;
    frames.defer_sync(0, &flips);
    assert!(frames.queued, "the in-flight flip must keep the flag set");
    assert!(frames.dirty && frames.needs_retry);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 4, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
    assert!(!frames.queued);
    assert_eq!(flips.len(), 0);
}

/// Depth 2 disagreement: with nothing in flight, a deferred fence clears the flag as before.
#[test]
fn defer_sync_with_an_empty_fifo_clears_queued() {
    let mut frames = OutputFrames::default();
    let flips = FlipFifo::default();
    frames.queued = true;
    frames.defer_sync(0, &flips);
    assert!(!frames.queued);
}

/// Depth 2 disagreement: a park abandons every flip, so no stale vblank can answer one.
#[test]
fn park_abandons_the_whole_fifo() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    frames.queue();
    flips.push(7, Instant::now());
    frames.queue();
    flips.push(7, Instant::now());
    frames.park(&mut flips);
    assert_eq!(flips.len(), 0);
    assert!(!frames.queued);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 7, VblankSubmission::Completed),
        VblankDisposition::Ignored
    );
}

/// Depth 2 disagreement: a wake (reset) abandons both flips, so the flag and the FIFO agree that
/// nothing is in flight, and a stale vblank cannot present a flip the reset already dropped.
#[test]
fn wake_abandons_the_fifo_with_the_flag() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    frames.queue();
    flips.push(2, Instant::now());
    frames.queue();
    flips.push(3, Instant::now());
    frames.wake(&mut flips);
    assert!(!frames.queued);
    assert!(frames.dirty);
    assert_eq!(flips.len(), 0);
}

/// Fence/empty/refused paths keep the in-flight flip: `wake_keep_flips` leaves the FIFO alone, so the
/// late vblank still presents it, and the repaint stays owed behind that flip.
#[test]
fn wake_keep_flips_lets_a_late_vblank_present_the_in_flight_flip() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    frames.queue();
    flips.push(4, Instant::now());
    frames.wake_keep_flips(&flips);
    assert!(frames.queued);
    assert!(frames.dirty);
    assert!(!frames.needs_retry);
    assert_eq!(flips.len(), 1);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 4, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
    assert_eq!(flips.len(), 0);
    assert!(!frames.queued);
    assert!(frames.dirty);
}

/// A repaint owed while a flip is in the kernel is deferred to its vblank, never planned as a draw:
/// a second commit behind a pending pageflip is what fails with EBUSY.
#[test]
fn owed_repaint_waits_for_the_in_flight_flip_after_wake_keep() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    frames.queue();
    flips.push(5, Instant::now());
    frames.wake_keep_flips(&flips);
    assert_eq!(frames.plan(false, false), FrameDecision::Deferred);
    assert_eq!(frames.plan(true, false), FrameDecision::Deferred);
}

/// With nothing in flight, a kept repaint draws at once: `wake_keep_flips` equals `wake` here.
#[test]
fn wake_keep_flips_with_empty_fifo_draws_at_once() {
    let mut frames = OutputFrames::default();
    let flips = FlipFifo::default();
    frames.queue();
    frames.wake_keep_flips(&flips);
    assert!(!frames.queued);
    assert_eq!(frames.plan(false, false), FrameDecision::Draw);
}

/// Depth one: the FIFO never holds more than the single flip the kernel is answering.
#[test]
fn flip_fifo_holds_one_flip_in_flight() {
    assert_eq!(FLIP_FIFO_DEPTH, 1);
    let mut flips = FlipFifo::default();
    flips.push(1, Instant::now());
    flips.push(2, Instant::now());
    assert_eq!(flips.len(), 1);
    assert_eq!(flips.oldest().map(|slot| slot.generation), Some(2));
}

/// A full FIFO keeps its depth: a push replaces the newest entry, as the single slot did at depth 1.
#[test]
fn push_onto_full_fifo_replaces_the_newest() {
    let mut flips = FlipFifo::default();
    for generation in 0..FLIP_FIFO_DEPTH as u64 {
        flips.push(generation, Instant::now());
    }
    flips.push(99, Instant::now());
    assert_eq!(flips.len(), FLIP_FIFO_DEPTH);
    let mut retired = Vec::new();
    while let Some(slot) = flips.pop_oldest() {
        retired.push(slot.generation);
    }
    assert_eq!(retired.len(), FLIP_FIFO_DEPTH);
    assert_eq!(retired.last(), Some(&99));
}

/// A timer armed for an old generation is ignored even when the CRTC was reused.
#[test]
fn timer_for_old_generation_is_ignored() {
    assert!(timer_generation_matches((4, 7), 4, 7));
    assert!(!timer_generation_matches((4, 7), 4, 8));
    assert!(!timer_generation_matches((4, 7), 5, 7));
}

/// An unsubmitted vblank keeps the flip's timestamp, so its bounded watchdog can be re-armed.
#[test]
fn none_keeps_watchdog() {
    let mut frames = OutputFrames::default();
    frames.queue();
    let mut flips = one_flip(9);
    let queued_at = flips.oldest().map(|slot| slot.queued_at);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 9, VblankSubmission::None),
        VblankDisposition::Ignored
    );
    assert_eq!(flips.oldest().map(|slot| slot.queued_at), queued_at);
    // A vblank of a rebuilt surface cannot consume the watchdog of the old one.
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 10, VblankSubmission::Completed),
        VblankDisposition::Ignored
    );
    assert_eq!(flips.oldest().map(|slot| slot.queued_at), queued_at);
}

/// A callback that arrives during a flip is taken by the pass that sees it, so the vblank plans with
/// nothing left to answer. The owed answer must survive to that vblank and be drawn there.
#[test]
fn callback_deferred_by_a_flip_is_answered_by_its_vblank() {
    let mut frames = OutputFrames::default();
    frames.queue();
    let decision = frames.plan(true, false);
    assert_eq!(decision, FrameDecision::Deferred);
    frames.keep_callback_for_vblank(decision, true);
    assert!(frames.dirty, "the owed callback must survive as dirty");
    let mut flips = one_flip(1);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 1, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
    // The vblank's own paint has no request left, yet it draws and answers the callback.
    assert_eq!(frames.plan(false, false), FrameDecision::Draw);
}

/// Without a wanted callback a deferred output gains nothing: an idle output stays idle.
#[test]
fn deferred_output_without_a_wanted_callback_gains_no_debt() {
    let mut frames = OutputFrames::default();
    frames.queue();
    let decision = frames.plan(false, false);
    assert_eq!(decision, FrameDecision::Idle);
    frames.keep_callback_for_vblank(decision, false);
    assert!(!frames.dirty);
}

/// The prepaint answer is opt-in, needs a presented vblank, and answers each vblank once.
#[test]
fn prepaint_answer_is_opt_in_and_once_per_vblank() {
    assert!(!prepaint_answer(false, true, Some(7), None));
    assert!(!prepaint_answer(true, false, Some(7), None));
    assert!(prepaint_answer(true, true, Some(7), None));
    assert!(!prepaint_answer(true, true, Some(7), Some(7)));
    assert!(prepaint_answer(true, true, Some(8), Some(7)));
    // A missing sequence cannot name a repeat: the vblank event itself is the boundary.
    assert!(prepaint_answer(true, true, None, Some(7)));
}

/// Only the exact value `1` turns the prepaint flag on.
#[test]
fn prepaint_flag_only_accepts_one() {
    assert!(prepaint_flag_from_env(Some("1")));
    assert!(!prepaint_flag_from_env(Some("0")));
    assert!(!prepaint_flag_from_env(Some("true")));
    assert!(!prepaint_flag_from_env(None));
}

/// A stall recovery fences the generation and clears the flip tag. A late vblank of the stalled
/// flip, even one that reports completion, cannot present the repaint queued afterwards.
#[test]
fn stalled_flip_vblank_after_recovery_cannot_present_the_repaint() {
    let mut frames = OutputFrames::default();
    frames.queue();
    // Recovery: the flip tag is cleared with the stalled flip, and the repaint is queued again
    // under the new generation (5); the old flip was tagged 4.
    let mut stalled = one_flip(4);
    frames.park(&mut stalled);
    frames.wake(&mut stalled);
    frames.queue();
    let mut flips = one_flip(5);
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 4, VblankSubmission::Completed),
        VblankDisposition::Ignored
    );
    assert!(frames.queued);
    assert_eq!(flips.oldest().map(|slot| slot.generation), Some(5));
    assert_eq!(
        apply_vblank(&mut frames, &mut flips, 5, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
}
