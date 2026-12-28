use super::*;
use std::time::Instant;

/// What the tty backend should do with one output on the next loop turn.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDecision {
    /// Nothing changed: no paint, and no timer that would paint later.
    Idle,
    /// Paint now.
    Draw,
    /// Only a client frame callback is owed: nothing is dirty, so no render and no queue. The
    /// callback is answered without touching the GPU or KMS.
    CallbackOnly,
    /// A frame is already in flight. The request is kept, and the vblank that clears `queued`
    /// plans this output again, so a request made while queued is deferred, never lost.
    Deferred,
}

/// Frame scheduling rules of the tty backend.
///
/// Free of GPU, loop and session state so the rules are testable on a machine without DRM:
/// * paused wins over everything — a paused session paints nothing at all;
/// * a queued frame defers the request to its vblank;
/// * a dirty output paints; an output owing only a frame callback is answered with
///   [`FrameDecision::CallbackOnly`], which renders and queues nothing;
/// * otherwise nothing happens, so an idle compositor issues zero paints and needs no periodic timer.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn plan_frame(queued: bool, dirty: bool, has_callback: bool, paused: bool) -> FrameDecision {
    if paused {
        return FrameDecision::Idle;
    }
    match (queued, dirty, has_callback) {
        // A frame in flight owns the output; its vblank replans the request.
        (true, true, _) | (true, false, true) => FrameDecision::Deferred,
        (true, false, false) => FrameDecision::Idle,
        (false, true, _) => FrameDecision::Draw,
        (false, false, true) => FrameDecision::CallbackOnly,
        (false, false, false) => FrameDecision::Idle,
    }
}

/// Present-not-before guard, ported from `.vendor/kwin-master/src/core/renderloop.cpp:37-48`
/// `RenderLoopPrivate::scheduleNextRepaint`: once a frame is scheduled for `target`, a reschedule
/// at or after that instant would present later and is ignored; an earlier hint may pull it in.
/// `FlameWM` already defers a request made while `queued` to the owning vblank; this is the same rule
/// for callers that carry an explicit target instant.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn present_not_before(target: Option<Instant>, proposed: Instant) -> Instant {
    match target {
        Some(target) if proposed >= target => target,
        _ => proposed,
    }
}

/// Plans one output while keeping its target vblank under jitter. `plan_frame` still owns the
/// dirty/callback/queued rule; the guard only decides whether the proposed target replaces the
/// existing one. A late reschedule returns the unchanged target with the unchanged decision.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn plan_frame_not_before(
    queued: bool,
    dirty: bool,
    has_callback: bool,
    paused: bool,
    target: Option<Instant>,
    proposed: Instant,
) -> (FrameDecision, Option<Instant>) {
    let decision = plan_frame(queued, dirty, has_callback, paused);
    let kept = if target.is_some_and(|target| proposed >= target) {
        target
    } else {
        Some(proposed)
    };
    (decision, kept)
}

/// How a paint obtains its scene elements (everything except the cursor).
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneBuild {
    /// Rebuild the window, decoration and desktop elements and recapture the backdrop.
    Full,
    /// Keep the cached elements; only the cursor elements change.
    CursorOnly,
}

/// Cursor-only paints need a cached scene and no scene change since it was built.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn scene_build(cached: bool, scene_dirty: bool) -> SceneBuild {
    if cached && !scene_dirty {
        SceneBuild::CursorOnly
    } else {
        SceneBuild::Full
    }
}

/// Whether a paint pass should arm the bounded retry timer.
///
/// Only a real sync or buffer error does. An empty frame or a clean output must never arm a timer:
/// that is what keeps an idle compositor at zero periodic paints.
#[allow(dead_code)] // kept for the next stage; no live caller yet
pub fn arm_retry(needs_retry: bool, dirty: bool, paused: bool) -> bool {
    needs_retry && !dirty && !paused
}

