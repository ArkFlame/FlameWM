use super::*;
use smithay::reexports::wayland_server::backend::ObjectId;

/// What an invalidation actually invalidates, ordered from least to most work (§8.1).
/// A client commit normally stops at `SurfaceLocalPixels`; only a genuine shell change
/// (`StructuralScene` / `FullRepaint`) asks the control service to rebuild the mirror.
#[allow(dead_code)] // Categories other lanes adopt through `invalidate` (§8.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum InvalidationKind {
    NoDamage,
    CursorOnly,
    SurfaceLocalPixels,
    Geometry,
    Decoration,
    Overlay,
    Output,
    StructuralScene,
    FullRepaint,
}

/// Why the change happened. Carried with every invalidation so dedup cannot confuse a
/// buffer repaint with a frame-callback answer or a subsurface position change.
#[allow(dead_code)] // `Structural` is for other owners' structural invalidations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InvalidationReason {
    NoOp,
    CursorImage,
    BufferOrDamage,
    FrameCallback,
    SubsurfaceSync,
    /// Opaque/input region, transform, scale or buffer offset changed without damage.
    ProtocolState,
    GeometryChange,
    Hidden,
    Structural,
}

/// Stable identity of the changed thing. Surface and window ids stay valid for the life of
/// the resource, so repeated invalidations of one thing compare equal across commits.
#[allow(dead_code)] // Window/output/scene identities are for other owners' invalidations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InvalidationTarget {
    Surface(ObjectId),
    Window(WindowId),
    Output(String),
    Cursor,
    Scene,
}

/// Old and new bounds in buffer pixels, as `(x, y, width, height)`. `None` when the change
/// has no meaningful rectangle (cursor image, structural change, no-op).
pub(crate) type InvalidationBounds = Option<(i32, i32, i32, i32)>;

/// One invalidation: stable identity, old/new bounds, reason and a monotonically assigned
/// revision. Construction does not schedule work; [`State::invalidate`] picks the scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Invalidation {
    pub kind: InvalidationKind,
    pub target: InvalidationTarget,
    pub reason: InvalidationReason,
    pub old_bounds: InvalidationBounds,
    pub new_bounds: InvalidationBounds,
    /// Resolved only for invalidations that can actually be delayed. `None` on every pixel
    /// commit, so the visibility/occlusion authority is never consulted for those.
    pub visibility: Option<Visibility>,
    #[allow(dead_code)] // Assigned here; observers consume the revision for change proofs.
    pub revision: u64,
}

/// Narrowest repaint path available today. Per-output repaint (LABWC-02/SWAY-04) needs
/// `state/frame_pacing.rs`, which this lane does not own; `Output` therefore uses the
/// scene path while carrying its output identity for the owning lane to consume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RepaintScope {
    None,
    Cursor,
    Scene,
    Mirror,
}

/// Whether the changed owner has a visible primary output. Derived from the window model and its
/// occlusion authority inside this module; unknown targets stay `Visible` so no repaint is ever
/// delayed on a guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Visibility {
    Visible,
    Offscreen,
    Occluded,
}

/// KWin delays repaints for items that are not the repaint driver (`renderloop.cpp:290-299`,
/// `213-221`). FlameWM applies that only to structural/overlay scene work whose owner has no
/// visible pixels: visible input latency, frame callbacks, buffer release, lock and screencopy are
/// untouched. One 30 Hz tick is the bounded delay; `None` means paint on this loop turn.
pub(crate) fn delay_offscreen_invalidation(
    kind: InvalidationKind,
    visibility: Visibility,
    locked: bool,
    screencopy_pending: bool,
) -> Option<Duration> {
    if locked || screencopy_pending || visibility == Visibility::Visible {
        return None;
    }
    if matches!(
        kind,
        InvalidationKind::Overlay
            | InvalidationKind::StructuralScene
            | InvalidationKind::FullRepaint
    ) {
        Some(Duration::from_millis(33))
    } else {
        None
    }
}

pub(crate) const fn invalidation_scope(kind: InvalidationKind) -> RepaintScope {
    match kind {
        InvalidationKind::NoDamage => RepaintScope::None,
        InvalidationKind::CursorOnly => RepaintScope::Cursor,
        InvalidationKind::SurfaceLocalPixels
        | InvalidationKind::Geometry
        | InvalidationKind::Decoration
        | InvalidationKind::Overlay
        | InvalidationKind::Output => RepaintScope::Scene,
        InvalidationKind::StructuralScene | InvalidationKind::FullRepaint => RepaintScope::Mirror,
    }
}

