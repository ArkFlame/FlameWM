//! Commit-path errno policy for `DrmCompositor::queue_frame` failures. Pure: the caller extracts the
//! errno and whether the frame carried an in-fence, then acts on the returned [`CommitAction`].
//!
//! * `EACCES`: this process is not DRM master (VT switched away, or the session paused). The frame is
//!   skipped and retried later as a bounded wait, like `EBUSY`: it spends no retry budget while the
//!   wait lasts, so a VT switch never escalates to a device reset. No teardown, no failure count.
//! * `EPERM` with an in-fence: the kernel refused the fence. Retry once without it, and if that also
//!   fails, stop using in-fences on this device.
//! * `EBUSY`: the kernel still holds a flip of this CRTC. The frame waits for the paced retry without
//!   spending the retry budget, up to [`MAX_BUSY_WAITS`] consecutive refusals; past that it is an
//!   ordinary dropped frame again, so a permanently busy CRTC still reaches the bounded escalation.
//! * `ENODEV`, `ENXIO`, `EIO`, `ESHUTDOWN`: the device is gone. The existing bounded retry and
//!   escalation (`escalate_retry`, `quiesce`) is the teardown path.
//! * Anything else: drop this frame and retry on the next pass.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use flamewm_api::diag::Throttle;
use smithay::backend::drm::DrmError;
use smithay::backend::drm::compositor::FrameError;

/// `EPERM`.
pub(crate) const EPERM: i32 = 1;
/// `EACCES`.
pub(crate) const EACCES: i32 = 13;
/// `EBUSY`.
const EBUSY: i32 = 16;
/// `ENXIO`.
const ENXIO: i32 = 6;
/// `EIO`.
const EIO: i32 = 5;
/// `ENODEV`.
const ENODEV: i32 = 19;
/// `ESHUTDOWN`.
const ESHUTDOWN: i32 = 108;

/// What the caller must do with a failed commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommitAction {
    /// Skip this frame, retry on a later pass without counting a failure.
    DropFrame,
    /// Queue the same frame again without its in-fence (first `EPERM` with a fence).
    RetryWithoutInFence,
    /// Stop passing in-fences on this device; drop the frame.
    DisableInFence,
    /// Device gone: count the failure so the bounded retry escalates to a rebuild.
    DeviceLost,
    /// The CRTC still holds a flip: retry on the paced clock without spending the retry budget.
    WaitForVblank,
    /// `EACCES`: not DRM master (VT away or session paused). Retried like `WaitForVblank`, bounded by
    /// the same consecutive-wait run, and logged once per run instead of once per frame.
    NotMaster,
}

/// Consecutive `EBUSY` refusals a frame may wait out before it is treated as an ordinary dropped frame.
pub(crate) const MAX_BUSY_WAITS: u32 = 8;

/// The OS errno under a `queue_frame` failure, when smithay wrapped one (`DrmError::Access`). Test
/// rejections and other smithay errors carry none.
#[must_use]
pub(crate) fn frame_errno<A, B, F>(error: &FrameError<A, B, F>) -> Option<i32>
where
    A: std::error::Error + Send + Sync + 'static,
    B: std::error::Error + Send + Sync + 'static,
    F: std::error::Error + Send + Sync + 'static,
{
    match error {
        FrameError::DrmError(DrmError::Access(access)) => access.source.raw_os_error(),
        _ => None,
    }
}

/// Decides the action for one failed commit.
///
/// `errno` is `None` when the error carries no OS errno (smithay test rejections, for example).
/// `in_fence` says the frame was queued with an in-fence; `retried` says this frame was already
/// re-queued without one.
#[must_use]
pub(crate) fn decide(errno: Option<i32>, in_fence: bool, retried: bool) -> CommitAction {
    match errno {
        Some(EACCES) => CommitAction::NotMaster,
        Some(EPERM) if in_fence && !retried => CommitAction::RetryWithoutInFence,
        Some(EPERM) if in_fence => CommitAction::DisableInFence,
        Some(ENODEV | ENXIO | EIO | ESHUTDOWN) => CommitAction::DeviceLost,
        Some(EBUSY) => CommitAction::WaitForVblank,
        _ => CommitAction::DropFrame,
    }
}

