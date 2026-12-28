use super::*;

/// Number of transitions explored from the idle state. 18 ops at depth 4 is 104,976 sequences.
const SEQUENCE_DEPTH: usize = 4;
/// Fence wait charged by `DeferSync`; any value below the budget keeps the deferral bounded.
const SYNC_WAITED_MS: u128 = 1;

#[derive(Clone, Copy, Debug)]
enum Op {
    /// Client scene change: the output has to paint.
    Request,
    /// Client frame callback is owed.
    Callback,
    /// A pass planned `Deferred` and keeps the owed callback for the vblank.
    Keep,
    /// A pass planned `CallbackOnly` and answered it.
    Answer,
    /// A pass planned `Draw` and queued a flip.
    Queue,
    /// A pass planned `Draw` and drew nothing, with no fence pending.
    EmptyIdle,
    /// A pass planned `Draw` and drew nothing, with a fence still pending.
    EmptySync,
    /// A pass planned `Draw` and blocked on a fence (deferred, not queued).
    DeferSync,
    /// A failure outside any flip.
    Fail,
    /// Session resume: a true reset, the in-flight flips are abandoned.
    Wake,
    /// A fence, empty or refused pass: repaint owed, in-flight flips kept.
    WakeKeep,
    /// Pause or device loss.
    Park,
    /// Vblank of the in-flight flip reports completion.
    VblankCompleted,
    /// Vblank of the in-flight flip reports no submission.
    VblankNone,
    /// Late vblank of an older generation reports completion.
    VblankStaleCompleted,
    /// Vblank of the in-flight flip reports a submission failure.
    VblankFailed,
    /// Late vblank of an older generation reports a failure.
    VblankStaleFailed,
    /// The bounded retry timer fires. Modelled as an empty pass that answers the retry debt.
    RetryTick,
}

const OPS: [Op; 18] = [
    Op::Request,
    Op::Callback,
    Op::Keep,
    Op::Answer,
    Op::Queue,
    Op::EmptyIdle,
    Op::EmptySync,
    Op::DeferSync,
    Op::Fail,
    Op::Wake,
    Op::WakeKeep,
    Op::Park,
    Op::VblankCompleted,
    Op::VblankNone,
    Op::VblankStaleCompleted,
    Op::VblankFailed,
    Op::VblankStaleFailed,
    Op::RetryTick,
];

#[derive(Clone, Copy, Debug)]
struct Model {
    frames: OutputFrames,
    base: Instant,
    flips: FlipFifo,
    generation: u64,
    callback: bool,
}

impl Model {
    fn new() -> Self {
        Self {
            frames: OutputFrames::default(),
            base: Instant::now(),
            flips: FlipFifo::default(),
            generation: 1,
            callback: false,
        }
    }

    fn plan(&self) -> FrameDecision {
        self.frames.plan(self.callback, false)
    }
}

/// Applies one vblank and bumps the generation on failure, as the surface rebuild does.
fn vblank(m: &mut Model, tag: u64, submission: VblankSubmission) {
    let disposition = apply_vblank(&mut m.frames, &mut m.flips, tag, submission);
    if disposition == VblankDisposition::Failed {
        m.generation = next_generation(m.generation);
    }
}