/// Whether one paint pass owes the bounded retry timer.
///
/// A real sync or buffer failure arms it even when the output is still dirty and no fence time has
/// been charged yet (`sync_waited_ms == 0`): `needs_retry` is the debt itself, so the bounded
/// retry must be owed at zero attempts. An output whose GPU fence did not signal
/// ([`OutputFrames::defer_sync`], recognised by `sync_waited_ms > 0`) owes it too, because a
/// deferred output stays dirty and the bounded retry pass is the only thing that paints it again.
/// Never while paused, and the caller still caps the number of attempts.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn retry_owed(needs_retry: bool, _dirty: bool, sync_waited_ms: u128, paused: bool) -> bool {
    if paused {
        return false;
    }
    sync_waited_ms > 0 || needs_retry
}

/// Retry counterpart of [`plan_frame_not_before`]: the debt is unchanged, and a reschedule at or
/// after the owed target cannot move it out. Callers still cap the retry attempts.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn retry_owed_not_before(
    needs_retry: bool,
    dirty: bool,
    sync_waited_ms: u128,
    paused: bool,
    target: Option<Instant>,
    proposed: Instant,
) -> (bool, Option<Instant>) {
    let owed = retry_owed(needs_retry, dirty, sync_waited_ms, paused);
    (owed, Some(present_not_before(target, proposed)))
}

/// The retry timer's deadline, armed only when a retry is actually owed.
///
/// [`retry_owed_not_before`] keeps returning the target even when nothing is owed (so a late hint
/// cannot move it). A caller that armed a timer on that `Some(target)` would wake an idle output for
/// nothing. This is the event-driven form: `None` unless the debt is owed.
#[allow(dead_code)] // kept for the next stage; no live caller yet
pub fn retry_deadline(owed: bool, target: Option<Instant>) -> Option<Instant> {
    if owed { target } else { None }
}

/// Longest a single paint may block on a GPU fence before the output is deferred instead.
///
/// Smithay returns `RenderFrameResult::needs_sync` when KMS cannot wait for the render itself (no
/// explicit fencing, or a fence that cannot be handed to KMS). The documented contract is that the
/// caller synchronizes before rendering/submitting again; a wait longer than this means the GPU is not
/// going to finish for us, so the compositor must stop blocking the loop.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub const SYNC_WAIT_BUDGET: Duration = Duration::from_millis(250);

/// [`SYNC_WAIT_BUDGET`] in milliseconds, for the pure decision function.
#[allow(dead_code)] // kept for the next stage; no live caller yet
pub const SYNC_WAIT_BUDGET_MS: u128 = SYNC_WAIT_BUDGET.as_millis();

/// Cumulative fence waiting after which an output is treated as wedged and left to the retry bound.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub const SYNC_WAIT_LIMIT_MS: u128 = 750;

/// What the tty backend does about the GPU fence of a frame whose render returned `needs_sync`.
///
/// There is no third option on purpose: *never* render again without either having waited for the
/// fence or having deferred this output. Rendering over an unfinished buffer is what produces the
/// repeated buffer/IO errors and finally a wedged pipeline.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncWait {
    /// Nothing outstanding or the fence signaled: the frame may be queued and the next render may run.
    Wait,
    /// The fence did not signal inside the budget. Do not queue over it: leave the output pending and
    /// let a bounded retry re-plan it instead of blocking the compositor thread.
    Defer,
    /// The fence is past the cumulative limit: the pipeline is wedged. Mark the output and move on to
    /// the other outputs; the bounded retry counter is what finally stops the attempts.
    Fail,
}

/// Decides what to do with a fence that has already been waited on for `waited_ms` (cumulative for one
/// output, so repeated deferrals reach [`SyncWait::Fail`] instead of waiting forever).
///
/// Pure on purpose: the whole sync contract is then testable on a machine without a GPU.
#[allow(dead_code)] // kept for the next stage; no live caller yet
pub fn sync_wait_decision(needs_sync: bool, waited_ms: u128) -> SyncWait {
    sync_wait_decision_with_budget(needs_sync, waited_ms, SYNC_WAIT_BUDGET_MS)
}

