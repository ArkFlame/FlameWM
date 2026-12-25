//! Render-fence synchronisation and the per-frame fence budget.
//!
//! A/B candidate for the 30 FPS look, together with `FLAMEWM_EARLY_CALLBACK`. On the legacy
//! wait branch (no exportable render fence) the GPU wait may block up to a full vblank before
//! `queue_frame` and the frame callbacks go out, which can push every commit one vblank late.
//! `FLAMEWM_LEGACY_WAIT_CAP=1` caps that wait at the next flip deadline minus 2 ms (opt-in, off by
//! default, read once). Flag off keeps the 0.2.45 budget byte-for-byte. Flag on is UNBUILT and
//! unproven on hardware; the early-callback flag is the other arm of the same A/B.

use super::fence_tracker::{FencePoll, classify_readiness};
use super::*;
use crate::commit_gate;
use calloop::generic::Generic;
use calloop::{
    Interest, Mode as CalloopMode, PostAction, RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay::backend::egl::{EGLError, Error as EglError};
use smithay::backend::renderer::sync::Fence;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{add_pre_commit_hook, with_states};
use smithay::wayland::drm_syncobj::{DrmSyncPointSource, DrmSyncobjCachedState};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Watches an exported render-fence fd (`EGLFence::export`) on the loop without blocking it. The
/// kernel-side wait is the atomic commit's `IN_FENCE_FD`; this source only learns when the fence is
/// readable so the caller can decide present, retry or drop. `Pending` wakes are swallowed and the
/// source stays. Any other outcome removes the source, which closes the fd exactly once.
/// The caller keeps the returned token and removes the source with `handle.remove` when it
/// supersedes or drops the frame.
pub(crate) fn watch_render_fence<F>(
    handle: &LoopHandle<'static, State>,
    fence: OwnedFd,
    mut on_poll: F,
) -> Result<RegistrationToken, String>
where
    F: FnMut(&mut State, FencePoll) + 'static,
{
    handle
        .insert_source(
            Generic::new(fence, Interest::READ, CalloopMode::Level),
            move |readiness, _fd, state| {
                let poll = classify_readiness(readiness.readable, readiness.error);
                if poll == FencePoll::Pending {
                    return Ok(PostAction::Continue);
                }
                on_poll(state, poll);
                Ok(PostAction::Remove)
            },
        )
        .map_err(|error| error.to_string())
}

/// Poll an EGL fence without blocking input when native fence export is unavailable.
/// The output's existing hung-fence guard cancels this source if it never signals.
pub(crate) fn watch_legacy_fence<F>(
    handle: &LoopHandle<'static, State>,
    fence: EGLFence,
    mut on_poll: F,
) -> Result<RegistrationToken, String>
where
    F: FnMut(&mut State, FencePoll) + 'static,
{
    const POLL_INTERVAL: Duration = Duration::from_millis(2);
    handle
        .insert_source(Timer::from_duration(POLL_INTERVAL), move |_, (), state| {
            let wait = fence.client_wait(Some(Duration::ZERO), false);
            if let Err(error) = &wait {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: legacy EGL fence wait failed: {error}"
                );
            }
            let poll = legacy_poll_result(wait.as_ref().map(|ready| *ready));
            if poll == FencePoll::Pending {
                return TimeoutAction::ToDuration(POLL_INTERVAL);
            }
            on_poll(state, poll);
            TimeoutAction::Drop
        })
        .map_err(|error| error.to_string())
}

fn legacy_poll_result(wait: Result<bool, &EglError>) -> FencePoll {
    match wait {
        Ok(true) => FencePoll::Signaled,
        Ok(false) => FencePoll::Pending,
        Err(EglError::WaitFailed(EGLError::ContextLost | EGLError::BadDevice)) => {
            FencePoll::DeviceLost
        }
        Err(_) => FencePoll::Errored,
    }
}