fn step(mut m: Model, op: Op) -> Model {
    match op {
        Op::Request => m.frames.dirty = true,
        Op::Callback => m.callback = true,
        Op::Keep => {
            let decision = m.plan();
            m.frames.keep_callback_for_vblank(decision, m.callback);
        }
        Op::Answer => {
            if m.plan() == FrameDecision::CallbackOnly {
                m.callback = false;
            }
        }
        Op::Queue => {
            if m.plan() == FrameDecision::Draw {
                m.frames.queue();
                m.flips.push(m.generation, m.base);
                m.callback = false;
            }
        }
        Op::EmptyIdle => {
            if m.plan() == FrameDecision::Draw {
                m.frames.empty(false, &m.flips);
            }
        }
        Op::EmptySync => {
            if m.plan() == FrameDecision::Draw {
                m.frames.empty(true, &m.flips);
            }
        }
        Op::DeferSync => {
            if m.plan() == FrameDecision::Draw {
                m.frames.defer_sync(SYNC_WAITED_MS, &m.flips);
            }
        }
        Op::Fail => m.frames.fail(),
        Op::Wake => m.frames.wake(&mut m.flips),
        Op::WakeKeep => m.frames.wake_keep_flips(&m.flips),
        Op::Park => m.frames.park(&mut m.flips),
        Op::VblankCompleted => {
            let tag = m.generation;
            vblank(&mut m, tag, VblankSubmission::Completed);
        }
        Op::VblankNone => {
            let tag = m.generation;
            vblank(&mut m, tag, VblankSubmission::None);
        }
        Op::VblankStaleCompleted => {
            let tag = m.generation.wrapping_sub(1);
            vblank(&mut m, tag, VblankSubmission::Completed);
        }
        Op::VblankFailed => {
            let tag = m.generation;
            vblank(&mut m, tag, VblankSubmission::Failed);
        }
        Op::VblankStaleFailed => {
            let tag = m.generation.wrapping_sub(1);
            vblank(&mut m, tag, VblankSubmission::Failed);
        }
        Op::RetryTick => {
            if arm_retry(m.frames.needs_retry, m.frames.dirty, false) {
                m.frames.empty(false, &m.flips);
            }
        }
    }
    m
}

/// Owed work: a scene change, a callback, or a retry debt.
fn has_owed_work(m: &Model) -> bool {
    m.frames.dirty || m.callback || m.frames.needs_retry
}

/// The owed work has a path to be served without any further input.
fn can_progress(m: &Model) -> bool {
    m.plan() != FrameDecision::Idle || arm_retry(m.frames.needs_retry, m.frames.dirty, false)
}

fn orphan(why: &str, trace: &[Op], m: &Model) -> ! {
    panic!(
        "wake invariant broken: {why}; ops {trace:?}; frames {:?}; callback {}; flip {:?}",
        m.frames, m.callback, m.flips
    )
}

fn check(m: &Model, trace: &[Op]) {
    let f = m.frames;
    if f.queued {
        if m.flips.is_empty() {
            orphan("queued flip has no generation tag", trace, m);
        }
        if has_owed_work(m) {
            // The in-flight flip's vblank must leave the owed work servable.
            let mut after = *m;
            let tag = m
                .flips
                .oldest()
                .map_or(m.generation, |slot| slot.generation);
            vblank(&mut after, tag, VblankSubmission::Completed);
            if !can_progress(&after) {
                orphan("queued debt not served by its vblank", trace, m);
            }
        }
    } else if has_owed_work(m) {
        if !can_progress(m) {
            orphan(
                "owed debt with no runnable decision and no armed retry",
                trace,
                m,
            );
        }
    } else if m.plan() != FrameDecision::Idle
        || arm_retry(f.needs_retry, f.dirty, false)
        || retry_owed(f.needs_retry, f.dirty, f.sync_waited_ms, false)
    {
        orphan("no pending work but something is armed", trace, m);
    }
}

fn explore(m: &Model, depth: usize, trace: &mut Vec<Op>, visited: &mut usize) {
    check(m, trace.as_slice());
    *visited += 1;
    if depth == 0 {
        return;
    }
    for op in OPS {
        let next = step(*m, op);
        trace.push(op);
        explore(&next, depth - 1, trace, visited);
        trace.pop();
    }
}

/// Every op sequence up to `SEQUENCE_DEPTH` from the idle state keeps the wake invariant after
/// each step, including the stale-generation and request-while-queued transitions.
#[test]
fn no_transition_sequence_leaves_an_orphaned_output() {
    let mut trace = Vec::new();
    let mut visited = 0usize;
    explore(&Model::new(), SEQUENCE_DEPTH, &mut trace, &mut visited);
    assert!(visited > OPS.len().pow(SEQUENCE_DEPTH as u32));
}