/// Same decision with a caller-supplied budget, so a bounded render-time estimate can feed the
/// existing fence bands without changing their meaning. The wedged threshold stays fixed.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn sync_wait_decision_with_budget(
    needs_sync: bool,
    waited_ms: u128,
    budget_ms: u128,
) -> SyncWait {
    if !needs_sync {
        // Nothing to synchronize with: this is the only case where queueing straight away is correct.
        return SyncWait::Wait;
    }
    if waited_ms < budget_ms {
        SyncWait::Wait
    } else if waited_ms < SYNC_WAIT_LIMIT_MS {
        SyncWait::Defer
    } else {
        SyncWait::Fail
    }
}

/// Smallest bounded render-time journal, from `.vendor/kwin-master/src/core/renderloop.cpp:61,182-187`
/// and `renderloop_p.h:50`: average the last eight measured paints, add a quarter-vblank safety
/// margin, clamp to `[2ms, 2 * vblank]`, and allow the low-power compensation of `renderloop.cpp:76-80`.
/// A fixed sliding average (not a per-frame jump) is what keeps the budget from oscillating.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub const RENDER_JOURNAL_CAP: usize = 8;
/// Sub-millisecond timings are unpredictable, so `KWin`'s 2 ms minimum is kept here too.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub const MIN_RENDER_ESTIMATE: Duration = Duration::from_millis(2);

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderTimeJournal {
    samples: [Duration; RENDER_JOURNAL_CAP],
    len: usize,
    next: usize,
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl Default for RenderTimeJournal {
    fn default() -> Self {
        Self {
            samples: [Duration::ZERO; RENDER_JOURNAL_CAP],
            len: 0,
            next: 0,
        }
    }
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl RenderTimeJournal {
    /// Records one completed paint; the caller supplies the measured render time.
    pub fn add(&mut self, sample: Duration) {
        self.samples[self.next] = sample.max(MIN_RENDER_ESTIMATE);
        self.next = (self.next + 1) % RENDER_JOURNAL_CAP;
        self.len = self.len.min(RENDER_JOURNAL_CAP - 1) + 1;
    }

    /// Bounded estimate, or `None` before the first sample so callers keep the fixed budget.
    #[must_use]
    pub fn estimate(&self, vblank: Duration, low_power: bool) -> Option<Duration> {
        if self.len == 0 {
            return None;
        }
        let total = self
            .samples
            .iter()
            .take(self.len)
            .fold(Duration::ZERO, |sum, sample| sum.saturating_add(*sample));
        let average = total / self.len as u32;
        let cap = vblank.saturating_mul(2);
        let mut estimate = average
            .saturating_add(vblank / 4)
            // `max` then `min` never panics when a caller passes a sub-millisecond vblank.
            .max(MIN_RENDER_ESTIMATE)
            .min(cap);
        if low_power {
            // Saturating: a sub-microsecond cap leaves the estimate unchanged instead of
            // underflowing (the old guard had to special-case it).
            estimate = estimate.max(cap.saturating_sub(Duration::from_micros(1)));
        }
        Some(estimate)
    }
}

/// Turns an estimate into the fence budget: never above the pinned [`SYNC_WAIT_BUDGET`], never
/// below the 2 ms floor, and the unchanged budget while the journal is empty.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn sync_wait_budget(estimate: Option<Duration>) -> Duration {
    match estimate {
        Some(value) if value < MIN_RENDER_ESTIMATE => MIN_RENDER_ESTIMATE,
        Some(value) if value > SYNC_WAIT_BUDGET => SYNC_WAIT_BUDGET,
        Some(value) => value,
        None => SYNC_WAIT_BUDGET,
    }
}

/// Whether a connector scan that created `outputs` outputs must fail startup.
///
/// Never for a partial scan: one connector that cannot be set up is skipped and the session runs on
/// the others, exactly like anvil. Only a scan that left zero outputs behind is fatal.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn scan_failed(outputs: usize) -> bool {
    outputs == 0
}