/// Whether an invalidation can take the bounded offscreen delay. Only structural/overlay work
/// owned by a window can; this gate runs before any `WlSurface::from_id`, window scan or
/// occlusion computation, so ordinary pixel-commit invalidations do zero visibility work.
pub(crate) const fn invalidation_can_be_delayed(
    kind: InvalidationKind,
    target: &InvalidationTarget,
) -> bool {
    matches!(
        kind,
        InvalidationKind::Overlay
            | InvalidationKind::StructuralScene
            | InvalidationKind::FullRepaint
    ) && matches!(
        target,
        InvalidationTarget::Surface(_) | InvalidationTarget::Window(_)
    )
}

/// True when the change alters a field the control mirror publishes (window geometry,
/// decorations or the scene topology). `control::after_dispatch` syncs the mirror only when
/// `mirror_dirty` is set, so those invalidations owe `request_full_redraw`, not just a paint.
/// A `SurfaceLocalPixels` commit changes textures only; the mirror must stay untouched.
pub(crate) const fn invalidation_refreshes_mirror(kind: InvalidationKind) -> bool {
    matches!(
        kind,
        InvalidationKind::Geometry
            | InvalidationKind::Decoration
            | InvalidationKind::StructuralScene
            | InvalidationKind::FullRepaint
    )
}

/// True when `next` changes nothing that the already-owed repaint does not cover. Dedup is
/// only applied while a repaint is outstanding, so an identical invalidation after a paint
/// still requests a fresh one instead of being swallowed by a stale record.
pub(crate) fn invalidation_is_noop(
    last: Option<&Invalidation>,
    next: &Invalidation,
    repaint_owed: bool,
) -> bool {
    repaint_owed
        && last.is_some_and(|last| {
            last.kind == next.kind
                && last.target == next.target
                && last.reason == next.reason
                && last.old_bounds == next.old_bounds
                && last.new_bounds == next.new_bounds
        })
}

/// Resolve an invalidation target against the same visibility and occlusion authorities the
/// painter uses. A surface with no window (layer, cursor, unknown) is treated as visible: an
/// unproven offscreen claim must never delay real input.
fn invalidation_visibility(state: &State, invalidation: &Invalidation) -> Visibility {
    let window = match &invalidation.target {
        InvalidationTarget::Window(id) => Some(*id),
        InvalidationTarget::Surface(id) => {
            use smithay::reexports::wayland_server::Resource as _;
            smithay::reexports::wayland_server::protocol::wl_surface::WlSurface::from_id(
                &state.display,
                id.clone(),
            )
            .ok()
            .and_then(|surface| state.window_for_surface(&surface))
        }
        _ => None,
    };
    let Some(id) = window else {
        return Visibility::Visible;
    };
    let Some(window) = state.model.get(id) else {
        return Visibility::Visible;
    };
    if window.minimized || window.workspace != state.model.current_workspace() {
        return Visibility::Offscreen;
    }
    let visible: Vec<(WindowId, crate::model::Rect)> = state
        .model
        .visible_top_first_iter()
        .filter_map(|id| state.model.get(id).map(|window| (id, window.rect)))
        .collect();
    if crate::model::occlusion::occluded(&visible).contains(&id) {
        Visibility::Occluded
    } else {
        Visibility::Visible
    }
}