thread_local! {
    /// Sources generated during a commit, registered once the DRM loop is available.
    static PENDING_SYNCOBJ: RefCell<Vec<(WlSurface, DrmSyncPointSource, Arc<AtomicBool>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Registers the commit gate's pre-commit hook once per surface, from `new_surface`. The hook runs
/// while the commit's own transaction is still open, so the acquire blocker it attaches gates this
/// commit. Attaching it from `commit` instead gates the next one: smithay applies the commit and
/// then calls `commit`, after its transaction has already been taken from the surface.
pub(crate) fn register_surface(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, pre_commit_hook);
}

/// Pre-commit hook body. A committed acquire point becomes a Smithay transaction `Blocker`, so the
/// buffer's pending state is applied only after the fence signals. The eventfd source is kept alive
/// in the loop and releases the blocker when it fires. If the source cannot be armed, the failure
/// path releases the blocker explicitly and the commit degrades to implicit sync. The gate also
/// supersedes older blocked commits of a lone surface when this commit brings a new buffer.
fn pre_commit_hook(_state: &mut State, _dh: &DisplayHandle, surface: &WlSurface) {
    let point = with_states(surface, |states| {
        let mut guard = states.cached_state.get::<DrmSyncobjCachedState>();
        guard.pending().acquire_point.clone()
    });
    commit_gate::pre_commit(surface, point.is_some(), |released| {
        let point = point?;
        if point.is_signaled() {
            return None;
        }
        let (blocker, source) = point.generate_blocker().ok()?;
        PENDING_SYNCOBJ.with(|pending| {
            pending
                .borrow_mut()
                .push((surface.clone(), source, Arc::clone(released)));
        });
        Some(Box::new(blocker))
    });
}

/// Whether the drain has any work. Pure seam so the empty-list short circuit is behavior-tested
/// without constructing a loop handle or a compositor state.
fn has_pending<T>(pending: &[T]) -> bool {
    !pending.is_empty()
}

/// Registers queued commit blockers on the DRM loop. Smithay's transaction blocker is the only
/// acquire gate: the source callback calls `blocker_cleared` when the fence fires, and the failure
/// path releases the blocker explicitly. No per-output bookkeeping is needed or kept.
pub(crate) fn drain_pending_sources(handle: &LoopHandle<'static, State>, state: &mut State) {
    let pending = PENDING_SYNCOBJ.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    // The common case is no explicit-sync commit at all: do zero scene/output work and bail out.
    if !has_pending(&pending) {
        return;
    }
    for (surface, source, released) in pending {
        // The callback needs a 'static client identity, not the whole surface. Keep the original
        // client handle for the failure branch instead of speculatively cloning `surface`.
        let client = surface.client();
        let callback_client = client.clone();
        if let Err(error) = handle.insert_source(source, move |(), (), state| {
            // Clone the handle before taking `&mut State`: the caller's immutable borrow of
            // `state.display` would otherwise overlap with the mutable `blocker_cleared` argument.
            let display = state.display.clone();
            if let Some(client) = &callback_client {
                State::client_compositor_state(client).blocker_cleared(state, &display);
            }
            state.request_full_redraw();
            Ok(())
        }) {
            // The blocker is already attached to this surface. Release it explicitly and re-run
            // Smithay's transaction check so the pending buffer is applied via implicit sync
            // instead of leaving the client frozen on a Pending blocker forever.
            released.store(true, Ordering::SeqCst);
            let display = state.display.clone();
            if let Some(client) = &client {
                State::client_compositor_state(client).blocker_cleared(state, &display);
            }
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: syncobj acquire source not armed, using implicit sync: {error}"
            );
        }
    }
}

/// Opt-in gate for the early frame callbacks and the flip-capped sync budget. `FLAMEWM_EARLY_CALLBACK=1`
/// turns it on; it is read once. Unset or any other value keeps the 0.2.44 behaviour.
pub(super) fn early_callback_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        early_flag_from_env(std::env::var("FLAMEWM_EARLY_CALLBACK").ok().as_deref())
    })
}

/// Pure parse of the flag value: only the exact value `1` enables it.
pub(super) fn early_flag_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Opt-in gate for the flip-capped legacy fence wait. `FLAMEWM_LEGACY_WAIT_CAP=1` turns it on; read
/// once. Unset or any other value keeps the current legacy budget.
pub(super) fn legacy_wait_cap_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        legacy_wait_cap_from_env(std::env::var("FLAMEWM_LEGACY_WAIT_CAP").ok().as_deref())
    })
}