/// The busy run after one commit action: a consecutive `EBUSY` extends it, anything else ends it.
#[must_use]
pub(crate) const fn busy_run_after(run: u32, action: CommitAction) -> u32 {
    match action {
        CommitAction::WaitForVblank | CommitAction::NotMaster => run.saturating_add(1),
        CommitAction::DropFrame
        | CommitAction::RetryWithoutInFence
        | CommitAction::DisableInFence
        | CommitAction::DeviceLost => 0,
    }
}

/// Whether one more consecutive `EBUSY` may wait on the paced retry instead of spending the budget.
#[must_use]
pub(crate) const fn busy_wait_allowed(run: u32) -> bool {
    run < MAX_BUSY_WAITS
}

/// Device-wide in-fence policy, updated by the commit path after each failed `queue_frame`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FenceState {
    /// `EPERM` persisted after the fence-free retry: the kernel refuses in-fences here. Permanent.
    pub disabled: bool,
    /// The next frame must be queued with a signaled sync point (no in-fence). Cleared by a successful queue.
    pub retry_pending: bool,
}

impl FenceState {
    /// True when frames must be waited on before queueing, so smithay exports no `IN_FENCE_FD`.
    #[must_use]
    pub(crate) fn must_wait(self) -> bool {
        self.disabled || self.retry_pending
    }

    /// The state after one commit action. Only the two in-fence actions change it.
    #[must_use]
    pub(crate) fn after(self, action: CommitAction) -> FenceState {
        match action {
            CommitAction::RetryWithoutInFence => FenceState {
                retry_pending: true,
                ..self
            },
            CommitAction::DisableInFence => FenceState {
                disabled: true,
                retry_pending: true,
            },
            CommitAction::DropFrame
            | CommitAction::DeviceLost
            | CommitAction::WaitForVblank
            | CommitAction::NotMaster => self,
        }
    }

    /// The state after a successful `queue_frame`: the fence-free retry is over.
    #[must_use]
    pub(crate) fn after_queued(self) -> FenceState {
        FenceState {
            retry_pending: false,
            ..self
        }
    }
}

static FENCE_STATE: Mutex<FenceState> = Mutex::new(FenceState {
    disabled: false,
    retry_pending: false,
});

/// The current device-wide in-fence policy.
pub(crate) fn fence_state() -> FenceState {
    FENCE_STATE
        .lock()
        .map_or(FenceState::default(), |state| *state)
}

/// Consecutive `EBUSY` refusals since the last queued frame or other commit action. Device-wide, like
/// [`FENCE_STATE`]: the commit path is single-threaded, so load and store need no compare-and-swap.
static BUSY_RUN: AtomicU32 = AtomicU32::new(0);

/// Records the action taken for a failed commit.
pub(crate) fn note_action(action: CommitAction) {
    if let Ok(mut state) = FENCE_STATE.lock() {
        let before = *state;
        *state = state.after(action);
        if let Some(line) = fence_transition_line(before, *state) {
            flamewm_api::diag_eprintln!("flamewm-wayland: {line}");
        }
    }
    let run = BUSY_RUN.load(Ordering::Relaxed);
    BUSY_RUN.store(busy_run_after(run, action), Ordering::Relaxed);
}

/// The log line for an in-fence state change, or `None` when the policy did not change. Only the
/// transition into `disabled` is reported; no path clears `disabled`, so there is no re-enable line.
#[must_use]
pub(crate) fn fence_transition_line(before: FenceState, after: FenceState) -> Option<&'static str> {
    match (before.disabled, after.disabled) {
        (false, true) => {
            Some("in-fence disabled after EPERM on fenced retry, in-fences off for this device")
        }
        _ => None,
    }
}

/// One `EACCES` log line per run of refusals. A successful queue opens the next run.
static NOT_MASTER_LOG_OPEN: AtomicBool = AtomicBool::new(true);

/// Every other refused commit (`EBUSY`, device errors, drops) logs at most once per second. A stuck
/// CRTC refuses every frame, and two lines per frame grew the session log by about 1000 lines in two
/// minutes. Each refusal still takes its action; only the lines are throttled.
static COMMIT_LOG: Throttle = Throttle::new(Duration::from_secs(1));

/// Whether this refused commit writes its log lines, and how many earlier refusals the throttle
/// skipped. `EACCES` keeps its own rule: one line per run, since a VT away is expected.
pub(crate) fn take_commit_log(action: CommitAction) -> Option<u64> {
    commit_log_at(action, Instant::now(), &COMMIT_LOG, &NOT_MASTER_LOG_OPEN)
}

