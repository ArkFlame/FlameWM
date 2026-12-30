use super::*;
use flamewm_space::{PxRect, Scale};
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

/// Global physical rect `(x, y, w, h)` that one scene paint may change. Callers supply it in the same
/// space as the output rects, already grown by [`CLIENT_OVERFLOW_MARGIN`] where client pixels can spill.
pub(crate) type SceneRect = (i32, i32, i32, i32);

/// What one scene paint is allowed to change. `Full` is the only safe answer whenever the caller did
/// not say where its change landed; `Rect` lets the tty path skip outputs the rect cannot reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SceneDamage {
    Full,
    Rect(SceneRect),
    /// Two to [`SCENE_RECT_CAP`] disjoint rects. A single rect is always `Rect`.
    Rects(RectSet),
}

/// Most rects one paint carries before a pair is joined into its bounding box.
pub(crate) const SCENE_RECT_CAP: usize = 4;

/// Up to [`SCENE_RECT_CAP`] rects one paint may change. Unused slots stay zero so equality holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RectSet {
    len: u8,
    rects: [SceneRect; SCENE_RECT_CAP],
}

impl RectSet {
    const fn empty() -> Self {
        Self {
            len: 0,
            rects: [(0, 0, 0, 0); SCENE_RECT_CAP],
        }
    }

    /// The rects in use.
    pub(crate) fn as_slice(&self) -> &[SceneRect] {
        &self.rects[..usize::from(self.len)]
    }

    /// Adds `rect`. An overlapping pair is joined first; past the cap, the pair whose
    /// bounding box adds the least area is joined. Never more than [`SCENE_RECT_CAP`] rects.
    fn insert(&mut self, rect: SceneRect) {
        let mut buf = [(0, 0, 0, 0); SCENE_RECT_CAP + 1];
        let held = self.as_slice();
        buf[..held.len()].copy_from_slice(held);
        buf[held.len()] = rect;
        let mut n = held.len() + 1;
        while let Some((i, j)) = pick_join(&buf[..n]) {
            buf[i] = rect_union(buf[i], buf[j]);
            buf[j] = buf[n - 1];
            n -= 1;
        }
        let mut rects = [(0, 0, 0, 0); SCENE_RECT_CAP];
        rects[..n].copy_from_slice(&buf[..n]);
        *self = Self {
            len: n as u8,
            rects,
        };
    }
}

/// The next pair to join: an overlapping pair first; past the cap, the pair whose bounding
/// box adds the least area. `None` when the rects are disjoint and within the cap.
fn pick_join(rects: &[SceneRect]) -> Option<(usize, usize)> {
    let n = rects.len();
    let mut cheapest: Option<(i64, usize, usize)> = None;
    for (i, &a) in rects.iter().enumerate() {
        for (j, &b) in rects.iter().enumerate().skip(i + 1) {
            if rects_overlap(a, b) {
                return Some((i, j));
            }
            let added = rect_area(rect_union(a, b)) - rect_area(a) - rect_area(b);
            if cheapest.is_none_or(|(best, _, _)| added < best) {
                cheapest = Some((added, i, j));
            }
        }
    }
    if n > SCENE_RECT_CAP {
        cheapest.map(|(_, i, j)| (i, j))
    } else {
        None
    }
}

/// True when two rects share positive area. Touching edges do not count, as in [`wake_overlaps`].
fn rects_overlap(a: SceneRect, b: SceneRect) -> bool {
    a.0 < b.0.saturating_add(b.2)
        && b.0 < a.0.saturating_add(a.2)
        && a.1 < b.1.saturating_add(b.3)
        && b.1 < a.1.saturating_add(a.3)
}