/// L10: a request made while a flip is queued survives as dirty and is painted by its vblank.
#[test]
fn request_while_flip_queued_is_replanned_by_its_vblank() {
    let base = Instant::now();
    let mut f = OutputFrames::default();
    f.queue();
    f.dirty = true;
    assert_eq!(f.plan(false, false), FrameDecision::Deferred);
    let mut flips = FlipFifo::default();
    flips.push(1, base);
    assert_eq!(
        apply_vblank(&mut f, &mut flips, 1, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
    assert_eq!(f.plan(false, false), FrameDecision::Draw);
}

/// L10: a failure with no queued flip keeps the demand: the bounded retry is armed and owed.
#[test]
fn failure_without_queued_flip_keeps_retry_demand() {
    let mut f = OutputFrames::default();
    f.fail();
    assert!(arm_retry(f.needs_retry, f.dirty, false));
    assert!(retry_owed(f.needs_retry, f.dirty, f.sync_waited_ms, false));
    assert_eq!(f.plan(false, false), FrameDecision::Idle);
}

/// L10: a failure while a flip is queued still owes the retry once that flip's vblank lands.
#[test]
fn failure_while_flip_queued_keeps_retry_after_its_vblank() {
    let base = Instant::now();
    let mut f = OutputFrames::default();
    f.queue();
    f.fail();
    let mut flips = FlipFifo::default();
    flips.push(2, base);
    apply_vblank(&mut f, &mut flips, 2, VblankSubmission::Completed);
    assert!(!f.queued);
    assert!(arm_retry(f.needs_retry, f.dirty, false));
}

/// A deferred fence keeps the output dirty and owes the bounded retry; the retry tick answers an
/// empty pass, after which nothing is armed.
#[test]
fn deferred_fence_is_served_by_the_retry_then_goes_idle() {
    let mut f = OutputFrames {
        dirty: true,
        ..OutputFrames::default()
    };
    f.defer_sync(SYNC_WAITED_MS, &FlipFifo::default());
    assert_eq!(f.plan(false, false), FrameDecision::Draw);
    assert!(retry_owed(f.needs_retry, f.dirty, f.sync_waited_ms, false));
    f.empty(false, &FlipFifo::default());
    assert_eq!(f.plan(false, false), FrameDecision::Idle);
    assert_eq!(
        retry_deadline(
            retry_owed(f.needs_retry, f.dirty, f.sync_waited_ms, false),
            Some(Instant::now())
        ),
        None
    );
}

/// An empty pass while an older flip is still in flight keeps `queued` set until that flip's vblank
/// retires it, so the output is not planned as idle over a flip the kernel still owes.
#[test]
fn empty_pass_keeps_queued_while_a_flip_is_in_flight() {
    let mut frames = OutputFrames::default();
    let mut flips = FlipFifo::default();
    flips.push(1, Instant::now());
    frames.dirty = true;
    frames.empty(false, &flips);
    assert!(frames.queued);
    assert!(!frames.dirty);
    frames.presented(&mut flips);
    assert!(!frames.queued);
}

/// L15: once the last frame is presented there is no pending work, so the output is Idle and
/// arms no retry and no deadline.
#[test]
fn no_pending_work_after_final_frame_is_idle() {
    let base = Instant::now();
    let mut f = OutputFrames {
        dirty: true,
        ..OutputFrames::default()
    };
    assert_eq!(f.plan(false, false), FrameDecision::Draw);
    f.queue();
    let mut flips = FlipFifo::default();
    flips.push(3, base);
    assert_eq!(
        apply_vblank(&mut f, &mut flips, 3, VblankSubmission::Completed),
        VblankDisposition::Presented
    );
    assert!(!f.queued && !f.dirty && !f.needs_retry);
    assert_eq!(f.plan(false, false), FrameDecision::Idle);
    assert!(!arm_retry(f.needs_retry, f.dirty, false));
    let owed = retry_owed(f.needs_retry, f.dirty, f.sync_waited_ms, false);
    assert!(!owed);
    assert_eq!(retry_deadline(owed, Some(base)), None);
}
