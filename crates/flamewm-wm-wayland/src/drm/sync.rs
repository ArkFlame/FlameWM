use super::fence_tracker::{FencePoll, classify_readiness};
use super::*;
use calloop::generic::Generic;
use calloop::{Interest, Mode as CalloopMode, PostAction, RegistrationToken};
use smithay::backend::renderer::sync::Fence;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{Blocker, BlockerState, add_blocker, with_states};
use smithay::wayland::drm_syncobj::{
    DrmSyncPointBlocker, DrmSyncPointSource, DrmSyncobjCachedState,
};
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

thread_local! {
    /// Sources generated during a commit, registered once the DRM loop is available.
    static PENDING_SYNCOBJ: RefCell<Vec<(WlSurface, DrmSyncPointSource, Arc<AtomicBool>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Smithay's `DrmSyncPointBlocker` reports `Released` only when its eventfd source runs. If the
/// source cannot be registered, a plain blocker would stay `Pending` and freeze the client's
/// transaction forever. This wrapper keeps Smithay's blocker for the normal path and exposes an
/// explicit release override for the failure path, which degrades that frame to implicit sync.
struct RescuableBlocker {
    inner: DrmSyncPointBlocker,
    released: Arc<AtomicBool>,
}

impl Blocker for RescuableBlocker {
    fn state(&self) -> BlockerState {
        rescuable_state(self.released.load(Ordering::SeqCst), self.inner.state())
    }
}

fn rescuable_state(released: bool, inner: BlockerState) -> BlockerState {
    if released {
        BlockerState::Released
    } else {
        inner
    }
}

/// Called from the compositor commit handler. A committed acquire point becomes a Smithay
/// transaction `Blocker`, so the buffer's pending state is applied only after the fence signals;
/// the eventfd source is kept alive in the loop and released when it fires. If eventfd waits are
/// unavailable we attach nothing and Smithay's implicit EGLFence path remains authoritative.
pub(crate) fn on_commit(surface: &WlSurface) {
    let Some(point) = with_states(surface, |states| {
        let mut guard = states.cached_state.get::<DrmSyncobjCachedState>();
        guard.current().acquire_point.clone()
    }) else {
        return;
    };
    if point.is_signaled() {
        return;
    }
    let Ok((blocker, source)) = point.generate_blocker() else {
        return;
    };
    let released = Arc::new(AtomicBool::new(false));
    add_blocker(
        surface,
        RescuableBlocker {
            inner: blocker,
            released: Arc::clone(&released),
        },
    );
    PENDING_SYNCOBJ.with(|pending| {
        pending
            .borrow_mut()
            .push((surface.clone(), source, released))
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
        if let Err(error) = handle.insert_source(source, move |_, _, state| {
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
            eprintln!(
                "flamewm-wayland: syncobj acquire source not armed, using implicit sync: {error}"
            );
        }
    }
}

/// Records one successful paint in this output's journal and returns its bounded fence budget.
/// A sub-millisecond vblank disables the estimate rather than letting `estimate` clamp an empty
/// range; an empty journal keeps the fixed [`SYNC_WAIT_BUDGET`].
pub(super) fn render_budget(
    journal: &mut RenderTimeJournal,
    elapsed: Duration,
    vblank: Duration,
) -> Duration {
    journal.add(elapsed);
    let estimate = if vblank < Duration::from_millis(1) {
        None
    } else {
        journal.estimate(vblank, false)
    };
    // A GPU that needs up to one full refresh must be waited for (the frame then still makes this
    // vblank); deferring to a fixed 16 ms retry would miss it and halve the presented rate.
    sync_wait_budget(estimate).max(vblank.min(Duration::from_millis(50)))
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
        eprintln!(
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
    Watch(OwnedFd),
    /// No exportable fence (no native fence support, or an unexpected fence type): the bounded
    /// legacy [`frame_sync_wait`] decides this frame only.
    Legacy,
}

/// Opt-in switch for the loop-watched render fence (`FLAMEWM_ASYNC_FENCE=1`). Off by default.
pub(super) fn async_fence_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_ASYNC_FENCE").is_ok_and(|v| v == "1"))
}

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
    // After a refused in-fence, frames are waited on instead of queued unsignaled, so smithay exports none.
    if commit_errno::fence_state().must_wait() {
        return FenceGate::Legacy;
    }
    // The loop-watched fence repaints instead of queuing the rendered frame, so a GPU slower than the
    // deadline can keep re-watching and present seconds apart (user report: pointer updating every ~4 s).
    // The bounded legacy wait is the default until the watch is proven on real hardware.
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
        Ok(fd) => FenceGate::Watch(fd),
        Err(error) => {
            eprintln!(
                "flamewm-wayland: render fence export failed, legacy wait this frame: {error}"
            );
            FenceGate::Legacy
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
    use super::{BlockerState, SyncWait, has_pending, rescuable_state, sync_wait_outcome};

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
            rescuable_state(false, BlockerState::Pending),
            BlockerState::Pending
        );
        assert_eq!(
            rescuable_state(true, BlockerState::Pending),
            BlockerState::Released
        );
    }
}