/// What one seat GPU can drive, as seen by the tty backend's startup probe.
///
/// Plain data on purpose: the choice between several cards is then testable without a GPU.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuProbe {
    /// This card has a connected internal panel (eDP, LVDS, DSI, DPI).
    pub internal: bool,
    /// This card has at least one connected connector, internal or external.
    pub connected: bool,
}

/// Picks the GPU to drive from the cards that opened, in probe order.
///
/// The first card with a connected internal panel wins, else the first with any connected
/// connector, else the first card that opened at all. That last case is deliberate: a machine whose
/// only card reports nothing connected still gets an attempt, and the connector scan is what
/// reports `stage=outputs status=fail detail=no_connector` — a clearer failure than "no GPU".
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn pick_gpu(probes: &[GpuProbe]) -> Option<usize> {
    // One pass: the first internal panel wins, otherwise the first connected card, otherwise the
    // first card that opened at all. The previous form scanned the slice twice.
    let mut first_connected = None;
    for (index, probe) in probes.iter().enumerate() {
        if probe.internal {
            return Some(index);
        }
        if probe.connected && first_connected.is_none() {
            first_connected = Some(index);
        }
    }
    first_connected.or((!probes.is_empty()).then_some(0))
}

/// Per-output frame scheduling state. The tty backend keeps one of these per connector; the
/// transitions live here so `plan_frame` is exercised without a GPU. `dirty` is deliberately
/// public: a request that arrives while `queued` survives as `dirty` until the vblank re-plans.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputFrames {
    /// A frame is queued and waiting for its vblank.
    pub queued: bool,
    /// This output has to be painted (scene changed, or its state was reset).
    pub dirty: bool,
    /// The last pass failed in a way a bounded retry can recover from.
    pub needs_retry: bool,
    /// Cumulative milliseconds this output has spent blocking on a GPU fence since it last queued a
    /// frame. It is what turns "deferred" into "wedged" after repeated passes, and it is why the wait
    /// never has to be unbounded.
    pub sync_waited_ms: u128,
    /// Per-output render-time samples; one output's slow paints cannot tighten another's fence
    /// budget. Empty means the fixed [`SYNC_WAIT_BUDGET`] stays in force.
    pub render_times: RenderTimeJournal,
    /// The vblank sequence already answered by the opt-in prepaint callback path. `None` until
    /// that path runs; kept per output so one vblank answers each surface at most once.
    pub prepaint_vblank: Option<u32>,
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl OutputFrames {
    /// What to do right now.
    pub fn plan(&self, has_callback: bool, paused: bool) -> FrameDecision {
        plan_frame(self.queued, self.dirty, has_callback, paused)
    }

    /// A frame went to the kernel: nothing is stale any more.
    pub fn queue(&mut self) {
        self.queued = true;
        self.dirty = false;
        self.needs_retry = false;
        self.sync_waited_ms = 0;
    }

    /// The renderer drew nothing: no vblank follows for this pass, so it adds no flip to the FIFO. Flips
    /// already in flight are not abandoned, so `queued` follows the FIFO exactly as `defer_sync` does: it
    /// stays set while any of them is still owed. At depth 1 that FIFO is empty whenever a draw is
    /// planned, so `queued` is false, as before. An idle output with nothing in flight arms no timer
    /// (`empty(false, ..)`).
    pub fn empty(&mut self, needs_sync: bool, flips: &FlipFifo) {
        self.queued = !flips.is_empty();
        self.dirty = false;
        self.needs_retry = needs_sync;
        self.sync_waited_ms = 0;
    }

    /// The frame failed; a bounded retry is owed.
    pub fn fail(&mut self) {
        self.needs_retry = true;
    }

    /// The GPU fence of this pass did not signal: record the time already spent waiting, keep the
    /// output pending (so a bounded retry re-plans it) and ask for that retry.
    ///
    /// The frame is *not* queued: submitting a buffer the GPU is still writing is what corrupts the
    /// scanout and produces the repeated buffer/IO errors. Flips already in flight are not abandoned
    /// by this pass, so `queued` follows the FIFO: it stays set while any of them is still owed.
    pub fn defer_sync(&mut self, waited_ms: u128, flips: &FlipFifo) {
        self.sync_waited_ms = self.sync_waited_ms.saturating_add(waited_ms);
        self.queued = !flips.is_empty();
        self.dirty = true;
        self.needs_retry = true;
    }

    /// A client callback asked for a frame while this output's flip was in flight. The request itself
    /// is consumed by `take_redraw` in the pass that sees it, so the vblank that clears `queued` would
    /// plan with nothing left to answer. Marking the output dirty keeps the owed answer: the vblank
    /// draws it, and the draw answers the callback. A plan that is not `Deferred` is left alone.
    pub fn keep_callback_for_vblank(&mut self, decision: FrameDecision, callback_wanted: bool) {
        if decision == FrameDecision::Deferred && callback_wanted {
            self.dirty = true;
        }
    }

    /// The vblank that presented the oldest in-flight flip arrived. The oldest entry retires; the
    /// output stops being queued only once no flip is left in flight. At depth 1 that is every vblank.
    pub fn presented(&mut self, flips: &mut FlipFifo) {
        flips.pop_oldest();
        if flips.is_empty() {
            self.queued = false;
        }
    }

    /// Everything stopped (pause, device loss): every flip in flight is abandoned with the FIFO, so
    /// the flag and the FIFO are both empty and nothing is owed.
    pub fn park(&mut self, flips: &mut FlipFifo) {
        flips.clear();
        self.queued = false;
        self.dirty = false;
        self.needs_retry = false;
        self.sync_waited_ms = 0;
    }

    /// Coming back from a session pause or a reset: scanout was reset, so this output is stale and has to
    /// be painted in full. Every flip in flight is abandoned with the FIFO, matching the flag.
    /// Only true reset sites use this (device reset, kept-fd resume, mode change, stall recovery).
    pub fn wake(&mut self, flips: &mut FlipFifo) {
        flips.clear();
        self.wake_keep_flips(flips);
    }

    /// Repaint owed without abandoning the flips already in the kernel. The FIFO is left alone, so a late
    /// vblank of an in-flight flip still presents it. `queued` follows the FIFO, as `empty` and
    /// `defer_sync` do: while a flip is in flight the repaint waits for its vblank instead of queueing a
    /// second commit behind it. Fence, empty-frame and refused-draw paths use this: none of them resets scanout.
    pub fn wake_keep_flips(&mut self, flips: &FlipFifo) {
        self.queued = !flips.is_empty();
        self.dirty = true;
        self.needs_retry = false;
        self.sync_waited_ms = 0;
    }

    /// Prepaint answer (off by default; `FLAMEWM_PREPAINT_CALLBACK=1` enables it): whether this vblank
    /// should answer the output's owed frame callbacks before the paint, so a callback-driven client
    /// can commit in time for the next vblank. At most one answer per vblank: the sequence that was
    /// answered is remembered.
    pub fn prepaint_due(&mut self, presented: bool, sequence: Option<u32>) -> bool {
        let due = prepaint_answer(
            prepaint_callback_enabled(),
            presented,
            sequence,
            self.prepaint_vblank,
        );
        if due && sequence.is_some() {
            self.prepaint_vblank = sequence;
        }
        due
    }
}