/// Pure parse of the legacy-cap flag value: only the exact value `1` enables it.
pub(super) fn legacy_wait_cap_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Legacy-branch fence budget. Flag off (`capped == false`) is the unchanged
/// `sync_wait_budget(estimate).max(floor)`. Flag on caps the wait at `until_flip - 2 ms` through
/// [`flip_capped_budget`], applied to the same base the flag-off path uses, so the cap never
/// shortens a wait below `floor` unless the deadline itself leaves less room. With no known deadline
/// the result equals the flag-off value. `vblank` is accepted for the call-site shape; the floor
/// already derives from it.
pub(super) fn legacy_wait_budget(
    capped: bool,
    estimate: Option<Duration>,
    floor: Duration,
    until_flip: Option<Duration>,
    _vblank: Duration,
) -> Duration {
    let base = sync_wait_budget(estimate).max(floor);
    if capped {
        flip_capped_budget(base, floor, until_flip)
    } else {
        base
    }
}

/// Margin kept between the end of a legacy fence wait and the next flip deadline.
const FLIP_WAIT_MARGIN: Duration = Duration::from_millis(2);
/// Lowest fence budget, matching `frame_pacing::MIN_RENDER_ESTIMATE`.
const FLIP_WAIT_FLOOR: Duration = Duration::from_millis(2);

/// The legacy fence budget when the flag is on. With a known next-flip deadline the wait may run until
/// `until_flip - margin` (never above `base`, never below 2 ms), so the frame still lands on that vblank.
/// Without a deadline the old full-vblank floor is kept.
pub(super) fn flip_capped_budget(
    base: Duration,
    vblank_floor: Duration,
    until_flip: Option<Duration>,
) -> Duration {
    match until_flip {
        None => base.max(vblank_floor),
        Some(remaining) => base
            .min(remaining.saturating_sub(FLIP_WAIT_MARGIN))
            .max(FLIP_WAIT_FLOOR),
    }
}

/// Counts early callback sends and reports every 600th one, so the log stays one line per ~10 s at 60 Hz.
static EARLY_CALLBACK_SENDS: AtomicU64 = AtomicU64::new(0);

/// Pure log cadence: true for the first send and every 600th after it.
pub(super) fn early_log_due(count: u64) -> bool {
    count % 600 == 0
}

/// Bumps the early-callback counter and says whether this send should be logged.
pub(super) fn early_callback_log_due() -> bool {
    early_log_due(EARLY_CALLBACK_SENDS.fetch_add(1, Ordering::Relaxed))
}

/// Records one successful paint in this output's journal and returns its bounded fence budget.
/// A sub-millisecond vblank disables the estimate rather than letting `estimate` clamp an empty
/// range; an empty journal keeps the fixed [`SYNC_WAIT_BUDGET`]. `until_flip` is the time to the next
/// flip deadline; it matters when the early-callback flag or the legacy wait cap is on (both read it in `mod.rs`).
pub(super) fn render_budget(
    journal: &mut RenderTimeJournal,
    elapsed: Duration,
    vblank: Duration,
    until_flip: Option<Duration>,
) -> Duration {
    journal.add(elapsed);
    let estimate = if vblank < Duration::from_millis(1) {
        None
    } else {
        journal.estimate(vblank, false)
    };
    // A GPU that needs up to one full refresh must be waited for (the frame then still makes this
    // vblank); deferring to a fixed 16 ms retry would miss it and halve the presented rate.
    let floor = vblank.min(Duration::from_millis(50));
    if early_callback_enabled() {
        // G2: the wait may not run past the flip deadline, so the full-vblank floor only applies
        // when no deadline is known.
        flip_capped_budget(sync_wait_budget(estimate), floor, until_flip)
    } else {
        legacy_wait_budget(
            legacy_wait_cap_enabled(),
            estimate,
            floor,
            until_flip,
            vblank,
        )
    }
}