/// Bounding box of two rects.
fn rect_union(a: SceneRect, b: SceneRect) -> SceneRect {
    let x0 = a.0.min(b.0);
    let y0 = a.1.min(b.1);
    let x1 = a.0.saturating_add(a.2).max(b.0.saturating_add(b.2));
    let y1 = a.1.saturating_add(a.3).max(b.1.saturating_add(b.3));
    (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

fn rect_area(rect: SceneRect) -> i64 {
    i64::from(rect.2) * i64::from(rect.3)
}

/// Calls `f` once per bounded rect of `damage`. `Full` has none.
fn for_each_rect(damage: SceneDamage, mut f: impl FnMut(SceneRect)) {
    match damage {
        SceneDamage::Full => {}
        SceneDamage::Rect(rect) => f(rect),
        SceneDamage::Rects(set) => set.as_slice().iter().copied().for_each(f),
    }
}

/// A rect with no area carries no information about where a change landed, so it degrades to `Full`.
#[allow(dead_code)] // Used by `request_paint_in`, the scoped entry point for the tty callers.
pub(crate) fn rect_damage(rect: SceneRect) -> SceneDamage {
    if rect.2 > 0 && rect.3 > 0 {
        SceneDamage::Rect(rect)
    } else {
        SceneDamage::Full
    }
}

/// Union of two damage records. `Full` absorbs everything. Bounded rects stay apart while
/// they fit in [`SCENE_RECT_CAP`]; a fifth joins the pair whose bounding box adds least
/// area, and overlaps coalesce.
pub(crate) fn merge_scene_damage(current: Option<SceneDamage>, next: SceneDamage) -> SceneDamage {
    match (current, next) {
        (None, next) => next,
        (Some(SceneDamage::Full), _) | (_, SceneDamage::Full) => SceneDamage::Full,
        (Some(held), incoming) => {
            let mut set = RectSet::empty();
            for_each_rect(held, |rect| set.insert(rect));
            for_each_rect(incoming, |rect| set.insert(rect));
            match set.as_slice() {
                [] => SceneDamage::Full,
                [only] => SceneDamage::Rect(*only),
                _ => SceneDamage::Rects(set),
            }
        }
    }
}

/// True when a paint with `damage` can change pixels of the output at `output` (`x, y, w, h`).
/// `Full` reaches every output; a rect reaches the outputs it overlaps, with the same edge rules as
/// [`wake_overlaps`].
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // Used by `scene_damage_skips`, read by drm/mod.rs.
pub(crate) fn output_reached_by(damage: SceneDamage, output: SceneRect) -> bool {
    match damage {
        SceneDamage::Full => true,
        SceneDamage::Rect(rect) => wake_overlaps(output, &[rect]),
        SceneDamage::Rects(set) => wake_overlaps(output, set.as_slice()),
    }
}

/// True when [`State::paint_scene_damage`] has a rect that leaves `output` untouched, so the tty path
/// may skip that output for the scene part of this paint. Anything unknown answers false.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // Consumed by `frame_pacing::scene_owed_to_output` in drm/mod.rs.
pub(crate) fn scene_damage_skips(damage: Option<SceneDamage>, output: SceneRect) -> bool {
    match damage {
        Some(SceneDamage::Full) | None => false,
        Some(damage) => !output_reached_by(damage, output),
    }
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

/// Derives repaint decisions from the `Copy` kind and stamps the revision while moving the
/// record to its owner. Keeping scope derivation ahead of the move lets callers place the
/// record into its slot without cloning the whole invalidation (`Output` owns a `String`).
fn prepare_invalidation(
    mut invalidation: Invalidation,
    revision: u64,
) -> (RepaintScope, bool, Invalidation) {
    let scope = invalidation_scope(invalidation.kind);
    let refreshes_mirror = invalidation_refreshes_mirror(invalidation.kind);
    invalidation.revision = revision;
    (scope, refreshes_mirror, invalidation)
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
        // Scope and mirror decisions come from the `Copy` kind before the non-`Copy` record
        // (it owns a `String` target) moves into the coalescing slot, so no clone is needed.
        let (scope, refreshes_mirror, record) = prepare_invalidation(invalidation, revision);
        // Read before the record moves into the coalescing slot. Flag off: always `Full`.
        let damage = self.scoped_scene_damage(record.kind, &record.target);
        *self.last_invalidation.borrow_mut() = Some(record);
        match (scope, damage) {
            (RepaintScope::None, _) => {}
            (RepaintScope::Cursor, _) => self.request_cursor_paint(),
            (RepaintScope::Scene, damage) => match scene_paint_plan(refreshes_mirror, damage) {
                ScenePaint::Rect(rect) => self.request_paint_in(rect),
                ScenePaint::FullRedraw => self.request_full_redraw(),
                ScenePaint::Full => self.request_paint(),
            },
            (RepaintScope::Mirror, _) => self.request_redraw(),
        }
        true
    }

    /// Damage the scene paint for `kind` on `target` may change. `Full` unless the opt-in flag is set and
    /// the window is known; the window is the commit context for surface pixels, or the target itself.
    fn scoped_scene_damage(
        &self,
        kind: InvalidationKind,
        target: &InvalidationTarget,
    ) -> SceneDamage {
        if !scoped_pixel_paint_enabled() {
            return SceneDamage::Full;
        }
        let window = match target {
            InvalidationTarget::Window(id) => Some(*id),
            InvalidationTarget::Surface(_) => SCENE_CONTEXT.with(std::cell::Cell::get),
            InvalidationTarget::Output(_)
            | InvalidationTarget::Cursor
            | InvalidationTarget::Scene => None,
        };
        // Only a managed window may scope. Its producer (`handlers` pixel_window) is a root-surface
        // content-only commit: no children, state, resize, hidden or cursor, so its pixels stay in the
        // model rect plus halo. Unmanaged surfaces (popup/layer/dock) must not scope: a mixed
        // content+children/state commit reaches `SurfaceLocalPixels` too, and subsurface positions or
        // buffer offsets can move pixels arbitrarily far past `visible_rect` plus 64px (tooltip/popover
        // overflow). With no managed window the rect stays `None` and the damage is `Full`.
        let commit_rect = SCENE_COMMIT_RECT.with(std::cell::Cell::get);
        // The window's damage is converted with the scale of the output it sits on, the same output
        // its home is chosen by. An unmanaged or absent window answers `Full`, which takes no scale.
        let (rect, scale) = if let Some(managed) = window.and_then(|id| self.model.get(id)) {
            let window_rect = (
                managed.rect.x,
                managed.rect.y,
                managed.rect.w,
                managed.rect.h,
            );
            let scale = self.output_scale_for_rect(managed.rect).get();
            // A pixel commit scopes to its own damage; any other window-scoped paint uses the rect.
            let rect = match (kind, commit_rect) {
                (InvalidationKind::SurfaceLocalPixels, Some(rect)) => Some(rect),
                (InvalidationKind::SurfaceLocalPixels, None) => {
                    log_scoped_fallback_once(ScopedFallback::WindowRect);
                    Some(window_rect)
                }
                _ => Some(window_rect),
            };
            (rect, scale)
        } else {
            if kind == InvalidationKind::SurfaceLocalPixels {
                log_scoped_fallback_once(ScopedFallback::Unmanaged);
            }
            (None, self.output_scale())
        };
        scoped_pixel_damage(true, kind, rect, scale)
    }

    /// Ring rect of the desktop marquee as a plain tuple, `None` while hidden.
    fn marquee_ring_rect(&self) -> Option<(i32, i32, i32, i32)> {
        self.desktop_marquee
            .shown_rect()
            .map(|rect| (rect.x, rect.y, rect.w, rect.h))
    }

    /// True when the marquee ring is the same rect the last scene paint drew.
    fn marquee_ring_unchanged(&self) -> bool {
        MARQUEE_PAINTED.with(std::cell::Cell::get) == self.marquee_ring_rect()
    }

    /// Asks for a complete repaint of the tty backend: sets the coalescing dirty flag and pings the
    /// wake pipe, so the frame happens on the next loop turn instead of waiting for an unrelated
    /// event. Any number of calls before one paint cost a single frame.
    pub fn request_full_redraw(&self) {
        self.mirror_dirty.set(true);
        self.request_paint();
    }

    /// Requests a control-mirror refresh without repainting unchanged compositor pixels.
    pub fn request_mirror_sync(&self) {
        self.mirror_dirty.set(true);
    }

    /// Repaint only: the frame has to show new pixels (pointer motion moves the cursor), but nothing
    /// the shell mirror reports has changed.
    pub fn request_paint(&self) {
        // An unscoped request does not say where it changed anything: it owes the whole desktop.
        note_scene_damage(SceneDamage::Full);
        self.request_paint_scoped();
    }

    /// Scene repaint whose changed region is known. `rect` is global physical space, and it must already
    /// include every pixel that can spill out of the changed element (shadow, blur halo). The paint then
    /// only has to reach the outputs the rect overlaps; see [`State::paint_scene_damage`].
    pub fn request_paint_in(&self, rect: SceneRect) {
        note_scene_damage(rect_damage(rect));
        self.request_paint_scoped();
    }

    /// Scene repaint whose changed region is several rects (the pieces of a marquee outline). Each piece
    /// is recorded on its own, so the merge keeps them apart up to [`SCENE_RECT_CAP`] rects.
    pub fn request_paint_in_rects(&self, rects: &[SceneRect]) {
        for &rect in rects {
            note_scene_damage(rect_damage(rect));
        }
        self.request_paint_scoped();
    }

    /// The scene-flag half of a paint request. Callers record damage first; this never widens it.
    fn request_paint_scoped(&self) {
        // The `dispatch_scene` boundary is NOT consumed here: a request only asks for a paint.
        // It is consumed by `take_scene_dirty`, the paint that takes the scene flag and starts
        // the scene rebuild, so the sample covers action dispatch through that handoff.
        self.scene_dirty.set(true);
        note_scene_request();
        #[cfg(feature = "drm")]
        crate::drm::cadence_diag::record_request();
        self.request_cursor_paint();
    }

    /// Damage the paint that last took the scene flag may change. `Full` whenever any unscoped request
    /// was pending; `None` when that paint took no scene flag (cursor-only or idle).
    #[cfg_attr(not(feature = "drm"), allow(dead_code))] // Read once per paint by drm/mod.rs (`scene_damage`).
    pub(crate) fn paint_scene_damage(&self) -> Option<SceneDamage> {
        PAINT_DAMAGE.with(std::cell::Cell::get)
    }

    /// Repaint for pointer motion only: the scene is unchanged, so the paint may reuse it and move the
    /// cursor element. The caller guarantees nothing else it draws changed (hover included).
    pub fn request_cursor_paint(&self) {
        // Pointer resize motion arrives at input rate and every paint is a full scene rebuild with
        // backdrop capture and blur. Gate those requests to the output refresh with a trailing edge (port of
        // `flamewm-wm-x11/src/wm/resize_raster.rs`): the newest geometry still lands after motion
        // stops, so visuals and final geometry are unchanged.
        // A visible ring (move, resize or marquee preview) is paced too: each ring motion is a
        // cursor-slice repaint, one per frame. Everything else repaints at once and is paced by the
        // output's page flip.
        // A pending launch badge is paced like a ring: it bounces once per frame until it retires.
        let ring_visible = self.snap_preview.is_visible()
            || self.desktop_marquee.is_visible()
            || self.launch_badge.borrow().is_animated();
        let resizing = matches!(self.grab, Some(Grab::Resize { .. }));
        if cursor_paint_paced(resizing, ring_visible) {
            let now = std::time::Instant::now();
            let output = self.paced_output();
            let mut gate = self.resize_pacing.get();
            gate.set_interval(self.paint_interval(output));
            let decision = gate.note(now, ());
            if let super::resize_pacing::PaintDecision::Wait(due) = decision {
                // A resize scene rebuild lands on the vblank grid of the output it paints. Every other
                // deadline (ring and cursor) stays exact: see `wait_target`.
                let snap = resizing && self.scene_dirty.get();
                let flip = self.output_grids.borrow().anchor(output);
                let target = gate.wait_target(due, snap, flip);
                self.resize_pacing.set(gate);
                self.arm_resize_paint_timer(target.saturating_duration_since(now));
                return;
            }
            self.resize_pacing.set(gate);
        }
        self.redraw_dirty.set(true);
        self.request_winit_frame();
        self.ping_drm();
    }

    /// The output whose refresh and flip grid pace a repaint: the output that holds the visible
    /// ring's centre. The primary when no ring shows or its centre lies on no output.
    fn paced_output(&self) -> &Output {
        let centre = self
            .desktop_marquee
            .shown_rect()
            .or_else(|| self.snap_preview.rect())
            .map(|rect| (rect.x + rect.w / 2, rect.y + rect.h / 2));
        let Some((x, y)) = centre else {
            return &self.output;
        };
        self.layout_outputs
            .iter()
            .find(|name| {
                let rect = self.output_rect_on(name);
                x >= rect.x && x < rect.x + rect.w && y >= rect.y && y < rect.y + rect.h
            })
            .map_or(&self.output, |name| self.output_handle_ref(name))
    }

    /// Minimum spacing of scene repaints on `output`: one frame of that output's refresh. The ceiling
    /// follows the panel (60, 75, 144 Hz), so a high-refresh output is not capped at 60/s, and a
    /// second output keeps its own rate. A pixel-only game fast-path request rebuilds one window's
    /// run and may follow the faster 360 Hz ceiling. Cursor only motion is not gated by this interval
    /// and still tracks at input rate.
    fn paint_interval(&self, output: &Output) -> Duration {
        let pixel_fast = self.pixel_scene_window().is_some();
        let refresh_mhz = output
            .current_mode()
            .map(|mode| mode.refresh)
            .filter(|mhz| *mhz > 0);
        super::resize_pacing::paced_period(refresh_mhz, pixel_fast)
    }

    /// Output frame clock hook: called once per completed flip of `output` with the flip instant. It
    /// becomes that output's vblank grid anchor, and a trailing paint whose deadline already passed is
    /// served on this flip instead of waiting for the armed timer. Coalesced: a flip with nothing due
    /// costs one gate write and no redraw request.
    // Called from `drm/events.rs` on every VBlank event; that caller exists only with the `drm` feature.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn note_output_flip(&self, output: &Output, at: std::time::Instant) {
        self.output_grids.borrow_mut().note_flip(output, at);
        let mut gate = self.resize_pacing.get();
        let due = gate.take_due(at).is_some();
        self.resize_pacing.set(gate);
        if due {
            self.redraw_dirty.set(true);
            self.request_winit_frame();
            self.ping_drm();
        }
    }

    /// Clear hook for the tty ping source callback. It must run before the callback dispatches,
    /// so a ping raised during dispatch sees the flag down and writes the pipe again.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn clear_drm_ping(&self) {
        DRM_PING_GATE.clear();
    }

    /// Pings the tty backend, but only on the edge where no ping is already outstanding. The ping
    /// source callback clears the gate before it dispatches, so a request raised during dispatch
    /// writes again. A closed source only reports an error, which is nothing the compositor can act on.
    fn ping_drm(&self) {
        if let Some(waker) = self.drm_waker.as_ref()
            && DRM_PING_GATE.request()
        {
            let () = waker.borrow_mut().ping();
        }
    }

    /// Arms one bounded timer so a paced resize request still gets its trailing paint even when no
    /// other event wakes the loop. Idle time never arms a timer (`remaining` is `None` then). Only one
    /// timer is kept: a deadline earlier than the armed one (a ring moved onto a faster output) replaces
    /// it, so the trailing paint never waits for a later deadline.
    pub(super) fn arm_resize_paint_timer(&self, wait: Duration) {
        let deadline = std::time::Instant::now() + wait;
        if let Some((token, armed_for)) = self.resize_paint_timer.take() {
            if armed_for <= deadline {
                self.resize_paint_timer.set(Some((token, armed_for)));
                return;
            }
            self.loop_handle.remove(token);
        }
        let armed = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(wait),
            |_, (), state| {
                let _span = crate::profile::timer();
                let _ = state.resize_paint_timer.take();
                let now = std::time::Instant::now();
                let mut gate = state.resize_pacing.get();
                // Repaint only for a due trailing slot or an owed scene build; any other wake is a
                // no-change tick and must not cost a frame.
                if resize_timer_repaints(gate.remaining(now), state.scene_dirty.get()) {
                    let _ = gate.take_due(now);
                    state.resize_pacing.set(gate);
                    state.redraw_dirty.set(true);
                    state.request_winit_frame();
                    state.ping_drm();
                } else {
                    state.resize_pacing.set(gate);
                }
                // A trailing slot still queued after this wake keeps its own deadline.
                if let Some(left) = state.resize_pacing.get().remaining(now) {
                    state.arm_resize_paint_timer(left);
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        match armed {
            Ok(token) => self.resize_paint_timer.set(Some((token, deadline))),
            Err(_) => {
                // Without a timer, fall back to the unpaced paint rather than lose the last frame.
                self.redraw_dirty.set(true);
                self.request_winit_frame();
                self.ping_drm();
            }
        }
    }

    /// True when the host window draws the pointer itself: a named theme cursor (or none). Client
    /// cursor surfaces stay software-drawn. Pointer motion then needs no frame at all.
    pub fn host_draws_pointer_status(status: &CursorImageStatus) -> bool {
        matches!(
            status,
            CursorImageStatus::Named(_) | CursorImageStatus::Hidden
        )
    }

    /// Recompute the cursor from the active titlebar move, decoration, or client.
    pub fn refresh_cursor_status(&mut self) {
        let titlebar_drag = matches!(
            self.grab,
            Some(Grab::Move {
                titlebar: true,
                activated: true,
                ..
            })
        );
        let wanted = match self.decor_cursor {
            _ if titlebar_drag => CursorImageStatus::Named(CursorIcon::Grabbing),
            Some(icon) => CursorImageStatus::Named(icon),
            None => self.displayed_client_cursor(),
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
    /// The coalescing gate is `DRM_PING_GATE`, not a field here, so `State` keeps its layout.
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
    /// This is where the `dispatch_scene` probe ends: from the dispatched action to the paint
    /// that takes the dirty flag and begins the scene rebuild. (The rebuild itself runs later in
    /// the backend, so this sample does not include its duration.)
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn take_scene_dirty(&self) -> bool {
        // A change of the covering fullscreen window un-hides (or hides) layers whose commits
        // were skipped meanwhile: repaint the whole scene once, in this same paint.
        if self.cover_flipped() {
            self.request_full_redraw();
        }
        let taken = self.scene_dirty.replace(false);
        reset_scene_log();
        // A taken flag hands its accumulated damage to this paint; no scoped record means `Full`, so an
        // unscoped scene change can never be skipped on an output.
        let damage = SCENE_DAMAGE.with(std::cell::Cell::take);
        PAINT_DAMAGE.with(|slot| slot.set(taken.then(|| damage.unwrap_or(SceneDamage::Full))));
        let (sample, rest) = consume_scene_boundary(taken, self.phase_action_at.take());
        self.phase_action_at.set(rest);
        crate::profile::phase_finish("dispatch_scene", sample);
        if taken {
            self.last_invalidation.borrow_mut().take();
            let ring = self.marquee_ring_rect();
            MARQUEE_PAINTED.with(|slot| slot.set(ring));
        }
        taken
    }

    /// Re-arms the scene request a paint took but could not build because every output that would
    /// have drawn it was deferred on an in-flight flip. The vblank that clears `queued` owes the
    /// paint anyway, so this must not ping: a ping here would spin until that vblank. The taken
    /// damage is restored from `PAINT_DAMAGE` (merged with anything requested since the take), and
    /// `pixel_window` keeps the fast-path classification when the request was one window's pixels.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn reowe_taken_scene(&self, pixel_window: Option<WindowId>) {
        let taken = PAINT_DAMAGE
            .with(std::cell::Cell::take)
            .unwrap_or(SceneDamage::Full);
        self.scene_dirty.set(true);
        SCENE_DAMAGE.with(|slot| slot.set(Some(merge_scene_damage(slot.get(), taken))));
        SCENE_LOG.with(|slot| {
            slot.set(match (slot.get(), pixel_window) {
                (PixelScene::Mixed, _) => PixelScene::Mixed,
                (PixelScene::Pixels(seen), Some(window)) if seen == window => {
                    PixelScene::Pixels(window)
                }
                (PixelScene::Clean, Some(window)) => PixelScene::Pixels(window),
                _ => PixelScene::Mixed,
            });
        });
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

/// Whether a repaint is held to the frame interval. Only an interactive resize and a visible ring
/// (move, resize or marquee preview) are: their input rate is far above the refresh. App commits and
/// other scene changes are never held back; each output's page flip already paces them at its own
/// refresh, so a fast monitor is not tied to the primary's.
pub(crate) const fn cursor_paint_paced(resizing: bool, ring_visible: bool) -> bool {
    resizing || ring_visible
}

/// Pure rule for the `dispatch_scene` probe. Returns `(sample_start, remaining_boundary)`:
/// only a paint that actually took the scene flag ends the sample; a paint that found the flag
/// clear keeps the boundary for the paint that will take it.
pub(crate) fn consume_scene_boundary(
    scene_taken: bool,
    boundary: Option<Instant>,
) -> (Option<Instant>, Option<Instant>) {
    if scene_taken {
        (boundary, None)
    } else {
        (None, boundary)
    }
}

/// Pure rule for a resize paint timer wake. Repaints only when the trailing gate slot is due
/// (`remaining` reached zero, so `take_due` will return it) or a scene build is owed
/// (`scene_dirty`: a scene change the next paint has not built). Any other wake, such as a ticking retry while a
/// client still owes an ack, repaints nothing.
pub(crate) fn resize_timer_repaints(remaining: Option<Duration>, scene_owed: bool) -> bool {
    scene_owed || remaining.is_some_and(|left| left.is_zero())
}

#[cfg(test)]
mod resize_timer_tests {
    use super::resize_timer_repaints;
    use std::time::Duration;

    #[test]
    fn a_due_trailing_slot_repaints() {
        assert!(resize_timer_repaints(Some(Duration::ZERO), false));
    }

    #[test]
    fn an_idle_wake_with_nothing_owed_does_not_repaint() {
        assert!(!resize_timer_repaints(None, false));
    }

    #[test]
    fn a_wake_before_the_trailing_deadline_does_not_repaint() {
        assert!(!resize_timer_repaints(
            Some(Duration::from_millis(4)),
            false
        ));
    }

    #[test]
    fn an_owed_scene_build_repaints_even_without_a_due_slot() {
        assert!(resize_timer_repaints(None, true));
        assert!(resize_timer_repaints(Some(Duration::from_millis(4)), true));
    }
}

#[cfg(test)]
mod scene_boundary_tests {
    use super::consume_scene_boundary;
    use std::time::{Duration, Instant};

    #[test]
    fn a_clear_scene_flag_keeps_the_boundary_for_the_paint_that_takes_it() {
        let at = Instant::now();
        assert_eq!(consume_scene_boundary(false, Some(at)), (None, Some(at)));
        assert_eq!(consume_scene_boundary(false, None), (None, None));
    }

    #[test]
    fn the_paint_that_takes_the_scene_flag_ends_the_sample_once() {
        let at = Instant::now() + Duration::from_millis(1);
        assert_eq!(consume_scene_boundary(true, Some(at)), (Some(at), None));
        assert_eq!(consume_scene_boundary(true, None), (None, None));
    }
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
        invalidation_is_noop, invalidation_refreshes_mirror, invalidation_scope,
        prepare_invalidation,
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

    /// No-clone proof: the `Output(String)` target keeps its exact heap buffer through
    /// preparation, and scope decisions derived from the `Copy` kind match the stamped
    /// record, so repaint routing and dedup are unchanged.
    #[test]
    fn preparing_a_record_moves_the_output_target_without_cloning() {
        let invalidation = Invalidation {
            kind: InvalidationKind::Geometry,
            target: InvalidationTarget::Output(String::from("wl_output-7")),
            reason: InvalidationReason::GeometryChange,
            old_bounds: None,
            new_bounds: Some((0, 0, 800, 600)),
            revision: 0,
        };
        let buffer = match &invalidation.target {
            InvalidationTarget::Output(name) => name.as_ptr(),
            _ => unreachable!(),
        };
        let (scope, refreshes_mirror, record) = prepare_invalidation(invalidation, 42);
        assert_eq!(scope, invalidation_scope(record.kind));
        assert_eq!(refreshes_mirror, invalidation_refreshes_mirror(record.kind));
        assert_eq!(record.revision, 42);
        let moved = match &record.target {
            InvalidationTarget::Output(name) => name.as_ptr(),
            _ => unreachable!(),
        };
        // A clone allocates a second String with a different buffer; identical pointers
        // prove the original allocation was moved, not copied.
        assert_eq!(buffer, moved, "Output(String) was cloned, not moved");
        let follow_up = Invalidation {
            revision: 7,
            ..record.clone()
        };
        assert!(invalidation_is_noop(Some(&record), &follow_up, true));
    }
}

/// Game fast path: a client commit that only changes its own window's pixels may reuse the cached
/// scene and rebuild that window's client elements, instead of a full scene build. Kill switch:
/// `FLAMEWM_GAME_FAST_PATH=0` restores the full build for every commit.
#[allow(dead_code)] // Read by the paint splice once it is wired.
pub(crate) fn game_fast_path_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_GAME_FAST_PATH").map_or(true, |value| value != "0"))
}

/// Every fact the commit path and the paint scheduler have established. All must hold.
#[allow(dead_code)] // Built by the commit path once the paint splice is wired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FastPathFacts {
    /// Kill switch, see [`game_fast_path_enabled`].
    pub enabled: bool,
    /// A cached scene exists to splice into.
    pub cached_scene: bool,
    /// The commit is `SurfaceLocalPixels` with `BufferOrDamage`: pixels changed, nothing else.
    pub pixels_only: bool,
    /// The committing surface is the window's own toplevel surface, not a subsurface of it.
    pub root_surface: bool,
    /// Subsurface tree shape changed (a subsurface was added, removed or moved).
    pub children_changed: bool,
    /// Window frame moved or resized, or the buffer size changed.
    pub geometry_changed: bool,
    /// Scene work other than this window is already owed (scene, mirror or redraw flags).
    pub other_scene_owed: bool,
    /// Grab, snap ring, switcher, lock, dump or screencopy is active.
    pub overlay_active: bool,
    /// The window or the area under it is sampled by glass, dock or translucent items.
    pub sampled: bool,
    /// The cached scene has a client element range recorded for this window.
    pub element_range_known: bool,
    /// Every fullscreen window fills exactly its owning output (mode Fullscreen AND rect == output
    /// rect). A fullscreen window that is not exact, or has no owner, keeps the full build.
    pub fullscreen_exact: bool,
}

/// True when the commit can reuse the cached scene. Any false precondition falls back to the
/// full scene build, which is always correct.
#[allow(dead_code)] // Called by the commit path once the paint splice is wired.
pub(crate) fn can_fast_path(facts: FastPathFacts) -> bool {
    facts.enabled
        && facts.cached_scene
        && facts.pixels_only
        && facts.root_surface
        && facts.element_range_known
        && !facts.children_changed
        && !facts.geometry_changed
        && !facts.other_scene_owed
        && !facts.overlay_active
        && !facts.sampled
        && facts.fullscreen_exact
}

/// Whether an output rect `(x, y, w, h)` overlaps any of the window bounds to wake. Bounds with
/// no area never match; the caller passes both the old and the new window rect.
#[allow(dead_code)] // Wired by the output wake scoping; the decision is unit-tested here.
pub(crate) fn wake_overlaps(output: (i32, i32, i32, i32), bounds: &[(i32, i32, i32, i32)]) -> bool {
    let (ox, oy, ow, oh) = output;
    // Saturating sums, like `rects_overlap`: an extreme rect must not overflow in debug builds.
    bounds.iter().any(|&(x, y, w, h)| {
        w > 0
            && h > 0
            && ow > 0
            && oh > 0
            && x < ox.saturating_add(ow)
            && ox < x.saturating_add(w)
            && y < oy.saturating_add(oh)
            && oy < y.saturating_add(h)
    })
}

/// Client pixels may reach past the model rect (CSD shadows, blur halos at the buffer edge). A pixel
/// paint of a window must wake every output that its overflow can reach. No shadow bound is defined
/// in this crate, so the margin is a safe fixed 64 physical px. Halo audit per producer reaching
/// `scoped_pixel_damage`: managed root content-only commits stay inside rect+halo; resized and pure
/// children/state commits are `Geometry` and never scope; `Decoration` refreshes the mirror and takes
/// `FullRedraw` regardless; unmanaged surfaces never scope (see `scoped_scene_damage`).
pub(crate) const CLIENT_OVERFLOW_MARGIN: i32 = 64;

/// A window's wake bounds `(x, y, w, h)` grown by [`CLIENT_OVERFLOW_MARGIN`] on every side. A rect
/// without area stays without area, so an empty window still wakes nothing.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn overflow_wake_bounds(rect: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = rect;
    if w <= 0 || h <= 0 {
        return rect;
    }
    let m = CLIENT_OVERFLOW_MARGIN;
    // Saturating: the margin must not wrap a rect that sits near the coordinate limit.
    (
        x.saturating_sub(m),
        y.saturating_sub(m),
        w.saturating_add(2 * m),
        h.saturating_add(2 * m),
    )
}

/// Env gate for scoped pixel and decoration paints. On by default; `FLAMEWM_SCOPED_PIXEL_PAINT=0`
/// restores the full scene paint for every client commit.
pub(crate) fn scoped_pixel_paint_from_env(value: Option<&str>) -> bool {
    value != Some("0")
}

/// Maps one plain surface damage rect onto global logical space. The surface origin sits at the window
/// rect origin minus the xdg geometry offset (`managed_client_elements`). `None` for `Empty`/`Unknown`.
pub(crate) fn window_damage_rect(
    window_origin: (i32, i32),
    geometry_offset: (i32, i32),
    damage: CommitDamage,
) -> Option<SceneRect> {
    let CommitDamage::Rect((dx, dy, dw, dh)) = damage else {
        return None;
    };
    Some((
        window_origin.0 - geometry_offset.0 + dx,
        window_origin.1 - geometry_offset.1 + dy,
        dw,
        dh,
    ))
}

/// The marquee fast-path exemption (a visible marquee whose ring is unchanged does not block the game
/// fast path). It was written alongside the scoped paint but has no frame comparison behind it, so it
/// stays opt-in: only `FLAMEWM_SCOPED_PIXEL_PAINT=1` enables it. The default keeps the marquee blocking.
pub(crate) fn marquee_exemption_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Process-wide read of [`marquee_exemption_from_env`], cached on first use.
pub(crate) fn marquee_exemption_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        marquee_exemption_from_env(std::env::var("FLAMEWM_SCOPED_PIXEL_PAINT").ok().as_deref())
    })
}