thread_local! {
    /// One delayed repaint at a time on this single compositor thread.
    static OFFSCREEN_PAINT_TIMER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Claims the single offscreen-paint slot: the first caller wins, later callers are coalesced
/// until the timer fires (or fails and releases it). Pure over the cell so the once-only rule
/// can be tested without constructing a `State` or arming a calloop timer.
fn claim_offscreen_paint_slot(armed: &std::cell::Cell<bool>) -> bool {
    !armed.replace(true)
}

/// Releases the slot when the delayed paint fires or its timer cannot be armed.
fn release_offscreen_paint_slot(armed: &std::cell::Cell<bool>) {
    armed.set(false);
}

impl State {
    /// Records an invalidation and applies its narrowest repaint. Returns `false` when it
    /// was coalesced into an earlier identical invalidation (no new work was scheduled).
    pub(crate) fn invalidate(&self, invalidation: Invalidation) -> bool {
        let repaint_owed =
            self.redraw_dirty.get() || self.scene_dirty.get() || self.mirror_dirty.get();
        if invalidation_is_noop(
            self.last_invalidation.borrow().as_ref(),
            &invalidation,
            repaint_owed,
        ) {
            return false;
        }
        let revision = self.invalidation_revision.get() + 1;
        self.invalidation_revision.set(revision);
        let mut record = invalidation;
        record.revision = revision;
        // Compute the scope from the kind before moving `record` into the coalescing slot:
        // `Invalidation` owns a `String` target and is deliberately not `Copy`.
        let scope = invalidation_scope(record.kind);
        let refreshes_mirror = invalidation_refreshes_mirror(record.kind);
        // Offscreen/occluded structural work is the only case KWin-style repaint delay is safe:
        // the state change itself (including the control mirror) is still published now. The
        // visibility authority is consulted only for delayable kinds/targets and only when no
        // lock or screencopy forbids the delay: every commit invalidation skips it entirely.
        let locked = self.session_locked;
        let screencopy_pending = !self.screencopy_pending.is_empty();
        let visibility = if !locked
            && !screencopy_pending
            && invalidation_can_be_delayed(record.kind, &record.target)
        {
            Some(invalidation_visibility(self, &record))
        } else {
            None
        };
        record.visibility = visibility;
        *self.last_invalidation.borrow_mut() = Some(record.clone());
        if let Some(wait) = visibility.and_then(|visibility| {
            delay_offscreen_invalidation(record.kind, visibility, locked, screencopy_pending)
        }) {
            if refreshes_mirror {
                self.mirror_dirty.set(true);
            }
            self.defer_offscreen_paint(wait);
            return true;
        }
        match scope {
            RepaintScope::None => {}
            RepaintScope::Cursor => self.request_cursor_paint(),
            RepaintScope::Scene if refreshes_mirror => {
                // Mirror-derived geometry/decoration changed: publish it before the paint.
                self.request_full_redraw();
            }
            RepaintScope::Scene => self.request_paint(),
            RepaintScope::Mirror => self.request_redraw(),
        }
        true
    }

    /// Asks for a complete repaint of the tty backend: sets the coalescing dirty flag and pings the
    /// wake pipe, so the frame happens on the next loop turn instead of waiting for an unrelated
    /// event. Any number of calls before one paint cost a single frame.
    pub fn request_full_redraw(&self) {
        self.mirror_dirty.set(true);
        self.request_paint();
    }

    /// Repaint only: the frame has to show new pixels (pointer motion moves the cursor), but nothing
    /// the shell mirror reports has changed.
    pub fn request_paint(&self) {
        self.scene_dirty.set(true);
        self.request_cursor_paint();
    }

    /// Repaint for pointer motion only: the scene is unchanged, so the paint may reuse it and move the
    /// cursor element. The caller guarantees nothing else it draws changed (hover included).
    pub fn request_cursor_paint(&self) {
        // Pointer resize motion arrives at input rate and every paint is a full scene rebuild with
        // backdrop capture and blur. Gate those requests to 60/s with a trailing edge (port of
        // `flamewm-wm-x11/src/wm/resize_raster.rs`): the newest geometry still lands after motion
        // stops, so visuals and final geometry are unchanged.
        // The same gate is the hard ceiling for every scene rebuild (hover, popups, animations): a
        // pending scene repaint is never issued more than 60 times a second, and the newest state
        // still lands on the trailing edge. Cursor-only motion with a clean scene stays unpaced.
        if matches!(self.grab, Some(Grab::Resize { .. })) || self.scene_dirty.get() {
            let now = std::time::Instant::now();
            let mut gate = self.resize_pacing.get();
            gate.set_interval(self.paint_interval());
            let decision = gate.note(now, ());
            self.resize_pacing.set(gate);
            if let super::resize_pacing::PaintDecision::Wait(due) = decision {
                self.arm_resize_paint_timer(due.saturating_duration_since(now));
                return;
            }
        }
        self.redraw_dirty.set(true);
        self.request_winit_frame();
        self.ping_drm();
    }

    /// Minimum spacing of scene repaints: one output refresh, never faster than 60/s. A 144 Hz panel
    /// gains nothing from rebuilding the scene faster than a person can see it change, and a slow
    /// CPU pays for every rebuild; cursor-only motion is not gated and still tracks at input rate.
    fn paint_interval(&self) -> Duration {
        let refresh_mhz = self
            .output
            .current_mode()
            .map_or(60_000, |mode| mode.refresh)
            .clamp(30_000, 60_000);
        Duration::from_micros(1_000_000_000 / u64::try_from(refresh_mhz).unwrap_or(60_000))
    }

    /// Pings the tty backend; a closed source only reports an error, which is nothing the
    /// compositor can act on. The ping coalesces in the kernel.
    fn ping_drm(&self) {
        if let Some(waker) = self.drm_waker.as_ref() {
            let () = waker.borrow_mut().ping();
        }
    }

    /// Arms one bounded timer so a paced resize request still gets its trailing paint even when no
    /// other event wakes the loop. Idle time never arms a timer (`remaining` is `None` then).
    pub(super) fn arm_resize_paint_timer(&self, wait: Duration) {
        if self.resize_paint_timer_armed.replace(true) {
            return;
        }
        let armed = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(wait),
            |_, (), state| {
                let _span = crate::profile::timer();
                state.resize_paint_timer_armed.set(false);
                let mut gate = state.resize_pacing.get();
                let now = std::time::Instant::now();
                if gate.remaining(now).is_some_and(|left| left.is_zero()) {
                    let _ = gate.take_due(now);
                }
                state.resize_pacing.set(gate);
                state.redraw_dirty.set(true);
                state.request_winit_frame();
                state.ping_drm();
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if armed.is_err() {
            self.resize_paint_timer_armed.set(false);
            // Without a timer, fall back to the unpaced paint rather than lose the last frame.
            self.redraw_dirty.set(true);
            self.request_winit_frame();
            self.ping_drm();
        }
    }

    /// One bounded trailing paint for an offscreen/occluded structural change. The model state is
    /// already current when this is called; only the repaint moves to the next 30 Hz tick, and a
    /// failed timer falls straight back to an immediate paint so the final state is never lost.
    pub(crate) fn defer_offscreen_paint(&self, wait: Duration) {
        if !OFFSCREEN_PAINT_TIMER.with(claim_offscreen_paint_slot) {
            return;
        }
        let inserted = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(wait),
            |_, (), state| {
                OFFSCREEN_PAINT_TIMER.with(release_offscreen_paint_slot);
                state.scene_dirty.set(true);
                state.redraw_dirty.set(true);
                state.request_winit_frame();
                state.ping_drm();
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if inserted.is_err() {
            OFFSCREEN_PAINT_TIMER.with(release_offscreen_paint_slot);
            self.scene_dirty.set(true);
            self.request_paint();
        }
    }

    /// Defers a full-scene build that the tty build budget refused. The scene change stays owed
    /// (`scene_dirty` is set again, so nothing is dropped) and the paced timer wakes the loop after
    /// `wait` to try the build again.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn defer_scene_build(&self, wait: Duration) {
        self.scene_dirty.set(true);
        self.arm_resize_paint_timer(wait);
    }

    /// True when the host window draws the pointer itself: a named theme cursor (or none). Client
    /// cursor surfaces stay software-drawn. Pointer motion then needs no frame at all.
    pub fn host_draws_pointer_status(status: &CursorImageStatus) -> bool {
        matches!(
            status,
            CursorImageStatus::Named(_) | CursorImageStatus::Hidden
        )
    }

    /// Recomputes [`Self::cursor_status`]: a decoration resize cursor under the pointer wins over
    /// the client's request, which is kept so leaving the handle restores it.
    pub fn refresh_cursor_status(&mut self) {
        let wanted = match self.decor_cursor {
            Some(icon) => CursorImageStatus::Named(icon),
            None => self.client_cursor_status.clone(),
        };
        if wanted != self.cursor_status {
            self.cursor_status = wanted;
            self.sync_host_cursor();
            // A pointer image change moves no window: the cursor elements are rebuilt on every paint, so
            // the cursor-only repaint shows the new image without rebuilding the scene.
            self.request_cursor_paint();
        }
    }

    /// True when `surface` is the client's current pointer image. Its commits change only the cursor,
    /// so they take the cursor-only repaint instead of a full scene rebuild.
    pub fn is_client_cursor_surface(&self, surface: &WlSurface) -> bool {
        matches!(&self.client_cursor_status, CursorImageStatus::Surface(current) if current == surface)
    }

    /// Nested winit only: mirrors the pointer image onto the host window. A surface or hidden
    /// cursor hides the host pointer; the software cursor then draws the surface, if any.
    pub fn sync_host_cursor(&self) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let window = backend.window();
        match &self.cursor_status {
            CursorImageStatus::Named(icon) => {
                window.set_cursor_visible(true);
                window.set_cursor(*icon);
            }
            CursorImageStatus::Hidden | CursorImageStatus::Surface(_) => {
                window.set_cursor_visible(false);
            }
        }
    }

    /// Installs the tty wake pipe. Called once by `drm::init`; the nested backend never sets it.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn set_drm_waker(&mut self, waker: Ping) {
        self.drm_waker = Some(RefCell::new(waker));
    }

    /// True while a repaint is outstanding. The tty backend uses it to know that a client frame
    /// callback wants a frame even before the scene is rebuilt.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn redraw_pending(&self) -> bool {
        self.redraw_dirty.get()
    }

    /// Consumes the pending request: the paint that takes it is the one that answers it.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn take_redraw(&self) -> bool {
        let taken = self.redraw_dirty.replace(false);
        if taken {
            self.last_invalidation.borrow_mut().take();
        }
        taken
    }

    /// Consumes the scene-change flag: true when the next paint must rebuild every element.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn take_scene_dirty(&self) -> bool {
        let taken = self.scene_dirty.replace(false);
        if taken {
            self.last_invalidation.borrow_mut().take();
        }
        taken
    }

    /// Consumes the mirror-change flag set by `request_full_redraw`.
    pub fn take_mirror_dirty(&self) -> bool {
        let taken = self.mirror_dirty.replace(false);
        if taken {
            self.last_invalidation.borrow_mut().take();
        }
        taken
    }

    /// Records that the loop has to end as a startup failure (the tty backend's first-frame
    /// deadline calls this before stopping the loop). `main` reads it afterwards and exits non-zero,
    /// so the backend is torn down and the console comes back instead of a dead black VT.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn report_startup_failure(&self, reason: &'static str) {
        self.startup_failure.set(Some(reason));
    }

    /// The startup failure recorded during the run, if any.
    pub fn startup_failure(&self) -> Option<&'static str> {
        self.startup_failure.get()
    }

    /// True while the session still owes a desktop: autostart clients are configured but `XWayland`
    /// never became ready, so nothing can ever map a window.
    ///
    /// The first frame is presented before `XWayland` is even spawned, and it only ever contains the
    /// clear colour plus the cursor, so a completed flip is no evidence that a desktop will appear.
    /// This is the condition the post-present content deadline watches.
    pub fn desktop_pending(&self) -> bool {
        self.xwm.is_none() && !self.autostart.is_empty()
    }

    pub fn request_redraw(&self) {
        self.request_full_redraw();
    }

    /// Repaint for a pointer move that changed no scene pixels. Nested with a host-drawn pointer the
    /// host window moves its own cursor, so the move needs no frame at all; everything else takes
    /// the cursor repaint (`request_cursor_paint`).
    pub fn request_pointer_motion_paint(&self) {
        let host_draws =
            self.backend.is_some() && Self::host_draws_pointer_status(&self.cursor_status);
        if pointer_motion_needs_frame(host_draws, matches!(self.grab, Some(Grab::Resize { .. }))) {
            self.request_cursor_paint();
        }
    }

    /// Asks the nested window for a frame, at most one per [`WINIT_FRAME_INTERVAL`]. Pointer
    /// motion arrives at input rate and every frame is a full software repaint, so a burst of
    /// requests inside one interval collapses into a single timer-driven redraw.
    fn request_winit_frame(&self) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let now = std::time::Instant::now();
        let Some(last) = self.winit_frame_at.get() else {
            return backend.window().request_redraw();
        };
        let elapsed = now.duration_since(last);
        if elapsed >= WINIT_FRAME_INTERVAL {
            return backend.window().request_redraw();
        }
        if self.winit_frame_armed.replace(true) {
            return;
        }
        let armed = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(
                WINIT_FRAME_INTERVAL.saturating_sub(elapsed),
            ),
            |_, (), state| {
                let _span = crate::profile::timer();
                state.winit_frame_armed.set(false);
                if let Some(backend) = state.backend.as_ref() {
                    backend.window().request_redraw();
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if armed.is_err() {
            self.winit_frame_armed.set(false);
            backend.window().request_redraw();
        }
    }

    /// Records that the nested window has just painted, starting the next pacing interval.
    pub fn note_winit_frame(&self) {
        self.winit_frame_at.set(Some(std::time::Instant::now()));
    }
}