/// Returns the decision and the new cumulative wait.
pub(super) fn frame_sync_wait<B, F, E>(
    result: &RenderFrameResult<'_, B, F, E>,
    already_waited: u128,
    budget: Duration,
) -> (SyncWait, u128)
where
    B: Buffer,
    F: Framebuffer,
{
    if !result.needs_sync() {
        // KMS waits for our rendering itself: nothing to synchronize, the frame may be queued.
        return (SyncWait::Wait, 0);
    }
    let Some(element) = (match &result.primary_element {
        PrimaryPlaneElement::Swapchain(element) => Some(element),
        // Direct scan-out of a client buffer: no composited buffer of ours is in flight.
        PrimaryPlaneElement::Element(_) => None,
    }) else {
        return (SyncWait::Wait, 0);
    };
    let sync: &SyncPoint = &element.sync;
    if sync.is_reached() {
        // The fence already signaled: the wait below would not block at all.
        return (SyncWait::Wait, 0);
    }
    let Some(fence) = sync.get::<EGLFence>() else {
        // A fence type without a timeout API. Never block the compositor thread on it: report and let
        // the output be retried. Smithay's GLES renderer only produces an `EGLFence` or an already
        // signaled point (`.../renderer/gles/mod.rs:2328-2345`), so this is a safety net.
        return (SyncWait::Fail, already_waited);
    };
    let start = Instant::now();
    // One bounded kernel wait, not a spin: `eglClientWaitSyncKHR` returns as soon as the fence
    // signals, and at the latest after the budget. A timeout is `Ok(false)`; an error means we
    // could not wait at all. Neither may ever be treated as a completed wait.
    let wait = fence.client_wait(Some(budget), false);
    let waited = already_waited.saturating_add(start.elapsed().as_millis());
    if let Err(ref error) = wait {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: EGL fence wait failed, degrading to implicit sync retry: {error}"
        );
    }
    sync_wait_outcome(wait.map_err(|_| ()), waited, budget.as_millis())
}

/// How one rendered frame waits for its GPU, decided without blocking the loop.
pub(super) enum FenceGate {
    /// Nothing to wait for (no sync needed, direct scan-out, or the fence already signaled): queue.
    Ready,
    /// The fence is unsignaled: a dup of it, owned by a calloop source. Do not queue; the watch
    /// wakes the loop when the GPU finishes and the output is repainted then.
    Watch(FenceWatch),
    /// No exportable fence (no native fence support, or an unexpected fence type): the bounded
    /// legacy [`frame_sync_wait`] decides this frame only.
    Legacy,
}

/// The loop can watch a native fd or poll an EGL fence when export is unsupported.
pub(super) enum FenceWatch {
    Native(OwnedFd),
    Legacy(EGLFence),
}

/// How a watched frame's fence ended, as far as the frame it held is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    /// The fence signaled: the held frame is complete on the GPU.
    Signaled,
    /// The hung-fence guard fired first. The fence is still unsignaled, so the held frame must not be
    /// queued (an atomic commit cannot be retracted once it carries an in-fence). The output repaints once.
    Hung,
    /// The fence errored: the held frame is never submitted, but the device stays usable.
    Errored,
    /// The fence reported device-gone evidence (`FencePoll::DeviceLost`), which the tracker
    /// already answered by bumping its generation: the held frame is never submitted either,
    /// and this stays distinguishable from a plain fence error so the caller does not treat
    /// a dead device as a one-frame glitch to repaint over.
    Lost,
}

/// What a finished watch does with the frame it still holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeldFrame {
    /// Submit the held frame with `DrmCompositor::queue_frame`.
    Queue,
    /// Re-render through the planner. A re-render drops the held frame (smithay `render_frame`).
    Repaint,
}

/// Pure decision for a finished watch. Only a signaled fence queues the held frame, and only when
/// in-fences are allowed. Errored and hung fences, and in-fences refused by policy (`must_wait`), repaint.
pub(super) const fn held_frame_action(readiness: Readiness, must_wait: bool) -> HeldFrame {
    match (readiness, must_wait) {
        (Readiness::Errored | Readiness::Hung | Readiness::Lost, _) | (_, true) => {
            HeldFrame::Repaint
        }
        (Readiness::Signaled, false) => HeldFrame::Queue,
    }
}