/// Scoped pixel paints that fell back to a wider scope, each logged once per process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopedFallback {
    /// A managed window's pixel commit without a plain surface damage rect: the whole window rect.
    WindowRect,
    /// A pixel commit with no managed window (popup, layer, dock): the full scene.
    Unmanaged,
}

/// Logs a scoped-paint fallback the first time it happens in this process.
pub(crate) fn log_scoped_fallback_once(reason: ScopedFallback) {
    static LOGGED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let bit = match reason {
        ScopedFallback::WindowRect => 1,
        ScopedFallback::Unmanaged => 2,
    };
    if LOGGED.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
        let text = match reason {
            ScopedFallback::WindowRect => {
                "scoped pixel paint: no plain surface damage (or stretched window); using the window rect"
            }
            ScopedFallback::Unmanaged => {
                "scoped pixel paint: unmanaged surface commit; full scene paint"
            }
        };
        flamewm_api::diag_eprintln!("flamewm-wayland: {text}");
    }
}

/// Process-wide read of [`scoped_pixel_paint_from_env`], cached on first use.
pub(crate) fn scoped_pixel_paint_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        scoped_pixel_paint_from_env(std::env::var("FLAMEWM_SCOPED_PIXEL_PAINT").ok().as_deref())
    })
}

/// Physical scene rect a window's client pixels may touch: its rect scaled to physical px and grown by
/// [`CLIENT_OVERFLOW_MARGIN`] on every side, so shadows and blur halos fall inside it.
pub(crate) fn scoped_window_rect((x, y, w, h): (i32, i32, i32, i32), scale: f64) -> SceneRect {
    // Corners snap once each through the shared rule (`flamewm_space`), so the device rect is the
    // one the window's logical rect maps to on its output.
    let device = Scale::new_or_unit(scale).rect_to_device(PxRect::new(x, y, w, h));
    let m = CLIENT_OVERFLOW_MARGIN;
    (
        device.x.value.saturating_sub(m),
        device.y.value.saturating_sub(m),
        device.w.value.saturating_add(2 * m),
        device.h.value.saturating_add(2 * m),
    )
}