/// Gate for answering frame callbacks at the vblank before the paint. Off by default (v0.2.47
/// behaviour); `FLAMEWM_PREPAINT_CALLBACK=1` turns it on; read once. Unset or any other value keeps it off.
fn prepaint_callback_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        prepaint_flag_from_env(std::env::var("FLAMEWM_PREPAINT_CALLBACK").ok().as_deref())
    })
}

/// Pure parse of the flag value: only the exact value `1` enables it, matching v0.2.47. Default
/// stays off so the default pacing path is unchanged from the release.
fn prepaint_flag_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Whether the opt-in prepaint path may answer this vblank: the flag is on, the vblank presented a
/// frame, and this vblank sequence was not answered already. A missing sequence cannot name a
/// repeat, so it is answered; the caller runs once per vblank event.
fn prepaint_answer(
    enabled: bool,
    presented: bool,
    sequence: Option<u32>,
    answered: Option<u32>,
) -> bool {
    enabled && presented && (sequence.is_none() || sequence != answered)
}

/// Gate for answering frame callbacks before the draw pass enters a blocking legacy fence wait. On by
/// default (V19, commit c1b225164). `FLAMEWM_CALLBACK_BEFORE_WAIT=0` disables it; read once. Unset or
/// any other value keeps it on.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn callback_before_wait_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        callback_before_wait_flag_from_env(
            std::env::var("FLAMEWM_CALLBACK_BEFORE_WAIT")
                .ok()
                .as_deref(),
        )
    })
}