/// Switch for the loop-watched render fence. On by default; `FLAMEWM_ASYNC_FENCE=0` disables it and
/// restores the bounded legacy wait. Any other value keeps it on. Read once.
pub(super) fn async_fence_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| async_fence_from_env(std::env::var("FLAMEWM_ASYNC_FENCE").ok().as_deref()))
}

/// Pure parse of the async-fence flag: only the exact value `0` disables it.
pub(super) fn async_fence_from_env(value: Option<&str>) -> bool {
    value != Some("0")
}

/// Logs a fallback to the legacy fence wait once per process, so a driver that cannot export its
/// render fence does not spam stderr on every frame. Returns whether this call emitted the line.
pub(super) fn log_fallback_once(logged: &AtomicBool, message: &str) -> bool {
    if logged.swap(true, Ordering::Relaxed) {
        return false;
    }
    flamewm_api::diag_eprintln!("flamewm-wayland: {message}");
    true
}

/// Set once the first render-fence export failure has been reported.
static FENCE_EXPORT_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);

/// Opt-in switch for the vblank-planner render hold (`FLAMEWM_PACING=1`). Off by default: a held frame
/// waits for a computed deadline, and until that is proven on real hardware a dirty output renders at once.
pub(super) fn pacing_hold_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_PACING").is_ok_and(|v| v == "1"))
}

