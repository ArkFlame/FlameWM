use super::*;
use smithay::backend::renderer::sync::Fence;
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{Blocker, BlockerState, add_blocker, with_states};
use smithay::wayland::drm_syncobj::{
    DrmSyncPoint, DrmSyncPointBlocker, DrmSyncPointSource, DrmSyncobjCachedState,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    /// Sources generated during a commit, registered once the DRM loop is available.
    static PENDING_SYNCOBJ: RefCell<Vec<(WlSurface, DrmSyncPoint, DrmSyncPointSource, Arc<AtomicBool>)>> =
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
            .push((surface.clone(), point, source, released))
    });
}

/// Resolve one pending surface against a precomputed output map. Pure so repeated pending sources
/// can be tested without a display or a GPU.
fn matching_index<T: PartialEq>(tops: &[(usize, T)], surface: &T) -> Option<usize> {
    tops.iter()
        .find(|entry| &entry.1 == surface)
        .map(|(index, _)| *index)
}

/// Registers queued commit blockers on the DRM loop. Per-output acquire bookkeeping is set here
/// and retired by the source callback; the source itself is owned by calloop until it fires.
pub(crate) fn drain_pending_sources(
    surfaces: &mut [OutputSurface],
    handle: &LoopHandle<'static, State>,
    drm: &Rc<RefCell<Drm>>,
    state: &mut State,
) {
    let pending = PENDING_SYNCOBJ.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    // The scene is not mutated until the registered callbacks run, so the top surface of every
    // output is invariant across this loop. Resolve it once rather than per pending source.
    let top_surfaces: Vec<(usize, WlSurface)> = surfaces
        .iter()
        .enumerate()
        .filter_map(|(index, out)| {
            crate::scene::fullscreen_top_on(state, &out.output)
                .and_then(|top| state.window_wl_surface(top.id))
                .map(|surface| (index, surface))
        })
        .collect();
    for (surface, point, source, released) in pending {
        let index = matching_index(&top_surfaces, &surface);
        if let Some(out) = index.and_then(|index| surfaces.get_mut(index)) {
            out.pending_acquire = Some(point);
            out.syncobj_wait_registered = true;
        }
        let crtc = index.map(|index| u32::from(surfaces[index].crtc));
        let again = Rc::clone(drm);
        let surface_for_error = surface.clone();
        if let Err(error) = handle.insert_source(source, move |_, _, state| {
            // Clone the handle before taking `&mut State`: the caller's immutable borrow of
            // `state.display` would otherwise overlap with the mutable `blocker_cleared` argument.
            let display = state.display.clone();
            if let Some(client) = surface.client() {
                State::client_compositor_state(&client).blocker_cleared(state, &display);
            }
            if let Some(crtc) = crtc {
                if let Ok(mut d) = again.try_borrow_mut() {
                    if let Some(out) = d
                        .surfaces
                        .iter_mut()
                        .find(|out| u32::from(out.crtc) == crtc)
                    {
                        out.pending_acquire = None;
                        out.syncobj_wait_registered = false;
                    }
                }
            }
            state.request_full_redraw();
            Ok(())
        }) {
            // The blocker is already attached to this surface. Release it explicitly and re-run
            // Smithay's transaction check so the pending buffer is applied via implicit sync
            // instead of leaving the client frozen on a Pending blocker forever.
            released.store(true, Ordering::SeqCst);
            let display = state.display.clone();
            if let Some(client) = surface_for_error.client() {
                State::client_compositor_state(&client).blocker_cleared(state, &display);
            }
            eprintln!(
                "flamewm-wayland: syncobj acquire source not armed, using implicit sync: {error}"
            );
            if let Some(out) = index.and_then(|index| surfaces.get_mut(index)) {
                out.pending_acquire = None;
                out.syncobj_wait_registered = false;
            }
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
    sync_wait_budget(estimate)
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
    use super::{BlockerState, SyncWait, matching_index, rescuable_state, sync_wait_outcome};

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

    /// A source-registration failure releases the already-attached blocker, so the client's
    /// transaction proceeds via implicit sync instead of freezing in `Pending`.
    #[test]
    /// Repeated pending sources reuse the same precomputed map without re-walking the scene.
    #[test]
    fn repeated_pending_sources_resolve_against_one_output_map() {
        let tops = [(0usize, "DP-1"), (1, "HDMI-1"), (2, "eDP-1")];
        assert_eq!(matching_index(&tops, &"HDMI-1"), Some(1));
        assert_eq!(matching_index(&tops, &"HDMI-1"), Some(1));
        assert_eq!(matching_index(&tops, &"none"), None);
    }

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