/// Pure parse of the flag value: on by default (V19, `KWin` and COSMIC answer a frame before the GPU
/// finishes it, so the client's next frame overlaps the wait); only the exact value `0` disables it.
fn callback_before_wait_flag_from_env(value: Option<&str>) -> bool {
    value != Some("0")
}

/// Whether the draw pass answers this output's owed frame callbacks before its legacy fence wait.
/// It does only when the flag is on, the wait would block, the output owes a callback, and this
/// vblank sequence was not answered yet (by the prepaint path or an earlier pass). The caller
/// passes `answered_this_sequence = false` when no sequence is known, so the answer is then left
/// to the callback-consuming sends, which never send the same callback twice.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn callback_before_wait_due(
    enabled: bool,
    would_block: bool,
    answered_this_sequence: bool,
    owed: bool,
) -> bool {
    enabled && would_block && !answered_this_sequence && owed
}

/// Most flips a surface can have in flight at once. One, as in `KWin`: `drm_commit_thread.cpp` never
/// commits while a previous commit still awaits its pageflip, because a second atomic page-flip on the
/// same CRTC fails with EBUSY. A deeper FIFO only lets the paint path queue behind a pending flip.
pub const FLIP_FIFO_DEPTH: usize = 1;

/// One flip handed to the kernel: the surface generation that queued it and when.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipSlot {
    pub generation: u64,
    pub queued_at: Instant,
}

/// In-flight flips of one surface, oldest first. Depth 1 holds exactly the single flip the old pair of
/// slots held. A push onto a full FIFO replaces the newest entry, which is what the single slot did.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlipFifo {
    slots: [Option<FlipSlot>; FLIP_FIFO_DEPTH],
    len: usize,
}

#[cfg_attr(not(feature = "drm"), allow(dead_code))]
impl FlipFifo {
    /// A flip went to the kernel.
    pub fn push(&mut self, generation: u64, queued_at: Instant) {
        if self.len == FLIP_FIFO_DEPTH {
            self.len -= 1;
        }
        self.slots[self.len] = Some(FlipSlot {
            generation,
            queued_at,
        });
        self.len += 1;
    }

    /// The oldest flip in flight, the one the next vblank answers.
    pub fn oldest(&self) -> Option<FlipSlot> {
        if self.len == 0 { None } else { self.slots[0] }
    }

    /// The oldest flip retires (its vblank presented it).
    pub fn pop_oldest(&mut self) -> Option<FlipSlot> {
        let first = self.oldest()?;
        // Shift only the live entries; the slots past `len` are already `None`.
        self.slots.copy_within(1..self.len, 0);
        self.slots[self.len - 1] = None;
        self.len -= 1;
        Some(first)
    }

    /// Nothing is in flight.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of flips in flight.
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    pub fn len(&self) -> usize {
        self.len
    }

    /// Everything stopped, reset, or failed: no flip is in flight.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// What `DrmCompositor::frame_submitted` answered on a vblank. Only `Completed` is evidence that our
/// queued flip reached the panel; `None` and `Err` are not.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VblankSubmission {
    None,
    Completed,
    Failed,
}

/// What the vblank may change: a completed flip is retired, a submission failure fences the surface,
/// and an unsubmitted vblank leaves the in-flight flip (and its watchdog) alone.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VblankDisposition {
    Ignored,
    Presented,
    Failed,
}