/// Damage for one scene invalidation. Only `SurfaceLocalPixels` and `Decoration` of a window with area may
/// scope, and only when `enabled`. Every other case answers `Full`, the always-safe answer.
pub(crate) fn scoped_pixel_damage(
    enabled: bool,
    kind: InvalidationKind,
    window: Option<(i32, i32, i32, i32)>,
    scale: f64,
) -> SceneDamage {
    if !enabled
        || !matches!(
            kind,
            InvalidationKind::SurfaceLocalPixels | InvalidationKind::Decoration
        )
    {
        return SceneDamage::Full;
    }
    match window {
        Some((x, y, w, h)) if w > 0 && h > 0 => {
            rect_damage(scoped_window_rect((x, y, w, h), scale))
        }
        _ => SceneDamage::Full,
    }
}

/// The paint a scene invalidation gets. A scoped `Rect` is only safe when the change does not
/// refresh the mirror: `Decoration` refreshes it, and its mirror-derived geometry is not proven to
/// stay inside the window rect plus halo, so a mirror refresh always takes the full redraw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScenePaint {
    Rect(SceneRect),
    FullRedraw,
    Full,
}

/// Picks the scene paint for one invalidation from its mirror flag and damage.
pub(crate) const fn scene_paint_plan(refreshes_mirror: bool, damage: SceneDamage) -> ScenePaint {
    match (refreshes_mirror, damage) {
        (true, _) => ScenePaint::FullRedraw,
        (false, SceneDamage::Rect(rect)) => ScenePaint::Rect(rect),
        (false, SceneDamage::Rects(_)) => ScenePaint::Full,
        (false, SceneDamage::Full) => ScenePaint::Full,
    }
}