/// Apply the same log policy to ordinary and held frame refusals. Keeping the clock and state
/// explicit lets the policy be checked without sleeping or sharing state between tests.
fn commit_log_at(
    action: CommitAction,
    now: Instant,
    throttle: &Throttle,
    not_master_log_open: &AtomicBool,
) -> Option<u64> {
    match action {
        CommitAction::NotMaster => not_master_log_open
            .swap(false, Ordering::Relaxed)
            .then_some(0),
        _ => throttle.admit(now),
    }
}

/// Records a successful `queue_frame`.
pub(crate) fn note_queued() {
    if let Ok(mut state) = FENCE_STATE.lock() {
        *state = state.after_queued();
    }
    BUSY_RUN.store(0, Ordering::Relaxed);
    NOT_MASTER_LOG_OPEN.store(true, Ordering::Relaxed);
}

/// Starts a resumed device with no busy run and a fresh `EACCES` log run. Refusals counted while the
/// seat was away belong to that session, and would otherwise cut the first busy waits after resume.
pub(crate) fn reset_refusal_runs() {
    BUSY_RUN.store(0, Ordering::Relaxed);
    NOT_MASTER_LOG_OPEN.store(true, Ordering::Relaxed);
}

/// Forgets a refused in-fence policy. A device rebuild or resume starts a new plane state, so the next
/// frame probes in-fences again. Without this one EPERM made every later frame block the loop on its GPU
/// fence for the rest of the session (`FenceGate::Legacy`, up to the 250 ms sync budget).
pub(crate) fn reset_fence_policy() {
    if let Ok(mut state) = FENCE_STATE.lock() {
        *state = FenceState::default();
    }
}

/// Whether the commit path may still wait out this `EBUSY` on the paced retry.
pub(crate) fn busy_wait_open() -> bool {
    busy_wait_allowed(BUSY_RUN.load(Ordering::Relaxed))
}