/// The generation counter is bumped when surfaces are rebuilt or a flip fails. `wrapping_add` keeps a
/// long-running session well-defined after `u64::MAX` rebuilds.
pub fn next_generation(generation: u64) -> u64 {
    generation.wrapping_add(1)
}

/// A timer carries the CRTC and generation of the surface that armed it. It may act only while both
/// still match: a disconnected/reconnected CRTC or a fenced generation must ignore the old timer.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn timer_generation_matches(timer: (u32, u64), crtc: u32, generation: u64) -> bool {
    timer == (crtc, generation)
}

/// Applies one vblank to the pure frame state. A flip is attributed to a surface only when the generation
/// of the oldest in-flight flip still matches: a late vblank of an old surface cannot present the current
/// one. Flips retire in queue order, so the vblank answers the oldest entry.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub fn apply_vblank(
    frames: &mut OutputFrames,
    flips: &mut FlipFifo,
    generation: u64,
    submission: VblankSubmission,
) -> VblankDisposition {
    let matched = flips
        .oldest()
        .is_some_and(|slot| slot.generation == generation);
    match submission {
        VblankSubmission::Failed if !matched => VblankDisposition::Ignored,
        VblankSubmission::Failed => {
            frames.park(flips);
            frames.wake(flips);
            VblankDisposition::Failed
        }
        VblankSubmission::None | VblankSubmission::Completed if !matched => {
            VblankDisposition::Ignored
        }
        VblankSubmission::None => VblankDisposition::Ignored,
        VblankSubmission::Completed => {
            frames.presented(flips);
            VblankDisposition::Presented
        }
    }
}

/// What the nested winit path should do with one host frame opportunity.
///
/// The tty backend already decides zero-frame versus paint through [`FrameDecision`]. The nested
/// path had the same rule spelled out as an inline condition in `render_frame`; keeping the rule
/// here makes it testable without a window system and gives both backends one typed facade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NestedFrame {
    /// No pixels are owed: do not bind, draw, submit or send frame callbacks.
    Idle,
    /// Paint this frame.
    Paint,
}

/// The nested frame gate, pure on its four inputs.
///
/// A scene change, a pending dump, a locked output or a compositor-drawn client cursor all owe a
/// frame. With none of them and a host-drawn pointer, pointer motion needs no paint at all, so the
/// opportunity is spent without touching the backend. This is the same rule `render_frame` applied
/// inline; expressing it as data is step 1 of the damage-tracking design and does not change what
/// any frame draws.
pub const fn nested_frame(
    scene_dirty: bool,
    dump_pending: bool,
    locked: bool,
    host_draws_pointer: bool,
    frame_owed: bool,
) -> NestedFrame {
    // A frame-only commit owes its client a frame callback. Only a paint sends callbacks, so that
    // debt paints even when the host draws the pointer and no pixels changed.
    if scene_dirty || dump_pending || locked || frame_owed || !host_draws_pointer {
        NestedFrame::Paint
    } else {
        NestedFrame::Idle
    }
}

#[cfg(test)]
mod tests;

/// Wake invariant over the pure per-output frame state. After every transition, an output that owes
/// work must have a way to be painted: a queued flip that is tagged so its vblank re-plans it, a
/// runnable decision, or an armed bounded retry. An idle output must arm nothing.
#[cfg(test)]
mod wake_invariant_tests;

/// Whether one output must be drawn for the scene part of this paint. A scene paint that took the flag
/// with a bounded [`SceneDamage::Rect`] owes nothing to an output the rect cannot reach; a clean flag,
/// an unscoped (`Full`) change or an unknown record keeps every output owed, so no change is ever lost.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn scene_owed_to_output(
    scene_dirty: bool,
    damage: Option<super::redraw::SceneDamage>,
    output: super::redraw::SceneRect,
) -> bool {
    scene_dirty && !super::redraw::scene_damage_skips(damage, output)
}

#[cfg(test)]
mod callback_before_wait_tests;

#[cfg(test)]
mod scene_owed_tests;