#[cfg(test)]
mod scene_paint_plan_tests {
    use super::{RectSet, SceneDamage, ScenePaint, scene_paint_plan};

    const RECT: (i32, i32, i32, i32) = (1, 2, 3, 4);

    #[test]
    fn mirror_refresh_always_full_redraw_even_with_a_scoped_rect() {
        assert_eq!(
            scene_paint_plan(true, SceneDamage::Rect(RECT)),
            ScenePaint::FullRedraw
        );
        assert_eq!(
            scene_paint_plan(true, SceneDamage::Full),
            ScenePaint::FullRedraw
        );
    }

    #[test]
    fn pixel_only_invalidation_keeps_scoped_rect_or_full_paint() {
        assert_eq!(
            scene_paint_plan(false, SceneDamage::Rect(RECT)),
            ScenePaint::Rect(RECT)
        );
        assert_eq!(scene_paint_plan(false, SceneDamage::Full), ScenePaint::Full);
    }

    #[test]
    fn pixel_only_multi_rect_damage_takes_full_paint() {
        let mut set = RectSet::empty();
        set.insert((0, 0, 1, 1));
        set.insert((10, 10, 1, 1));
        assert_eq!(
            scene_paint_plan(false, SceneDamage::Rects(set)),
            ScenePaint::Full
        );
    }
}

/// The marquee blocks the game fast path while visible, except when it is exempt: the scoped paint flag is on
/// and its ring rect is the one already drawn, so the cached scene still carries it.
pub(crate) const fn marquee_blocks_fast_path(
    visible: bool,
    ring_unchanged: bool,
    exempt_enabled: bool,
) -> bool {
    visible && !(exempt_enabled && ring_unchanged)
}

#[cfg(test)]
mod scoped_pixel_paint_tests {
    use super::{
        CLIENT_OVERFLOW_MARGIN, InvalidationKind, SceneDamage, marquee_blocks_fast_path,
        scoped_pixel_damage, scoped_pixel_paint_from_env, scoped_window_rect,
    };

    const WINDOW: (i32, i32, i32, i32) = (100, 100, 200, 100);

    #[test]
    fn env_gate_is_on_by_default_and_off_only_for_zero() {
        assert!(scoped_pixel_paint_from_env(None));
        assert!(scoped_pixel_paint_from_env(Some("1")));
        assert!(!scoped_pixel_paint_from_env(Some("0")));
    }

    #[test]
    fn commit_damage_maps_to_window_space_through_the_geometry_offset() {
        use super::{CommitDamage, window_damage_rect};
        // Window at (100,100); CSD geometry offset (20,30): surface (0,0) sits at (80,70).
        let rect = CommitDamage::Rect((5, 6, 10, 12));
        assert_eq!(
            window_damage_rect((100, 100), (20, 30), rect),
            Some((85, 76, 10, 12))
        );
        assert_eq!(
            window_damage_rect((100, 100), (0, 0), CommitDamage::Empty),
            None
        );
        assert_eq!(
            window_damage_rect((100, 100), (0, 0), CommitDamage::Unknown),
            None
        );
    }

    #[test]
    fn a_pixel_commit_scopes_to_its_damage_plus_the_halo_not_the_window() {
        // Damage (85,76,10,12) inside the window; the scoped rect is that plus the 64px margin.
        let rect = scoped_pixel_damage(
            true,
            InvalidationKind::SurfaceLocalPixels,
            Some((85, 76, 10, 12)),
            1.0,
        );
        assert_eq!(
            rect,
            SceneDamage::Rect((
                85 - CLIENT_OVERFLOW_MARGIN,
                76 - CLIENT_OVERFLOW_MARGIN,
                10 + 2 * CLIENT_OVERFLOW_MARGIN,
                12 + 2 * CLIENT_OVERFLOW_MARGIN,
            ))
        );
    }

    #[test]
    fn decoration_invalidation_yields_a_rect_that_includes_the_shadow_halo() {
        let rect = scoped_pixel_damage(true, InvalidationKind::Decoration, Some(WINDOW), 1.0);
        let m = CLIENT_OVERFLOW_MARGIN;
        assert_eq!(
            rect,
            SceneDamage::Rect((100 - m, 100 - m, 200 + 2 * m, 100 + 2 * m))
        );
        let SceneDamage::Rect((x, y, w, h)) = rect else {
            unreachable!()
        };
        assert!(x <= 100 - m && y <= 100 - m, "halo reaches the top-left");
        assert!(
            x + w >= 300 + m && y + h >= 200 + m,
            "halo reaches the bottom-right"
        );
    }

    #[test]
    fn scale_applies_before_the_margin() {
        assert_eq!(
            scoped_window_rect(WINDOW, 2.0),
            (
                200 - CLIENT_OVERFLOW_MARGIN,
                200 - CLIENT_OVERFLOW_MARGIN,
                400 + 2 * CLIENT_OVERFLOW_MARGIN,
                200 + 2 * CLIENT_OVERFLOW_MARGIN
            )
        );
    }