/// Whether a pointer move that changes no scene pixels still owes the window a frame. A host-drawn
/// pointer in the nested window needs none (the host moves its own cursor); a resize grab keeps
/// its paced repaint.
pub(crate) const fn pointer_motion_needs_frame(host_draws: bool, resizing: bool) -> bool {
    resizing || !host_draws
}

#[cfg(test)]
mod pointer_motion_frame_tests {
    use super::pointer_motion_needs_frame;

    #[test]
    fn host_drawn_pointer_motion_needs_no_frame() {
        assert!(!pointer_motion_needs_frame(true, false));
    }

    #[test]
    fn software_cursor_motion_still_needs_a_frame() {
        assert!(pointer_motion_needs_frame(false, false));
    }

    #[test]
    fn resize_motion_keeps_its_paced_frame_even_with_host_pointer() {
        assert!(pointer_motion_needs_frame(true, true));
    }
}

#[cfg(test)]
mod invalidation_tests {
    use super::{
        Invalidation, InvalidationKind, InvalidationReason, InvalidationTarget, RepaintScope,
        Visibility, claim_offscreen_paint_slot, delay_offscreen_invalidation,
        invalidation_can_be_delayed, invalidation_is_noop, invalidation_refreshes_mirror,
        invalidation_scope, release_offscreen_paint_slot,
    };
    use smithay::reexports::wayland_server::backend::ObjectId;