/// Whether the latest commit refusal was a busy wait. Such a retry must not spend the retry budget:
/// the bound on the waits is [`MAX_BUSY_WAITS`], not the budget.
pub(crate) fn last_refusal_was_busy() -> bool {
    BUSY_RUN.load(Ordering::Relaxed) > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_commit_refusals_share_a_bounded_log() {
        let throttle = Throttle::new(Duration::from_secs(1));
        let not_master = AtomicBool::new(true);
        let now = Instant::now();
        assert_eq!(
            commit_log_at(CommitAction::WaitForVblank, now, &throttle, &not_master),
            Some(0)
        );
        assert_eq!(
            commit_log_at(CommitAction::WaitForVblank, now, &throttle, &not_master),
            None
        );
        assert_eq!(
            commit_log_at(CommitAction::DropFrame, now, &throttle, &not_master),
            None
        );
        assert_eq!(
            commit_log_at(
                CommitAction::WaitForVblank,
                now + Duration::from_secs(1),
                &throttle,
                &not_master
            ),
            Some(2)
        );
        assert_eq!(
            commit_log_at(CommitAction::NotMaster, now, &throttle, &not_master),
            Some(0)
        );
        assert_eq!(
            commit_log_at(CommitAction::NotMaster, now, &throttle, &not_master),
            None
        );
    }

    #[test]
    fn fence_retry_then_disable_then_recover_on_queue() {
        let start = FenceState::default();
        assert!(!start.must_wait());
        let retry = start.after(CommitAction::RetryWithoutInFence);
        assert!(retry.must_wait() && !retry.disabled);
        assert!(!retry.after_queued().must_wait());
        let disabled = retry.after(CommitAction::DisableInFence);
        assert!(disabled.disabled && disabled.must_wait());
        // A successful queue ends the retry, but a refused fence stays refused.
        assert!(disabled.after_queued().disabled);
        assert_eq!(start.after(CommitAction::DropFrame), start);
        assert_eq!(start.after(CommitAction::DeviceLost), start);
    }

    #[test]
    fn fence_disable_logs_only_on_the_transition() {
        let retry = FenceState::default().after(CommitAction::RetryWithoutInFence);
        let disabled = retry.after(CommitAction::DisableInFence);
        assert!(fence_transition_line(retry, disabled).is_some());
        let dropped = disabled.after(CommitAction::DropFrame);
        assert!(fence_transition_line(disabled, dropped).is_none());
        assert!(fence_transition_line(FenceState::default(), retry).is_none());
    }

    #[test]
    fn eacces_is_a_bounded_not_master_wait_never_a_teardown() {
        assert_eq!(decide(Some(EACCES), false, false), CommitAction::NotMaster);
        assert_eq!(decide(Some(EACCES), true, true), CommitAction::NotMaster);
        // Like EBUSY, it opens a consecutive-wait run, so it spends no retry budget while the run lasts.
        assert!(busy_run_after(0, CommitAction::NotMaster) > 0);
        // It never changes the device-wide in-fence policy.
        let start = FenceState::default();
        assert_eq!(start.after(CommitAction::NotMaster), start);
    }

    #[test]
    fn not_master_waits_are_bounded_then_drop_like_busy_waits() {
        let mut run = 0;
        for _ in 0..MAX_BUSY_WAITS {
            assert!(busy_wait_allowed(run));
            run = busy_run_after(run, CommitAction::NotMaster);
        }
        assert!(
            !busy_wait_allowed(run),
            "a VT switch that never ends must reach the bounded drop"
        );
        assert_eq!(busy_run_after(run, CommitAction::DropFrame), 0);
    }

    #[test]
    fn eperm_with_fence_retries_once_then_disables_the_fence() {
        assert_eq!(
            decide(Some(EPERM), true, false),
            CommitAction::RetryWithoutInFence
        );
        assert_eq!(
            decide(Some(EPERM), true, true),
            CommitAction::DisableInFence
        );
    }

    #[test]
    fn eperm_without_fence_is_only_a_dropped_frame() {
        assert_eq!(decide(Some(EPERM), false, false), CommitAction::DropFrame);
    }

    #[test]
    fn only_device_gone_errnos_are_device_lost() {
        for errno in [ENODEV, ENXIO, EIO, ESHUTDOWN] {
            assert_eq!(
                decide(Some(errno), false, false),
                CommitAction::DeviceLost,
                "errno {errno}"
            );
        }
        for errno in [22, 12] {
            assert_eq!(
                decide(Some(errno), false, false),
                CommitAction::DropFrame,
                "errno {errno}"
            );
        }
        assert_eq!(decide(None, false, false), CommitAction::DropFrame);
    }

    #[test]
    fn ebusy_waits_for_vblank_and_is_never_a_device_loss() {
        assert_eq!(
            decide(Some(EBUSY), false, false),
            CommitAction::WaitForVblank
        );
        assert_eq!(decide(Some(EBUSY), true, true), CommitAction::WaitForVblank);
        assert_ne!(decide(Some(EBUSY), false, false), CommitAction::DeviceLost);
        // A busy wait opens the run `last_refusal_was_busy` reads, so its retry spends no budget.
        assert!(busy_run_after(0, CommitAction::WaitForVblank) > 0);
        // A busy wait never changes the device-wide in-fence policy.
        let start = FenceState::default();
        assert_eq!(start.after(CommitAction::WaitForVblank), start);
    }

    #[test]
    fn resume_clears_a_busy_run_left_by_the_seat_we_were_away_from() {
        let mut run = 0;
        for _ in 0..MAX_BUSY_WAITS {
            run = busy_run_after(run, CommitAction::WaitForVblank);
        }
        assert!(!busy_wait_allowed(run));
        // The pure rule the resume path relies on: a fresh run starts from zero, so waits reopen.
        assert!(busy_wait_allowed(0));
        assert!(busy_run_after(0, CommitAction::NotMaster) > 0);
    }

    #[test]
    fn busy_run_counts_only_consecutive_busy_refusals() {
        let mut run = 0;
        for _ in 0..MAX_BUSY_WAITS {
            assert!(busy_wait_allowed(run));
            run = busy_run_after(run, CommitAction::WaitForVblank);
        }
        assert_eq!(run, MAX_BUSY_WAITS);
        assert!(!busy_wait_allowed(run), "the bound caps the waits");
        // Any other action ends the run, so a fresh busy spell starts from zero.
        assert_eq!(busy_run_after(run, CommitAction::DropFrame), 0);
        assert_eq!(busy_run_after(run, CommitAction::DeviceLost), 0);
        assert_eq!(busy_run_after(3, CommitAction::WaitForVblank), 4);
    }
}