    #[test]
    fn flag_off_stays_full_for_every_kind() {
        for kind in [
            InvalidationKind::SurfaceLocalPixels,
            InvalidationKind::Decoration,
        ] {
            assert_eq!(
                scoped_pixel_damage(false, kind, Some(WINDOW), 1.0),
                SceneDamage::Full,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn geometry_output_and_structural_stay_full_even_with_the_flag_on() {
        for kind in [
            InvalidationKind::Geometry,
            InvalidationKind::Output,
            InvalidationKind::StructuralScene,
        ] {
            assert_eq!(
                scoped_pixel_damage(true, kind, Some(WINDOW), 1.0),
                SceneDamage::Full,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn unknown_or_empty_window_stays_full() {
        assert_eq!(
            scoped_pixel_damage(true, InvalidationKind::SurfaceLocalPixels, None, 1.0),
            SceneDamage::Full
        );
        assert_eq!(
            scoped_pixel_damage(
                true,
                InvalidationKind::SurfaceLocalPixels,
                Some((0, 0, 0, 50)),
                1.0
            ),
            SceneDamage::Full
        );
    }

    #[test]
    fn marquee_exempt_only_when_flag_on_and_ring_unchanged() {
        assert!(!marquee_blocks_fast_path(true, true, true));
        assert!(marquee_blocks_fast_path(true, false, true));
        assert!(marquee_blocks_fast_path(true, true, false));
        assert!(!marquee_blocks_fast_path(false, true, false));
    }
}

/// Scrub interval: while the fast path runs, one full scene build is forced at least this often.
pub(crate) const FAST_PATH_SCRUB: std::time::Duration = std::time::Duration::from_secs(1);

/// Tracks the last full scene build so the fast path can schedule its periodic scrub.
#[allow(dead_code)] // Driven by the paint scheduler once the splice is wired.
#[derive(Default, Debug)]
pub(crate) struct ScrubClock {
    last_full: Option<std::time::Instant>,
}

#[allow(dead_code)] // Driven by the paint scheduler once the splice is wired.
impl ScrubClock {
    /// Records a full scene build at `now`.
    pub(crate) fn note_full(&mut self, now: std::time::Instant) {
        self.last_full = Some(now);
    }

    /// Forces the next fast-path frame to be a full build (structural events call this).
    pub(crate) fn force_full(&mut self) {
        self.last_full = None;
    }

    /// True when a full build is owed: never built, forced, or the scrub interval has elapsed.
    pub(crate) fn scrub_due(&self, now: std::time::Instant) -> bool {
        self.last_full
            .is_none_or(|last| now.saturating_duration_since(last) >= FAST_PATH_SCRUB)
    }
}

/// Where the pending scene request came from. A paint may reuse the cached scene and rebuild only one
/// window's client run while every request since the last scene take is a pixel commit of that window.
/// Any other requester, or one whose origin is unknown, makes the log `Mixed` and forces a full build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelScene {
    /// No scene request is pending.
    Clean,
    /// Every pending request is a root-surface pixel commit of this window.
    Pixels(WindowId),
    /// Some other request is pending: layout, decoration, stacking, input, timers or unknown origin.
    Mixed,
}

/// Folds one scene request into the log. `context` names the window whose pixel commit is being
/// invalidated right now; `None` means the requester is not such a commit.
pub(crate) fn merge_scene_request(log: PixelScene, context: Option<WindowId>) -> PixelScene {
    match (log, context) {
        (PixelScene::Mixed, _) | (_, None) => PixelScene::Mixed,
        (PixelScene::Clean, Some(window)) => PixelScene::Pixels(window),
        (PixelScene::Pixels(seen), Some(window)) if seen == window => PixelScene::Pixels(window),
        (PixelScene::Pixels(_), Some(_)) => PixelScene::Mixed,
    }
}

thread_local! {
    /// A nested frame-only commit owes its client a frame callback, which only a paint sends.
    static FRAME_ONLY_OWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A tty frame-only commit owes its client a frame callback and nothing on screen. It is kept
    /// apart from `redraw_dirty`, so answering it plans `CallbackOnly` and costs no render or flip.
    static FRAME_CALLBACK_OWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Origin of the pending scene request. Reset whenever the scene flag is taken.
    static SCENE_LOG: std::cell::Cell<PixelScene> = const { std::cell::Cell::new(PixelScene::Clean) };
    /// The window whose pixel commit is being invalidated right now. Set only inside `invalidate_commit`.
    static SCENE_CONTEXT: std::cell::Cell<Option<WindowId>> = const { std::cell::Cell::new(None) };
    /// Global logical rect the pixel commit in `invalidate_commit` changed (its surface damage mapped
    /// onto the window). `None` means the whole managed window rect is the changed region.
    static SCENE_COMMIT_RECT: std::cell::Cell<Option<(i32, i32, i32, i32)>> =
        const { std::cell::Cell::new(None) };
    /// Full-build clock of the game fast path.
    static SCRUB: RefCell<ScrubClock> = RefCell::new(ScrubClock::default());
    /// Damage accumulated since the scene flag was last taken. `None` means no caller scoped it yet.
    static SCENE_DAMAGE: std::cell::Cell<Option<SceneDamage>> = const { std::cell::Cell::new(None) };
    /// Damage of the paint that took the scene flag most recently. `None` when it took no scene flag.
    static PAINT_DAMAGE: std::cell::Cell<Option<SceneDamage>> = const { std::cell::Cell::new(None) };
    /// Marquee ring rect drawn by the last scene take. The fast path keeps the ring only while it matches.
    static MARQUEE_PAINTED: std::cell::Cell<Option<(i32, i32, i32, i32)>> = const { std::cell::Cell::new(None) };
    /// Root-surface damage of the pixel commits since the last paint read it (see [`CommitDamage`]).
    static COMMIT_DAMAGE: std::cell::Cell<CommitDamage> = const { std::cell::Cell::new(CommitDamage::Empty) };
}

/// Surface-local damage a pixel commit names, merged over the commits since the last paint. The game
/// fast path only trusts `Rect`: anything else (no damage, a buffer-space rect under scale or viewport,
/// or a commit that took no pixel path) makes the window's whole rect the changed region.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CommitDamage {
    /// No damage rect was named.
    #[default]
    Empty,
    /// Bounding box of every damage rect, `(x, y, w, h)` in surface-local logical pixels.
    Rect(SceneRect),
    /// Some commit's damage cannot be mapped to surface pixels.
    Unknown,
}

impl CommitDamage {
    /// Merges one commit's damage into the accumulated one. `Unknown` absorbs everything.
    pub(crate) fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Empty, x) | (x, Self::Empty) => x,
            (Self::Rect(a), Self::Rect(b)) => Self::Rect(rect_union(a, b)),
        }
    }
}

/// Merges `damage` into the pending commit damage. Called once per pixel-commit invalidation.
pub(crate) fn note_commit_damage(damage: CommitDamage) {
    COMMIT_DAMAGE.with(|slot| slot.set(slot.get().union(damage)));
}

/// Takes the commit damage accumulated since the last paint, leaving it empty. Read once per paint,
/// right where the pixel-window verdict is read, so it always describes the scene the paint builds.
pub(crate) fn take_commit_damage() -> CommitDamage {
    COMMIT_DAMAGE.with(|slot| slot.replace(CommitDamage::Empty))
}

fn note_scene_damage(damage: SceneDamage) {
    SCENE_DAMAGE.with(|slot| slot.set(Some(merge_scene_damage(slot.get(), damage))));
}

fn note_scene_request() {
    let context = SCENE_CONTEXT.with(std::cell::Cell::get);
    SCENE_LOG.with(|log| log.set(merge_scene_request(log.get(), context)));
}

fn reset_scene_log() {
    SCENE_LOG.with(|log| log.set(PixelScene::Clean));
}

impl State {
    /// Records that a frame-only commit is waiting for its frame callback. The next nested frame
    /// paints even when the host draws the pointer, so `render_into` sends the callback.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn note_frame_only_commit(&self) {
        FRAME_ONLY_OWED.with(|owed| owed.set(true));
    }

    /// Consumes the frame-only debt recorded by [`State::note_frame_only_commit`].
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn take_frame_only_owed(&self) -> bool {
        FRAME_ONLY_OWED.with(|owed| owed.replace(false))
    }

    /// tty: records that a frame-only commit is owed only its frame callback, then pings the
    /// backend so the paint pass answers it. Does not set `redraw_dirty`: that would make the pass
    /// render and queue a flip for a commit that changed no pixels.
    pub(crate) fn note_frame_callback_owed(&self) {
        FRAME_CALLBACK_OWED.with(|owed| owed.set(true));
        self.ping_drm();
    }

    /// Consumes the callback debt recorded by [`State::note_frame_callback_owed`].
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn take_frame_callback_owed(&self) -> bool {
        FRAME_CALLBACK_OWED.with(|owed| owed.replace(false))
    }

    /// Invalidates one commit. `window` is set only for a root-surface pixel commit that the fast path
    /// may reuse; every other invalidation passes `None`, which is exactly `invalidate`.
    pub(crate) fn invalidate_commit(
        &self,
        window: Option<WindowId>,
        changed: Option<(i32, i32, i32, i32)>,
        invalidation: Invalidation,
    ) -> bool {
        SCENE_CONTEXT.with(|context| context.set(window));
        SCENE_COMMIT_RECT.with(|rect| rect.set(changed));
        let scheduled = self.invalidate(invalidation);
        SCENE_CONTEXT.with(|context| context.set(None));
        SCENE_COMMIT_RECT.with(|rect| rect.set(None));
        scheduled
    }

    /// The global logical rect a managed window's pixel commit changed, from its surface damage. `None`
    /// unless the damage is one plain rect and the window is not stretched: only then do surface
    /// coordinates map 1:1 onto the window rect. The client elements place the surface at
    /// `rect - geometry offset` (`managed_client_elements`), and that offset is subtracted here.
    pub(crate) fn commit_damage_window_rect(
        &self,
        id: WindowId,
        surface: &WlSurface,
        damage: CommitDamage,
    ) -> Option<(i32, i32, i32, i32)> {
        // Surface coordinates are logical only at client scale 1. A scaled client (HiDPI Wayland, or
        // XWayland at a fractional output scale, whose X pixels are device pixels) names damage in
        // another unit, so its commit scopes to the whole window rect instead.
        let client_scale = surface.client().map_or(1.0, |client| {
            State::client_compositor_state(&client).client_scale()
        });
        if (client_scale - 1.0).abs() > f64::EPSILON
            || (self.is_x11_surface(surface) && self.xwayland_scale() != Scale::UNIT)
        {
            return None;
        }
        if self.holds.is_held(id) {
            return None;
        }
        if self.window_stretch(id).is_some() {
            return None;
        }
        let managed = self.model.get(id)?;
        let (gx, gy) = crate::handlers::xdg_window_geometry_offset(surface);
        window_damage_rect((managed.rect.x, managed.rect.y), (gx, gy), damage)
    }