    fn invalidation(
        kind: InvalidationKind,
        reason: InvalidationReason,
        bounds: Option<(i32, i32, i32, i32)>,
    ) -> Invalidation {
        Invalidation {
            kind,
            target: InvalidationTarget::Surface(ObjectId::null()),
            reason,
            old_bounds: None,
            new_bounds: bounds,
            visibility: None,
            revision: 0,
        }
    }

    #[test]
    fn each_category_takes_only_its_own_repaint_scope() {
        assert_eq!(
            invalidation_scope(InvalidationKind::NoDamage),
            RepaintScope::None
        );
        assert_eq!(
            invalidation_scope(InvalidationKind::CursorOnly),
            RepaintScope::Cursor
        );
        for kind in [
            InvalidationKind::SurfaceLocalPixels,
            InvalidationKind::Geometry,
            InvalidationKind::Decoration,
            InvalidationKind::Overlay,
            InvalidationKind::Output,
        ] {
            assert_eq!(invalidation_scope(kind), RepaintScope::Scene, "{kind:?}");
        }
        for kind in [
            InvalidationKind::StructuralScene,
            InvalidationKind::FullRepaint,
        ] {
            assert_eq!(invalidation_scope(kind), RepaintScope::Mirror, "{kind:?}");
        }
    }

