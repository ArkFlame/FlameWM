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
mod tests {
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

    /// Depth 2: two flips in flight retire oldest first. `queued` clears only with the second vblank,
    /// and a vblank for the newer flip while the older one is still ahead of it is not stale.
    #[test]
    fn two_flips_in_flight_retire_in_order() {
        let base = Instant::now();
        let mut frames = OutputFrames::default();
        let mut flips = FlipFifo::default();
        frames.queue();
        flips.push(4, base);
        frames.queue();
        flips.push(4, base + std::time::Duration::from_millis(16));
        assert_eq!(flips.len(), 2);
        assert_eq!(
            apply_vblank(&mut frames, &mut flips, 4, VblankSubmission::Completed),
            VblankDisposition::Presented
        );
        assert!(frames.queued, "the second flip is still in flight");
        assert_eq!(flips.len(), 1);
        assert_eq!(
            flips.oldest().map(|slot| slot.queued_at),
            Some(base + std::time::Duration::from_millis(16))
        );
        assert_eq!(
            apply_vblank(&mut frames, &mut flips, 4, VblankSubmission::Completed),
            VblankDisposition::Presented
        );
        assert!(!frames.queued);
        assert_eq!(flips.len(), 0);
    }

    /// Depth 2: a vblank whose generation is not the oldest entry's is stale and changes nothing.
    #[test]
    fn stale_generation_is_judged_against_the_oldest_flip() {
        let mut frames = OutputFrames::default();
        let mut flips = FlipFifo::default();
        frames.queue();
        flips.push(4, Instant::now());
        frames.queue();
        flips.push(5, Instant::now());
        assert_eq!(
            apply_vblank(&mut frames, &mut flips, 5, VblankSubmission::Completed),
            VblankDisposition::Ignored
        );
        assert_eq!(flips.len(), 2);
        assert!(frames.queued);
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
}

/// Wake invariant over the pure per-output frame state. After every transition, an output that owes
/// work must have a way to be painted: a queued flip that is tagged so its vblank re-plans it, a
/// runnable decision, or an armed bounded retry. An idle output must arm nothing.
#[cfg(test)]
mod wake_invariant_tests {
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
}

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
mod callback_before_wait_tests {
    use super::{callback_before_wait_due, callback_before_wait_flag_from_env};

    #[test]
    fn only_the_exact_value_zero_disables_the_flag() {
        assert!(callback_before_wait_flag_from_env(Some("1")));
        assert!(callback_before_wait_flag_from_env(None));
        assert!(!callback_before_wait_flag_from_env(Some("0")));
        assert!(callback_before_wait_flag_from_env(Some("true")));
        assert!(callback_before_wait_flag_from_env(Some("")));
    }

    #[test]
    fn disabled_flag_never_answers_early() {
        assert!(!callback_before_wait_due(false, true, false, true));
    }

    #[test]
    fn answers_only_when_the_wait_would_block_and_a_callback_is_owed() {
        assert!(callback_before_wait_due(true, true, false, true));
        assert!(!callback_before_wait_due(true, false, false, true));
        assert!(!callback_before_wait_due(true, true, false, false));
    }

    #[test]
    fn a_sequence_already_answered_is_not_answered_again() {
        assert!(!callback_before_wait_due(true, true, true, true));
    }
}

#[cfg(test)]
mod scene_owed_tests {
    use super::scene_owed_to_output;
    use crate::state::redraw::{SceneDamage, merge_scene_damage};

    const LEFT: (i32, i32, i32, i32) = (0, 0, 1920, 1080);
    const RIGHT: (i32, i32, i32, i32) = (1920, 0, 1920, 1080);

    #[test]
    fn a_split_scene_change_owes_only_the_outputs_its_rects_touch() {
        let left = SceneDamage::Rect((100, 100, 200, 40));
        let both = Some(merge_scene_damage(
            Some(left),
            SceneDamage::Rect((2000, 100, 200, 40)),
        ));
        assert!(scene_owed_to_output(true, both, LEFT));
        assert!(scene_owed_to_output(true, both, RIGHT));
        let left_only = Some(merge_scene_damage(
            Some(left),
            SceneDamage::Rect((500, 500, 100, 100)),
        ));
        assert!(scene_owed_to_output(true, left_only, LEFT));
        assert!(!scene_owed_to_output(true, left_only, RIGHT));
    }

    #[test]
    fn a_local_scene_change_owes_only_the_output_it_touches() {
        let hover = Some(SceneDamage::Rect((100, 100, 200, 40)));
        assert!(scene_owed_to_output(true, hover, LEFT));
        assert!(!scene_owed_to_output(true, hover, RIGHT));
    }

    #[test]
    fn unscoped_or_unknown_damage_keeps_every_output_owed() {
        assert!(scene_owed_to_output(true, Some(SceneDamage::Full), RIGHT));
        assert!(scene_owed_to_output(true, None, RIGHT));
    }

    #[test]
    fn a_clean_scene_owes_no_output_at_all() {
        let hover = Some(SceneDamage::Rect((100, 100, 200, 40)));
        assert!(!scene_owed_to_output(false, hover, LEFT));
        assert!(!scene_owed_to_output(false, None, RIGHT));
    }
}