    /// The window whose pixel commits are the only pending scene request, if any. Read before the
    /// paint takes the scene flag.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn pixel_scene_window(&self) -> Option<WindowId> {
        if !self.scene_dirty.get() {
            return None;
        }
        match SCENE_LOG.with(std::cell::Cell::get) {
            PixelScene::Pixels(window) => Some(window),
            PixelScene::Clean | PixelScene::Mixed => None,
        }
    }

    /// True when nothing that needs a full build is active: no grab, session lock, dump, pending
    /// screencopy, visible snap preview or owed snap scrub. Each of these reads or draws scene state
    /// the cached list does not carry.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn game_fast_path_overlay_clear(&self) -> bool {
        self.grab.is_none()
            && !self.session_locked
            && self.dump.is_none()
            && self.screencopy_pending.is_empty()
            && !self.snap_preview.is_visible()
            && !marquee_blocks_fast_path(
                self.desktop_marquee.is_visible(),
                self.marquee_ring_unchanged(),
                marquee_exemption_enabled(),
            )
            && !self.snap_preview.scrub_owed()
    }

    /// True when every fullscreen window fills exactly its owning output. The paint call site does not
    /// name the window, so the check covers all fullscreen windows: any inexact one refuses the fast path.
    /// A suspended window owns no live output (the model suspends it when its owner leaves the layout),
    /// so it covers nothing and must not block: comparing its kept rect with the primary fallback would
    /// refuse forever after an output loss. It is still painted, so the sampler gate keeps covering it.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn game_fullscreen_all_exact(&self) -> bool {
        self.model.fullscreen_windows().all(|window| {
            window.fullscreen_phase == crate::model::FullscreenPhase::Suspended
                || window
                    .fullscreen_owner
                    .as_deref()
                    .is_some_and(|owner| self.output_rect_on(owner) == window.rect)
        })
    }

    /// True when a full scene build is owed to the fast path: never built, or one second since the last.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn game_scrub_due(&self, now: Instant) -> bool {
        SCRUB.with(|clock| clock.borrow().scrub_due(now))
    }

    /// Records a full scene build at `now`, restarting the scrub interval.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn game_note_full(&self, now: Instant) {
        SCRUB.with(|clock| clock.borrow_mut().note_full(now));
    }

    /// Decides the fast path for a paint whose only scene request is a pixel commit of one window.
    /// The caller supplies the facts it knows; the commit context fixes root surface, no subsurface
    /// change and no geometry change. A due scrub answers false, so one full build lands per second.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn game_fast_path_taken(
        &self,
        motion_pending: bool,
        cached: bool,
        sampled: bool,
        run_known: bool,
    ) -> bool {
        let eligible = can_fast_path(FastPathFacts {
            enabled: game_fast_path_enabled(),
            cached_scene: cached,
            pixels_only: !motion_pending,
            root_surface: true,
            children_changed: false,
            geometry_changed: false,
            other_scene_owed: false,
            overlay_active: !self.game_fast_path_overlay_clear(),
            sampled,
            element_range_known: run_known,
            fullscreen_exact: self.game_fullscreen_all_exact(),
        });
        if !eligible {
            return false;
        }
        if self.game_scrub_due(Instant::now()) {
            crate::pointer_stats::bump(crate::pointer_stats::Event::GameFastScrub);
            return false;
        }
        true
    }

    /// True when window `id` is a fullscreen window exactly filling its owner output whose root
    /// surface draws nothing outside that rect: a pixel commit of it cannot change another output.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn contained_fullscreen(&self, id: WindowId) -> bool {
        let Some(managed) = self.model.get(id) else {
            return false;
        };
        let exact = managed.mode == crate::model::Mode::Fullscreen
            && managed.fullscreen_phase != crate::model::FullscreenPhase::Suspended
            && managed
                .fullscreen_owner
                .as_deref()
                .is_some_and(|owner| self.output_rect_on(owner) == managed.rect);
        // An animated pose may still be drawn over a neighbour.
        if !exact || super::transition::pose_of(id).is_some() {
            return false;
        }
        // A fitted client is scaled into its rect.
        if self.window_stretch(id).is_some() {
            return true;
        }
        let Some(surface) = self.window_wl_surface(id) else {
            return false;
        };
        let Some((w, h)) = crate::render::drawn_surface_size(&surface) else {
            return false;
        };
        let client_scale = if self.is_x11_surface(&surface) {
            self.xwayland_client_scale()
        } else {
            1.0
        };
        let fits =
            |drawn: i32, space: i32| f64::from(drawn) / client_scale <= f64::from(space) + 0.5;
        crate::handlers::xdg_window_geometry_offset(&surface) == (0, 0)
            && fits(w, managed.rect.w)
            && fits(h, managed.rect.h)
    }

    /// True when output `name` overlaps window `id`'s rect: a pixel paint of that window owes it a flip.
    /// A window with no model entry wakes the output, since skipping it could hide the frame.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn output_overlaps_window(&self, name: &str, id: WindowId) -> bool {
        let Some(managed) = self.model.get(id) else {
            return true;
        };
        let output = self.output_rect_on(name);
        let rect = (
            managed.rect.x,
            managed.rect.y,
            managed.rect.w,
            managed.rect.h,
        );
        // The overflow margin would wake the neighbour of a fullscreen window on every game frame.
        let window = if self.contained_fullscreen(id) {
            rect
        } else {
            overflow_wake_bounds(rect)
        };
        wake_overlaps((output.x, output.y, output.w, output.h), &[window])
    }
}

#[cfg(test)]
mod overflow_wake_tests {
    use super::{overflow_wake_bounds, wake_overlaps};

    #[test]
    fn overflow_margin_wakes_a_neighbour_output_the_window_reaches_into() {
        // Window spans x 1000..1800; the neighbour output starts 10 px past its model edge.
        let window = (1000, 0, 800, 600);
        let neighbour = (1810, 0, 1920, 1080);
        assert!(!wake_overlaps(neighbour, &[window]));
        assert!(wake_overlaps(neighbour, &[overflow_wake_bounds(window)]));
        // Exactly at the margin edge (1800 + 64) nothing is reached.
        let beyond = (1864, 0, 1920, 1080);
        assert!(!wake_overlaps(beyond, &[overflow_wake_bounds(window)]));
    }

    #[test]
    fn an_empty_window_stays_empty() {
        assert_eq!(overflow_wake_bounds((5, 5, 0, 0)), (5, 5, 0, 0));
    }
}

#[cfg(test)]
mod scene_log_tests {
    use super::{PixelScene, merge_scene_request};

    #[test]
    fn one_windows_pixel_commits_keep_the_log_scoped() {
        let log = merge_scene_request(PixelScene::Clean, Some(7));
        assert_eq!(log, PixelScene::Pixels(7));
        assert_eq!(merge_scene_request(log, Some(7)), PixelScene::Pixels(7));
    }

    #[test]
    fn any_other_requester_or_window_forces_a_full_build() {
        assert_eq!(
            merge_scene_request(PixelScene::Clean, None),
            PixelScene::Mixed
        );
        assert_eq!(
            merge_scene_request(PixelScene::Pixels(7), None),
            PixelScene::Mixed
        );
        assert_eq!(
            merge_scene_request(PixelScene::Pixels(7), Some(8)),
            PixelScene::Mixed
        );
        assert_eq!(
            merge_scene_request(PixelScene::Mixed, Some(7)),
            PixelScene::Mixed
        );
    }
}

#[cfg(test)]
mod game_fast_path_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn ready() -> FastPathFacts {
        FastPathFacts {
            enabled: true,
            cached_scene: true,
            pixels_only: true,
            root_surface: true,
            children_changed: false,
            geometry_changed: false,
            other_scene_owed: false,
            overlay_active: false,
            sampled: false,
            element_range_known: true,
            fullscreen_exact: true,
        }
    }

    #[test]
    fn fast_path_admits_only_pure_pixel_commits() {
        assert!(can_fast_path(ready()));
        let cases: [fn(&mut FastPathFacts); 11] = [
            |f| f.fullscreen_exact = false,
            |f| f.enabled = false,
            |f| f.cached_scene = false,
            |f| f.pixels_only = false,
            |f| f.root_surface = false,
            |f| f.children_changed = true,
            |f| f.geometry_changed = true,
            |f| f.other_scene_owed = true,
            |f| f.overlay_active = true,
            |f| f.sampled = true,
            |f| f.element_range_known = false,
        ];
        for break_one in cases {
            let mut facts = ready();
            break_one(&mut facts);
            assert!(!can_fast_path(facts), "{facts:?}");
        }
    }

    #[test]
    fn wake_only_outputs_the_window_overlaps() {
        let left = (0, 0, 1920, 1080);
        let right = (1920, 0, 1920, 1080);
        let window = [(100, 100, 800, 600)];
        assert!(wake_overlaps(left, &window));
        assert!(!wake_overlaps(right, &window));
        // A window straddling the seam wakes both outputs.
        let seam = [(1800, 100, 400, 600)];
        assert!(wake_overlaps(left, &seam) && wake_overlaps(right, &seam));
        // Old bounds count too: a window that left an output must wake it.
        let old_left = [(100, 100, 800, 600), (2500, 100, 800, 600)];
        assert!(wake_overlaps(right, &old_left));
        // Empty rects never wake anything.
        assert!(!wake_overlaps(left, &[(10, 10, 0, 50)]));
    }

    #[test]
    fn scrub_forces_a_full_build_each_second() {
        let t0 = Instant::now();
        let mut clock = ScrubClock::default();
        assert!(clock.scrub_due(t0), "never built");
        clock.note_full(t0);
        assert!(!clock.scrub_due(t0 + Duration::from_millis(999)));
        assert!(clock.scrub_due(t0 + Duration::from_secs(1)));
        clock.note_full(t0 + Duration::from_secs(1));
        assert!(!clock.scrub_due(t0 + Duration::from_millis(1500)));
        clock.force_full();
        assert!(
            clock.scrub_due(t0 + Duration::from_millis(1500)),
            "structural event"
        );
    }

    /// A visible ring paints at most once per frame, like a resize or a scene rebuild. A clean
    /// scene with no ring keeps the unpaced cursor path.
    #[test]
    fn ring_cursor_paints_are_paced_clean_scene_is_not() {
        assert!(cursor_paint_paced(false, true), "ring moved");
        assert!(cursor_paint_paced(true, false), "resize");
        assert!(
            !cursor_paint_paced(false, false),
            "clean pointer or app commit"
        );
    }
}

#[cfg(test)]
mod scene_damage_tests {
    use super::{
        SceneDamage, merge_scene_damage, output_reached_by, rect_damage, scene_damage_skips,
    };

    const LEFT: (i32, i32, i32, i32) = (0, 0, 1920, 1080);
    const RIGHT: (i32, i32, i32, i32) = (1920, 0, 1920, 1080);

    #[test]
    fn an_unscoped_change_stays_full_whatever_else_is_recorded() {
        let rect = SceneDamage::Rect((10, 10, 20, 20));
        assert_eq!(merge_scene_damage(None, rect), rect);
        assert_eq!(
            merge_scene_damage(Some(rect), SceneDamage::Full),
            SceneDamage::Full
        );
        assert_eq!(
            merge_scene_damage(Some(SceneDamage::Full), rect),
            SceneDamage::Full
        );
    }