    /// `control::after_dispatch` rebuilds the mirror only when `mirror_dirty` is set. Only
    /// mirror-derived fields route through `request_full_redraw`; a surface pixel commit,
    /// including a buffer resize, must not publish a mirror snapshot.
    #[test]
    fn mirror_is_refreshed_only_for_mirror_derived_invalidations() {
        for kind in [
            InvalidationKind::SurfaceLocalPixels,
            InvalidationKind::CursorOnly,
            InvalidationKind::Overlay,
        ] {
            assert!(!invalidation_refreshes_mirror(kind), "{kind:?}");
        }
        for kind in [
            InvalidationKind::Geometry,
            InvalidationKind::Decoration,
            InvalidationKind::StructuralScene,
            InvalidationKind::FullRepaint,
        ] {
            assert!(invalidation_refreshes_mirror(kind), "{kind:?}");
            assert_ne!(invalidation_scope(kind), RepaintScope::None, "{kind:?}");
        }
    }

    #[test]
    fn identical_work_is_coalesced_only_while_a_paint_is_owed() {
        let first = invalidation(
            InvalidationKind::SurfaceLocalPixels,
            InvalidationReason::BufferOrDamage,
            Some((0, 0, 32, 32)),
        );
        let same = first.clone();
        assert!(invalidation_is_noop(Some(&first), &same, true));
        // With no paint outstanding the same invalidation must still schedule one.
        assert!(!invalidation_is_noop(Some(&first), &same, false));
        // No earlier invalidation is never a no-op.
        assert!(!invalidation_is_noop(None, &same, true));
    }