/// Classifies a rendered frame into a [`FenceGate`]. Never blocks: the only kernel call is the
/// fence export, which returns a new fd per call so the commit side keeps its own reference.
pub(super) fn fence_gate<B, F, E>(result: &RenderFrameResult<'_, B, F, E>) -> FenceGate
where
    B: Buffer,
    F: Framebuffer,
{
    if !result.needs_sync() {
        return FenceGate::Ready;
    }
    let PrimaryPlaneElement::Swapchain(element) = &result.primary_element else {
        return FenceGate::Ready;
    };
    let sync: &SyncPoint = &element.sync;
    if sync.is_reached() {
        return FenceGate::Ready;
    }
    // A rejected in-fence requires the existing legacy path. A held frame cannot be
    // submitted while the device-wide in-fence refusal is active.
    if commit_errno::fence_state().must_wait() {
        return FenceGate::Legacy;
    }
    // Default on. An unsignaled fence is held and queued the moment it signals (`resolve_held_frame`),
    // so a slow GPU no longer costs a blocking wait on the loop. `FLAMEWM_ASYNC_FENCE=0` restores the
    // bounded legacy wait.
    if !async_fence_enabled() {
        return FenceGate::Legacy;
    }
    let Some(fence) = sync.get::<EGLFence>() else {
        return FenceGate::Legacy;
    };
    // A zero-timeout poll: a fence the GPU signaled since smithay last looked is ready now. Queuing it
    // here avoids a watch and the second paint pass that a watch repaint would cost.
    if matches!(fence.client_wait(Some(Duration::ZERO), false), Ok(true)) {
        return FenceGate::Ready;
    }
    match fence.export() {
        Ok(fd) => FenceGate::Watch(FenceWatch::Native(fd)),
        Err(error) => {
            log_fallback_once(
                &FENCE_EXPORT_FALLBACK_LOGGED,
                &format!(
                    "render fence export failed, polling the EGL fence: {error} \
                     (logged once; FLAMEWM_ASYNC_FENCE=0 selects the legacy wait explicitly)"
                ),
            );
            FenceGate::Watch(FenceWatch::Legacy(fence.clone()))
        }
    }
}

/// True when the frame about to be queued still carries an unsignaled native fence. Smithay's
/// `DrmCompositor::queue_frame` exports that fence into `IN_FENCE_FD` itself (its `build_planes` reads
/// the element's sync point), so this is the in-fence the kernel sees. Called right before the queue,
/// after the bounded wait, so a signaled frame reports `false` and carries no in-fence.
pub(super) fn in_fence_carried<B, F, E>(result: &RenderFrameResult<'_, B, F, E>) -> bool
where
    B: Buffer,
    F: Framebuffer,
{
    if commit_errno::fence_state().disabled || !result.needs_sync() {
        return false;
    }
    let PrimaryPlaneElement::Swapchain(element) = &result.primary_element else {
        return false;
    };
    let sync: &SyncPoint = &element.sync;
    !sync.is_reached() && sync.get::<EGLFence>().is_some()
}

/// Pure decision for a fence wait. `Ok(true)` is the only signaled case; a timeout is charged at
/// least the full budget so the pure band logic can never return `Wait` for an unpainted buffer,
/// and a wait error is always `Fail` (bounded retry, no queue).
fn sync_wait_outcome(wait: Result<bool, ()>, waited_ms: u128, budget_ms: u128) -> (SyncWait, u128) {
    match wait {
        Ok(true) => (SyncWait::Wait, 0),
        Ok(false) => (
            sync_wait_decision_with_budget(true, waited_ms.max(budget_ms), budget_ms),
            waited_ms,
        ),
        Err(()) => (SyncWait::Fail, waited_ms),
    }
}

/// Whether a render error is the kernel rejecting the atomic state (`DrmError::TestFailed`).
///
/// The error type of `DrmCompositor::render_frame` cannot be named outside smithay, but the pattern
/// is public, so the check is a pattern match on the outer error. Its source chain is checked too,
/// because a `PrepareFrame` wraps the `FrameError` that carries the DRM error.
pub(super) fn is_test_failed<A, B, F, R>(error: &RenderFrameError<A, B, F, R>) -> bool
where
    A: std::error::Error + Send + Sync + 'static,
    B: std::error::Error + Send + Sync + 'static,
    F: std::error::Error + Send + Sync + 'static,
    R: std::error::Error,
{
    match error {
        RenderFrameError::PrepareFrame(FrameError::DrmError(DrmError::TestFailed(_))) => true,
        _ => matches!(error.source(), Some(source)
            if matches!(source.downcast_ref::<DrmError>(), Some(DrmError::TestFailed(_)))),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fence_tracker::FencePoll;
    use super::{
        HeldFrame, Readiness, SyncWait, has_pending, held_frame_action, legacy_poll_result,
        legacy_wait_budget, legacy_wait_cap_from_env, sync_wait_budget, sync_wait_outcome,
    };
    use crate::commit_gate::gated_state;
    use smithay::backend::egl::{EGLError, Error as EglError};
    use smithay::wayland::compositor::BlockerState;
    use std::time::Duration;

    #[test]
    fn legacy_poll_only_submits_a_signaled_fence() {
        assert_eq!(legacy_poll_result(Ok(true)), FencePoll::Signaled);
        assert_eq!(legacy_poll_result(Ok(false)), FencePoll::Pending);
        assert_eq!(
            legacy_poll_result(Err(&EglError::WaitFailed(EGLError::ContextLost))),
            FencePoll::DeviceLost
        );
        assert_eq!(
            legacy_poll_result(Err(&EglError::WaitFailed(EGLError::BadDevice))),
            FencePoll::DeviceLost
        );
        assert_eq!(
            legacy_poll_result(Err(&EglError::WaitFailed(EGLError::BadParameter))),
            FencePoll::Errored
        );
    }

    #[test]
    fn legacy_wait_cap_flag_parses_only_exact_one() {
        assert!(legacy_wait_cap_from_env(Some("1")));
        assert!(!legacy_wait_cap_from_env(Some("0")));
        assert!(!legacy_wait_cap_from_env(Some("true")));
        assert!(!legacy_wait_cap_from_env(None));
    }

    #[test]
    fn legacy_wait_budget_flag_off_is_unchanged() {
        let ms = Duration::from_millis;
        let vblank = ms(16);
        let floor = vblank.min(ms(50));
        for estimate in [None, Some(ms(0)), Some(ms(3)), Some(ms(12)), Some(ms(400))] {
            for until in [None, Some(ms(0)), Some(ms(5)), Some(ms(40))] {
                let expected = sync_wait_budget(estimate).max(floor);
                assert_eq!(
                    legacy_wait_budget(false, estimate, floor, until, vblank),
                    expected,
                    "estimate {estimate:?} until {until:?}"
                );
            }
        }
    }

    /// Legacy cap: flag off ignores `until_flip`; flag on never exceeds `until_flip - 2 ms` when that
    /// is at least 2 ms, and never drops below the 2 ms floor.
    #[test]
    fn legacy_wait_budget_flag_on_never_passes_the_deadline() {
        let ms = Duration::from_millis;
        let vblank = ms(16);
        let floor = vblank.min(ms(50));
        for estimate in [None, Some(ms(3)), Some(ms(12)), Some(ms(400))] {
            for until in [ms(2), ms(5), ms(10), ms(16), ms(40)] {
                let got = legacy_wait_budget(true, estimate, floor, Some(until), vblank);
                let cap = until.saturating_sub(ms(2)).max(ms(2));
                assert!(
                    got <= cap,
                    "estimate {estimate:?} until {until:?} got {got:?}"
                );
                assert!(got >= ms(2));
            }
        }
    }

    #[test]
    fn legacy_wait_budget_flag_on_keeps_floor_when_deadline_allows() {
        let ms = Duration::from_millis;
        let vblank = ms(16);
        let floor = vblank.min(ms(50));
        // Estimate of 3 ms is raised to the 16 ms floor; a 40 ms deadline leaves room.
        assert_eq!(
            legacy_wait_budget(true, Some(ms(3)), floor, Some(ms(40)), vblank),
            ms(16)
        );
        // Large estimate with a 40 ms deadline is capped at 38 ms.
        assert_eq!(
            legacy_wait_budget(true, Some(ms(400)), floor, Some(ms(40)), vblank),
            ms(38)
        );
    }

    #[test]
    fn legacy_wait_budget_flag_on_without_deadline_matches_flag_off() {
        let ms = Duration::from_millis;
        let vblank = ms(16);
        let floor = vblank.min(ms(50));
        for estimate in [None, Some(ms(3)), Some(ms(400))] {
            assert_eq!(
                legacy_wait_budget(true, estimate, floor, None, vblank),
                legacy_wait_budget(false, estimate, floor, None, vblank)
            );
        }
    }

    #[test]
    fn legacy_wait_budget_zero_deadline_takes_the_two_ms_floor() {
        let ms = Duration::from_millis;
        let vblank = ms(16);
        let floor = vblank.min(ms(50));
        assert_eq!(
            legacy_wait_budget(true, Some(ms(12)), floor, Some(ms(0)), vblank),
            ms(2)
        );
        assert_eq!(
            legacy_wait_budget(true, None, floor, Some(Duration::ZERO), vblank),
            ms(2)
        );
    }

    #[test]
    fn legacy_wait_budget_boundary_values() {
        let ms = Duration::from_millis;
        let vblank = ms(16);
        let floor = vblank.min(ms(50));
        // Exactly 2 ms deadline margin leaves a 2 ms wait; one ns more gives 2 ms plus the ns.
        assert_eq!(
            legacy_wait_budget(true, Some(ms(12)), floor, Some(ms(2)), vblank),
            ms(2)
        );
        assert_eq!(
            legacy_wait_budget(true, Some(ms(12)), floor, Some(ms(4)), vblank),
            ms(2)
        );
        // A deadline exactly at the floor plus margin is honoured.
        assert_eq!(
            legacy_wait_budget(true, Some(ms(40)), floor, Some(ms(18)), vblank),
            ms(16)
        );
    }

    /// A watched frame is submitted only when its fence is signaled and in-fences are allowed.
    /// A hung (still unsignaled) fence repaints: queuing it would break the in-fence contract.
    #[test]
    fn a_watched_frame_is_queued_only_when_in_fences_are_allowed() {
        assert_eq!(
            held_frame_action(Readiness::Signaled, false),
            HeldFrame::Queue
        );
        assert_eq!(
            held_frame_action(Readiness::Hung, false),
            HeldFrame::Repaint
        );
        assert_eq!(
            held_frame_action(Readiness::Errored, false),
            HeldFrame::Repaint
        );
        assert_eq!(
            held_frame_action(Readiness::Signaled, true),
            HeldFrame::Repaint
        );
        assert_eq!(held_frame_action(Readiness::Hung, true), HeldFrame::Repaint);
        assert_eq!(
            held_frame_action(Readiness::Errored, true),
            HeldFrame::Repaint
        );
    }

    #[test]
    fn a_failed_or_timed_out_fence_wait_never_queues() {
        let budget = 250u128;
        assert_eq!(sync_wait_outcome(Ok(true), 0, budget), (SyncWait::Wait, 0));
        // Exact budget, truncated away from the real elapsed time: still at least Defer.
        let (decision, waited) = sync_wait_outcome(Ok(false), 0, budget);
        assert_ne!(decision, SyncWait::Wait);
        assert_eq!(waited, 0);
        // A wait error with almost no charged time must not become Wait either.
        assert_eq!(sync_wait_outcome(Err(()), 1, budget), (SyncWait::Fail, 1));
    }

    /// The production drain's early-return seam: an empty pending list takes zero further work,
    /// while a non-empty list still enters the existing registration path.
    #[test]
    fn an_empty_pending_list_short_circuits_the_drain() {
        let empty: [u8; 0] = [];
        assert!(!has_pending(&empty));
        assert!(has_pending(&[1u8]));
    }

    /// A source-registration failure releases the already-attached blocker, so the client's
    /// transaction proceeds via implicit sync instead of freezing in `Pending`.
    #[test]
    fn a_failed_source_registration_releases_the_blocker() {
        assert_eq!(
            gated_state(false, false, BlockerState::Pending),
            BlockerState::Pending
        );
        assert_eq!(
            gated_state(false, true, BlockerState::Pending),
            BlockerState::Released
        );
    }

    #[test]
    fn early_flag_is_on_only_for_exact_one() {
        use super::early_flag_from_env;
        assert!(early_flag_from_env(Some("1")));
        assert!(!early_flag_from_env(None));
        assert!(!early_flag_from_env(Some("0")));
        assert!(!early_flag_from_env(Some("true")));
        assert!(!early_flag_from_env(Some("")));
    }

    #[test]
    fn flip_cap_bounds_the_wait_by_the_next_flip_and_keeps_the_floor_without_one() {
        use super::flip_capped_budget;
        use std::time::Duration;
        let base = Duration::from_millis(40);
        let vblank = Duration::from_micros(16_667);
        // No deadline known: the old full-vblank floor still applies.
        assert_eq!(
            flip_capped_budget(Duration::from_millis(1), vblank, None),
            vblank
        );
        // Deadline 10 ms away: wait at most 8 ms (margin 2 ms), never above the base.
        assert_eq!(
            flip_capped_budget(base, vblank, Some(Duration::from_millis(10))),
            Duration::from_millis(8)
        );
        // Deadline far away: the base budget wins.
        assert_eq!(
            flip_capped_budget(
                Duration::from_millis(5),
                vblank,
                Some(Duration::from_millis(12))
            ),
            Duration::from_millis(5)
        );
        // Deadline already passed or inside the margin: never below the 2 ms floor.
        assert_eq!(
            flip_capped_budget(base, vblank, Some(Duration::ZERO)),
            Duration::from_millis(2)
        );
        assert_eq!(
            flip_capped_budget(base, vblank, Some(Duration::from_millis(1))),
            Duration::from_millis(2)
        );
    }

    /// Async fence is default on: only the exact `0` turns it off, unset or any other value keeps it on.
    #[test]
    fn async_fence_is_default_on_and_zero_disables_it() {
        use super::async_fence_from_env;
        assert!(async_fence_from_env(None));
        assert!(async_fence_from_env(Some("1")));
        assert!(async_fence_from_env(Some("")));
        assert!(!async_fence_from_env(Some("0")));
    }

    /// The fallback line is emitted once per flag, then suppressed for every later failure.
    #[test]
    fn fallback_is_logged_once() {
        use super::log_fallback_once;
        use std::sync::atomic::AtomicBool;
        let logged = AtomicBool::new(false);
        assert!(log_fallback_once(&logged, "first"));
        assert!(!log_fallback_once(&logged, "second"));
        assert!(!log_fallback_once(&logged, "third"));
    }

    #[test]
    fn early_log_fires_on_first_send_then_every_600th() {
        use super::early_log_due;
        assert!(early_log_due(0));
        assert!(!early_log_due(1));
        assert!(!early_log_due(599));
        assert!(early_log_due(600));
        assert!(early_log_due(1200));
    }
}