    #[test]
    fn two_disjoint_rects_stay_apart() {
        let merged = merge_scene_damage(
            Some(SceneDamage::Rect((100, 100, 50, 50))),
            SceneDamage::Rect((2000, 10, 10, 10)),
        );
        let SceneDamage::Rects(set) = merged else {
            panic!("two disjoint rects stay two rects, got {merged:?}");
        };
        assert_eq!(set.as_slice(), &[(100, 100, 50, 50), (2000, 10, 10, 10)]);
    }

    #[test]
    fn overlapping_rects_coalesce_into_one() {
        let merged = merge_scene_damage(
            Some(SceneDamage::Rect((0, 0, 10, 10))),
            SceneDamage::Rect((5, 5, 10, 10)),
        );
        assert_eq!(merged, SceneDamage::Rect((0, 0, 15, 15)));
    }

    #[test]
    fn a_fifth_rect_joins_the_pair_that_adds_least_area() {
        // Four in a row: each neighbour pair adds 900 px of box; the far rect adds far more.
        let mut damage = None;
        for rect in [
            (0, 0, 10, 10),
            (100, 0, 10, 10),
            (200, 0, 10, 10),
            (300, 0, 10, 10),
        ] {
            damage = Some(merge_scene_damage(damage, SceneDamage::Rect(rect)));
        }
        let merged = merge_scene_damage(damage, SceneDamage::Rect((0, 1000, 10, 10)));
        let SceneDamage::Rects(set) = merged else {
            panic!("four rects stay rects, got {merged:?}");
        };
        assert_eq!(set.as_slice().len(), 4);
        assert!(
            set.as_slice().contains(&(0, 0, 110, 10)),
            "first neighbour pair joined"
        );
        assert!(
            set.as_slice().contains(&(0, 1000, 10, 10)),
            "far rect kept apart"
        );
    }

    #[test]
    fn a_set_of_rects_skips_an_output_only_when_none_of_them_reach_it() {
        let a = SceneDamage::Rect((100, 100, 200, 40));
        let b = SceneDamage::Rect((500, 500, 100, 100));
        let merged = merge_scene_damage(Some(a), b);
        assert!(matches!(merged, SceneDamage::Rects(_)));
        assert!(scene_damage_skips(Some(merged), RIGHT));
        assert!(!scene_damage_skips(Some(merged), LEFT));
    }

    #[test]
    fn a_rect_without_area_degrades_to_full() {
        assert_eq!(rect_damage((5, 5, 0, 40)), SceneDamage::Full);
        assert_eq!(rect_damage((5, 5, 3, -1)), SceneDamage::Full);
        assert_eq!(rect_damage((5, 5, 3, 4)), SceneDamage::Rect((5, 5, 3, 4)));
    }

    #[test]
    fn a_local_rect_reaches_only_the_outputs_it_overlaps() {
        let hover = SceneDamage::Rect((100, 100, 200, 40));
        assert!(output_reached_by(hover, LEFT));
        assert!(!output_reached_by(hover, RIGHT));
        assert!(scene_damage_skips(Some(hover), RIGHT));
        assert!(!scene_damage_skips(Some(hover), LEFT));
    }

    #[test]
    fn a_merged_two_output_damage_reaches_both_outputs() {
        // Hover on the left and a pixel commit on the right merge into one bounding rect: neither output may skip.
        let left = SceneDamage::Rect((100, 100, 200, 40));
        let right = SceneDamage::Rect((2000, 100, 200, 40));
        let merged = merge_scene_damage(Some(left), right);
        assert!(!scene_damage_skips(Some(merged), LEFT));
        assert!(!scene_damage_skips(Some(merged), RIGHT));
    }

    #[test]
    fn full_or_unknown_damage_never_skips_an_output() {
        assert!(!scene_damage_skips(Some(SceneDamage::Full), RIGHT));
        assert!(!scene_damage_skips(None, RIGHT));
        assert!(output_reached_by(SceneDamage::Full, RIGHT));
    }

    #[test]
    fn a_seam_straddling_rect_reaches_both_outputs() {
        let seam = SceneDamage::Rect((1800, 100, 400, 40));
        assert!(output_reached_by(seam, LEFT) && output_reached_by(seam, RIGHT));
    }
}

/// Coalescing flag for the tty wake pipe. `true` means a ping is in the pipe and the ping source
/// callback has not yet cleared it. Only the false-to-true edge writes the pipe.
pub(crate) struct PingGate {
    pending: std::sync::atomic::AtomicBool,
}

impl PingGate {
    pub(crate) const fn new() -> Self {
        Self {
            pending: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Returns true only when this call raised the flag, so the caller must write the pipe.
    pub(crate) fn request(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.pending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Called by the ping source callback before it dispatches. Any request after this writes again.
    pub(crate) fn clear(&self) {
        self.pending
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

/// The single tty wake gate. One tty backend exists per process, so a static is enough.
pub(crate) static DRM_PING_GATE: PingGate = PingGate::new();

#[cfg(test)]
mod frame_callback_debt_tests {
    use super::FRAME_CALLBACK_OWED;

    /// The pass that answers the debt consumes it, so an idle pass after it plans nothing.
    #[test]
    fn callback_debt_is_taken_exactly_once() {
        FRAME_CALLBACK_OWED.with(|owed| owed.set(true));
        assert!(FRAME_CALLBACK_OWED.with(|owed| owed.replace(false)));
        assert!(!FRAME_CALLBACK_OWED.with(|owed| owed.replace(false)));
    }
}

#[cfg(test)]
mod ping_gate_tests {
    use super::PingGate;

    #[derive(Clone, Copy)]
    enum Step {
        Ping,
        Drain,
        Clear,
        Paint,
    }

    /// Simulates the pipe, the gate, the scene version and the last painted version.
    struct Sim {
        gate: PingGate,
        pipe: u32,
        writes: u32,
        state: u32,
        painted: u32,
    }

    impl Sim {
        fn run(steps: &[Step]) -> Sim {
            let mut sim = Sim {
                gate: PingGate::new(),
                pipe: 0,
                writes: 0,
                state: 0,
                painted: 0,
            };
            for step in steps {
                match step {
                    Step::Ping => {
                        sim.state += 1;
                        if sim.gate.request() {
                            sim.pipe += 1;
                            sim.writes += 1;
                        }
                    }
                    Step::Drain => sim.pipe = 0,
                    Step::Clear => sim.gate.clear(),
                    Step::Paint => sim.painted = sim.state,
                }
            }
            sim
        }

        /// A change was made, nothing is painted for it, and no wake is left to paint it.
        fn lost_wake(&self) -> bool {
            self.state != self.painted && self.pipe == 0
        }
    }

    #[test]
    fn repeated_requests_coalesce_into_one_write() {
        let gate = PingGate::new();
        assert!(gate.request());
        assert!(!gate.request());
        assert!(!gate.request());
    }

    #[test]
    fn a_request_after_clear_writes_again() {
        let gate = PingGate::new();
        assert!(gate.request());
        gate.clear();
        assert!(gate.request());
    }

    #[test]
    fn ping_during_dispatch_is_not_lost() {
        // Drain, clear, then a commit lands before the paint snapshot.
        let sim = Sim::run(&[
            Step::Ping,
            Step::Drain,
            Step::Clear,
            Step::Ping,
            Step::Paint,
        ]);
        assert_eq!(sim.writes, 2);
        assert!(!sim.lost_wake());
    }

    #[test]
    fn ping_after_snapshot_is_not_lost() {
        let sim = Sim::run(&[
            Step::Ping,
            Step::Drain,
            Step::Clear,
            Step::Paint,
            Step::Ping,
        ]);
        assert_eq!(sim.writes, 2);
        assert!(!sim.lost_wake());
    }

    #[test]
    fn clearing_after_paint_would_lose_the_wake() {
        // Regression guard for the ordering: a ping between paint and clear is coalesced away.
        let sim = Sim::run(&[
            Step::Ping,
            Step::Drain,
            Step::Paint,
            Step::Ping,
            Step::Clear,
        ]);
        assert_eq!(sim.writes, 1);
        assert!(
            sim.lost_wake(),
            "wrong clear order must reproduce the lost wake"
        );
    }

    #[test]
    fn coalesced_pings_with_one_wake_paint_everything() {
        let sim = Sim::run(&[
            Step::Ping,
            Step::Ping,
            Step::Ping,
            Step::Drain,
            Step::Clear,
            Step::Paint,
        ]);
        assert_eq!(sim.writes, 1);
        assert!(!sim.lost_wake());
        assert_eq!(sim.painted, 3);
    }
}

#[cfg(test)]
mod commit_damage_tests {
    use super::{CommitDamage, SceneRect};

    #[test]
    fn empty_is_the_identity_and_unknown_absorbs() {
        let rect = CommitDamage::Rect((1, 2, 3, 4));
        assert_eq!(CommitDamage::Empty.union(rect), rect);
        assert_eq!(rect.union(CommitDamage::Empty), rect);
        assert_eq!(CommitDamage::Unknown.union(rect), CommitDamage::Unknown);
        assert_eq!(rect.union(CommitDamage::Unknown), CommitDamage::Unknown);
        assert_eq!(
            CommitDamage::Empty.union(CommitDamage::Empty),
            CommitDamage::Empty
        );
    }

    #[test]
    fn two_rects_merge_to_their_bounding_box() {
        let a: SceneRect = (0, 0, 10, 10);
        let b: SceneRect = (20, 5, 10, 10);
        assert_eq!(
            CommitDamage::Rect(a).union(CommitDamage::Rect(b)),
            CommitDamage::Rect((0, 0, 30, 15))
        );
    }
}