    #[test]
    fn different_bounds_reason_or_target_are_not_coalesced() {
        let first = invalidation(
            InvalidationKind::SurfaceLocalPixels,
            InvalidationReason::BufferOrDamage,
            Some((0, 0, 32, 32)),
        );
        let moved = invalidation(
            InvalidationKind::SurfaceLocalPixels,
            InvalidationReason::BufferOrDamage,
            Some((0, 0, 64, 64)),
        );
        assert!(!invalidation_is_noop(Some(&first), &moved, true));
        let other_reason = invalidation(
            InvalidationKind::SurfaceLocalPixels,
            InvalidationReason::FrameCallback,
            Some((0, 0, 32, 32)),
        );
        assert!(!invalidation_is_noop(Some(&first), &other_reason, true));
        let other_target = Invalidation {
            target: InvalidationTarget::Window(7),
            ..first.clone()
        };
        assert!(!invalidation_is_noop(Some(&first), &other_target, true));
    }

    /// Every surface-commit kind is rejected by the pure gate before `invalidate` can call the
    /// visibility authority (WlSurface lookup + O(toplevels) window scan + occlusion sort).
    #[test]
    fn pixel_commit_invalidations_never_consult_visibility() {
        let surface = InvalidationTarget::Surface(ObjectId::null());
        for kind in [
            InvalidationKind::NoDamage,
            InvalidationKind::CursorOnly,
            InvalidationKind::SurfaceLocalPixels,
            InvalidationKind::Geometry,
            InvalidationKind::Decoration,
            InvalidationKind::Output,
        ] {
            assert!(
                !invalidation_can_be_delayed(kind, &surface),
                "{kind:?} must not consult visibility"
            );
        }
        for kind in [
            InvalidationKind::Overlay,
            InvalidationKind::StructuralScene,
            InvalidationKind::FullRepaint,
        ] {
            assert!(invalidation_can_be_delayed(kind, &surface), "{kind:?}");
            assert!(invalidation_can_be_delayed(
                kind,
                &InvalidationTarget::Window(7)
            ));
            for target in [
                InvalidationTarget::Cursor,
                InvalidationTarget::Scene,
                InvalidationTarget::Output("eDP-1".into()),
            ] {
                assert!(
                    !invalidation_can_be_delayed(kind, &target),
                    "{kind:?} {target:?}"
                );
            }
        }
    }

    /// The real timer path claims this slot once: a burst of offscreen invalidations schedules
    /// one trailing paint, and the fire path releases it so a later change can schedule another.
    #[test]
    fn offscreen_paint_slot_is_claimed_once_and_reset_on_fire() {
        let armed = std::cell::Cell::new(false);
        assert!(claim_offscreen_paint_slot(&armed));
        assert!(!claim_offscreen_paint_slot(&armed));
        assert!(!claim_offscreen_paint_slot(&armed));
        release_offscreen_paint_slot(&armed);
        assert!(claim_offscreen_paint_slot(&armed));
    }

    /// A visible structural change paints now; only offscreen/occluded structural work takes one
    /// bounded 33 ms trailing repaint. Lock and screencopy never take the delay.
    #[test]
    fn offscreen_structural_invalidations_are_delayed_once() {
        for kind in [
            InvalidationKind::Overlay,
            InvalidationKind::StructuralScene,
            InvalidationKind::FullRepaint,
        ] {
            assert_eq!(
                delay_offscreen_invalidation(kind, Visibility::Visible, false, false),
                None
            );
            let wait = delay_offscreen_invalidation(kind, Visibility::Occluded, false, false);
            assert_eq!(wait, Some(std::time::Duration::from_millis(33)));
            assert_eq!(
                delay_offscreen_invalidation(kind, Visibility::Offscreen, true, false),
                None
            );
            assert_eq!(
                delay_offscreen_invalidation(kind, Visibility::Offscreen, false, true),
                None
            );
        }
        assert_eq!(
            delay_offscreen_invalidation(
                InvalidationKind::SurfaceLocalPixels,
                Visibility::Offscreen,
                false,
                false
            ),
            None
        );
    }
}
