//! Pointer input: motion, hit routing, focus-follows-mouse, and axis scrolling.

use std::cell::RefCell;

use super::hit_cache::{cached_managed_hit, invalidate_managed_hit};
use super::*;
use smithay::input::pointer::{CursorIcon, PointerHandle, RelativeMotionEvent};
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};

/// Scroll events accumulated until the end of one event-loop turn (jay `PendingScroll`).
/// `AxisFrame::value` accumulates but `v120` overwrites, so steps are summed explicitly.
#[derive(Default)]
struct PendingScroll {
    frame: Option<AxisFrame>,
    scheduled: bool,
}

impl PendingScroll {
    fn push(&mut self, frame: AxisFrame) {
        let Some(pending) = self.frame.as_mut() else {
            self.frame = Some(frame);
            return;
        };
        pending.time = frame.time;
        if let Some(source) = frame.source {
            pending.source = Some(source);
        }
        pending.axis.0 += frame.axis.0;
        pending.axis.1 += frame.axis.1;
        if let Some((x, y)) = frame.v120 {
            let steps = pending.v120.get_or_insert((0, 0));
            steps.0 += x;
            steps.1 += y;
        }
        pending.stop.0 |= frame.stop.0;
        pending.stop.1 |= frame.stop.1;
    }

    fn take(&mut self) -> Option<AxisFrame> {
        self.scheduled = false;
        self.frame.take()
    }
}

thread_local! {
    static PENDING_SCROLL: RefCell<PendingScroll> = RefCell::new(PendingScroll::default());
}

/// Pick the first owner that actually contains the point. The same helper makes front-to-back
/// semantics explicit in tests using foreground Dock/Desktop, popup, layer, and managed fixtures.
/// Production hit-testing walks the scene directly (`scene::walk_front_to_back`), so this is
/// only used by tests.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn first_hit<I, T>(
    items: impl IntoIterator<Item = I>,
    hit: impl FnMut(I) -> Option<T>,
) -> Option<T> {
    items.into_iter().find_map(hit)
}

#[derive(Default)]
pub(super) struct PointerTarget {
    pub(super) focus: Option<(WlSurface, Point<f64, Logical>)>,
    pub(super) managed_hit: Option<Hit>,
    /// True even when the scene owner is compositor-only and has no client surface to focus.
    pub(super) scene_hit: bool,
}

/// The pointer constraint in force for one motion event.
///
/// Lock and confine are recorded on the focused surface and mutually exclusive, so a single read
/// of that surface's constraint decides both; the motion path used to query it once per question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MotionConstraint {
    Locked,
    Confined,
}

/// Which part of the scene owns the pixels under the pointer.
///
/// A managed window splits three ways: its client area belongs to the client surface, its
/// decoration belongs to the compositor, and neither may leak to a lower scene owner. The same
/// front-to-back traversal also prevents popups, layer surfaces and unmanaged X11 surfaces from
/// exposing a covered managed window to focus or button handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PointerRoute {
    /// A managed window's client area: forward to that window's surface.
    Client(crate::model::WindowId),
    /// The compositor's own decoration: no client surface receives the pointer.
    Compositor,
    /// Nothing managed here; fall through to docks, menus and the desktop.
    Unmanaged,
}

/// Pointer image for a compositor resize handle: the edge or corner arrow that names the drag.
pub(super) fn resize_cursor(edge: ResizeEdge) -> Option<CursorIcon> {
    Some(match (edge.left, edge.right, edge.top, edge.bottom) {
        (true, false, true, false) => CursorIcon::NwResize,
        (false, true, true, false) => CursorIcon::NeResize,
        (true, false, false, true) => CursorIcon::SwResize,
        (false, true, false, true) => CursorIcon::SeResize,
        (true, false, false, false) | (false, true, false, false) => CursorIcon::EwResize,
        (false, false, true, false) | (false, false, false, true) => CursorIcon::NsResize,
        _ => return None,
    })
}

pub(super) fn pointer_route(hit: Option<Hit>) -> PointerRoute {
    match hit {
        Some(Hit::Client(id)) => PointerRoute::Client(id),
        Some(Hit::Titlebar(_) | Hit::Resize(_) | Hit::Button(_, _)) => PointerRoute::Compositor,
        None => PointerRoute::Unmanaged,
    }
}

/// Route to the actual surface in a client tree; a miss is an input-region/tree hole and lets
/// the front-to-back scene traversal consider the next owner.
pub(super) fn tree_focus_at(
    root: &WlSurface,
    location: Point<f64, Logical>,
    origin: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    under_from_surface_tree(root, location - origin, (0, 0), WindowSurfaceType::ALL).map(
        |(surface, offset)| {
            (
                surface,
                origin + Point::from((f64::from(offset.x), f64::from(offset.y))),
            )
        },
    )
}

/// Pointer focus on an unmanaged X11 window, only when its surface tree accepts the point.
pub(super) fn unmanaged_focus(
    entry: &crate::xwayland::Unmanaged,
    location: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    let geometry = entry.surface.geometry();
    let origin = geometry.loc.to_f64();
    let inside = location.x >= origin.x
        && location.y >= origin.y
        && location.x < origin.x + f64::from(geometry.size.w)
        && location.y < origin.y + f64::from(geometry.size.h);
    if !inside {
        return None;
    }
    let surface = entry.surface.wl_surface()?;
    tree_focus_at(&surface, location, origin)
}

impl State {
    /// Nested measurement only (`FLAMEWM_WAYLAND_SCRIPT_DRAG`): starts a titlebar move at `(x, y)`
    /// as a left press there would. Returns whether a titlebar was under the point.
    pub(crate) fn script_drag_begin(&mut self, x: f64, y: f64) -> bool {
        // The motion path already resolved the owner under the point: walking the scene again for
        // the same hit was a second full hit test.
        let Some(Hit::Titlebar(id)) = self.on_motion((x, y).into(), 0) else {
            return false;
        };
        // Build the grab from the borrowed window first: `set_focus` takes `&mut self`, so the
        // whole managed window was cloned only to end the model borrow before it.
        let Some(grab) = self
            .model
            .get(id)
            .map(|managed| Grab::move_window(id, (x, y), managed, true))
        else {
            return false;
        };
        self.set_focus(Some(id));
        self.grab = Some(grab);
        true
    }

    pub(crate) fn on_motion(&mut self, location: Point<f64, Logical>, time: u32) -> Option<Hit> {
        self.settle_lock_hint();
        // One constraint lookup answers both lock and confine: both are recorded on the focused
        // surface and never apply together, so a second query would only repeat the same data.
        let constrained = self.motion_constraint();
        self.on_motion_resolved(location, time, constrained)
    }

    /// Motion with the pointer constraint already read by the caller: the DRM input path reads it
    /// once for the relative-lock decision and the absolute path that follows.
    pub(crate) fn on_motion_resolved(
        &mut self,
        location: Point<f64, Logical>,
        time: u32,
        constrained: Option<(WlSurface, MotionConstraint)>,
    ) -> Option<Hit> {
        // Observation only. Scripted marquee motion (and XWayland motion) reaches this function
        // directly, without passing through `State::process_input`, so keyboard.rs alone cannot
        // sample it. One gated timestamp serves the input_dispatch sample and the scene handoff;
        // with profiling off it is `None` and no clock is read.
        let motion_at = crate::profile::phase_start();
        if motion_at.is_some() {
            self.phase_action_at.set(motion_at);
        }
        // Backends report the host or device position in `raw_pointer`; the cursor (`pointer`) may
        // stay put while a lock is active, so the relative delta is taken from the raw position.
        let delta = relative_delta(self.raw_pointer, location);
        self.raw_pointer = location;
        if let Some((surface, MotionConstraint::Locked)) = constrained.as_ref() {
            self.send_relative_motion(surface, delta, delta, time);
            // No WM scene action: do not leave a scene boundary for a later unrelated paint.
            self.phase_action_at.take();
            // The locked pointer does not move on screen, so the cached hit under it is still
            // the answer; returning it keeps a locked motion from looking like a hover change.
            return self.pointer_hit;
        }
        // A captured window (active lock or confine, or a hidden cursor, while focused) keeps the
        // pointer in its client rect before any other rule judges the point. Nothing captured is a
        // single thread-local check.
        let location = self.capture_clamped(location);
        let confined = constrained
            .filter(|(_, motion)| *motion == MotionConstraint::Confined)
            .map(|(surface, _)| surface);
        let previous = self.pointer;
        let (location, resolved) = match confined {
            Some(surface) => self.confined_motion(&surface, previous, location),
            None => (location, None),
        };
        let primary = [self.output_rect()];
        let rects = crate::output_layout::pointer_layout(&self.pointer_layout, &primary);
        let (x, y) = crate::output_layout::clamp_point_to_layout(location.x, location.y, rects);
        let clamped = Point::from((x, y));
        // A confined step already resolved its point; keep that answer only when the layout clamp
        // left the point untouched.
        let resolved = resolved.filter(|_| clamped == location);
        let location = clamped;
        self.pointer = location;
        // Set when a live resize grab changed the rect, the one grab outcome that still needs the
        // generic scene repaint below; a move grab requests its own paint only when something moved.
        let mut resize_scene = false;
        // Set when a grab branch already asked for the scene paint, so the common tail below does
        // not ask again: a second request repeats the resize-pacing computation for nothing.
        let mut painted = false;
        // Set when a move grab moved a cursor-slice ring without changing the scene: the common tail
        // then repaints the cursor alone (paced), never a full scene rebuild.
        let mut ring_paint = false;
        if let Some(grab) = self.grab
            && grab_motion_needs_work(grab_anchor(grab), previous, location)
        {
            match grab {
                Grab::Move {
                    id,
                    pointer,
                    start,
                    start_mode,
                    restore,
                    anchor_num,
                    anchor_den,
                    anchor_y,
                    ..
                } => {
                    let (dx, dy) = grab_delta(pointer, (location.x, location.y));
                    let activated = move_activated(dx, dy);
                    // A client-side window draws its own bar: no band in its drag geometry. One
                    // lookup also keeps the pre-move rect for the live-rect guard below; each
                    // `get` walks the managed stack.
                    let (titlebars, previous_rect) = self.model.get(id).map_or_else(
                        || (self.model.titlebars(), None),
                        |window| (window.band_drawn(), Some(window.rect)),
                    );
                    let floating = clamp_move_candidate(
                        move_candidate(
                            start, start_mode, restore, pointer, location, anchor_num, anchor_den,
                            anchor_y, activated,
                        ),
                        self.output_rect(),
                        titlebars,
                    );
                    let floating_frame = frame_for_client(floating, titlebars);
                    // `snapPreviewEnabled` off hides the zone ring only; release still snaps. The
                    // zone is the only consumer of the target here, so the output, work-area and
                    // threshold lookups are skipped while the ring is off.
                    let zone = if self.snap_preview_enabled {
                        let (target, work) = snap_target_and_work(self, location, activated);
                        (target != SnapTarget::None).then(|| {
                            self.model
                                .snap_client_geometry(id, target, work)
                                .map_or(floating_frame, |client| {
                                    frame_for_client(client, titlebars)
                                })
                        })
                    } else {
                        None
                    };
                    let feedback = move_feedback(
                        self.show_content_while_dragging,
                        zone,
                        floating,
                        floating_frame,
                    );
                    // Content mode moves the real window; outline mode leaves it until release.
                    let mut rect_changed = false;
                    if let Some(rect) = feedback.live {
                        self.model.set_rect(id, rect);
                        rect_changed = previous_rect != Some(rect);
                        // `set_rect` bumps the model revision on a real change; a repeated
                        // sub-pixel step leaves both the hit cache and the revision untouched.
                        // Only a cross-output step can change this window's home output (and with
                        // it `wl_surface.enter` and the fractional scale). Rebuilding every
                        // toplevel's home on each in-output step allocates a string and clones a
                        // surface per window per pointer event.
                        if rect_changed
                            && previous_rect
                                .is_some_and(|before| home_output_changed(self, before, rect))
                        {
                            self.refresh_window_outputs();
                        }
                        if rect_changed {
                            self.pending_configure = Some(id);
                        }
                    }
                    let ring_was_visible = self.snap_preview.is_visible();
                    let ring_changed = match feedback.ring {
                        Some(ring) => self.snap_preview.show(ring),
                        None => self.snap_preview.hide(),
                    };
                    let ring_toggled = ring_was_visible != self.snap_preview.is_visible();
                    if needs_scene_rebuild(
                        self.snap_preview.fast(),
                        ring_changed,
                        ring_toggled,
                        rect_changed,
                    ) {
                        self.request_paint();
                        painted = true;
                    } else if ring_changed {
                        // Fast mode: the ring rides the cursor slice, so a moved ring is a cursor-only
                        // paint, the same path the resize ring takes.
                        ring_paint = true;
                    }
                }
                Grab::Resize {
                    id,
                    pointer,
                    start,
                    edge,
                } => {
                    let (dx, dy) = grab_delta(pointer, (location.x, location.y));
                    let rect = edge.resized(start, dx, dy);
                    if self.show_content_while_dragging {
                        // A runtime `showContentWhileDragging` toggle can leave an outline ring
                        // from the previous mode on screen; the live path never draws one.
                        if self.snap_preview.hide() {
                            self.request_paint();
                            painted = true;
                        }
                        // Live mode: sub-step pointer motion leaves the rectangle unchanged (no
                        // configure); a real change is flushed once on the next paint.
                        let unchanged = self.model.get(id).is_some_and(|m| m.rect == rect);
                        self.model.set_rect(id, rect);
                        if !unchanged {
                            self.pending_configure = Some(id);
                            resize_scene = true;
                        }
                    } else {
                        // Outline mode: the client is not reconfigured or repainted while the
                        // pointer moves. Only the landing ring is drawn; release commits once.
                        let band = self.model.get(id).map_or_else(
                            || self.model.titlebars(),
                            crate::model::Managed::band_drawn,
                        );
                        let ring = frame_for_client(rect, band);
                        // The ring is a cursor-slice element: the common tail repaints the cursor
                        // alone (resize-paced), so a ring move never rebuilds the scene. Kill
                        // switch `FLAMEWM_RESIZE_RING_FAST=0`: the ring lives in the scene again.
                        let ring_changed = self.snap_preview.show(ring);
                        if ring_changed && !self.snap_preview.fast() {
                            self.request_paint();
                            painted = true;
                        }
                    }
                }
            }
        }
        let target = match self.grab {
            // A move or resize grab carries its window with the pointer, so that window is the
            // scene owner under it: resolving it directly keeps the drag path off the full
            // front-to-back walk and its per-event allocation.
            Some(Grab::Move { id, .. }) => self.dragged_target(id, location, false),
            Some(Grab::Resize { id, .. }) => self.dragged_target(id, location, true),
            None => resolved.unwrap_or_else(|| self.pointer_target(location)),
        };
        let decor_cursor = match target.managed_hit {
            Some(Hit::Resize(id)) => self.model.get(id).and_then(|window| {
                resize_cursor(resize_edge_at(
                    window.frame(),
                    window.rect,
                    location.x,
                    location.y,
                ))
            }),
            _ => None,
        };
        if self.decor_cursor != decor_cursor {
            self.decor_cursor = decor_cursor;
            self.refresh_cursor_status();
        }
        // `focusFollowsMouse` is off by default: without it, entry only updates hover and the
        // click path still owns focus. A drag never steals focus from the window it is carrying.
        if self.focus_follows_mouse
            && self.grab.is_none()
            && let Some(Hit::Client(id) | Hit::Titlebar(id)) = target.managed_hit
        {
            self.focus_hover(id);
        }
        // The cursor moved, so every motion owes a frame. Only a grab (which moves windows) or a
        // titlebar button hover change alters the scene's pixels; any other motion repaints the
        // cursor alone and reuses the cached scene (`drm::paint`, `scene_build`). Hit tests run only
        // outside a grab, where the target is resolved anyway.
        let scene_changed = match self.grab {
            // A move grab requests its own paint when the rect or the snap ring changed.
            Some(Grab::Move { .. }) => false,
            Some(Grab::Resize { .. }) => resize_scene,
            // A repeated event at the same point cannot change hover: the previous event at this
            // point already requested whatever the hit change needed, so the second full
            // window-stack hit test is skipped.
            None => {
                previous != location
                    && motion_needs_scene(
                        // The previous motion already resolved the owner at this point; the
                        // cached hit answers it without a second window-stack scan.
                        self.pointer_hit,
                        // The walk above already resolved the owner at this point; asking the
                        // model again rescans the whole window stack for the same answer.
                        target.managed_hit,
                    )
            }
        };
        // A grab branch that already requested the scene paint must not repeat the request, and
        // an event at the same point moves no cursor: there is nothing for the frame to show.
        let paint = motion_paint(painted, scene_changed, previous != location);
        if ring_paint {
            // A move grab sets `ring_paint` only with `painted` clear and no scene change, so the
            // cursor paint is the whole owed frame.
            self.request_cursor_paint();
        } else {
            match paint {
                MotionPaint::Scene => self.request_paint(),
                MotionPaint::Pointer => self.request_pointer_motion_paint(),
                MotionPaint::None => {}
            }
        }
        // The boundary stays armed for `take_scene_dirty`, which ends the `dispatch_scene` sample.
        // Only a grab branch or the common tail that actually set scene_dirty owes a sample.
        // Plain cursor motion is deliberately excluded: at device rate it would flood the ring
        // with samples for events that never reached the scene.
        if crate::profile::phase_owed(motion_at.is_some(), motion_owes_phase(painted, paint)) {
            crate::profile::phase_between(
                "input_dispatch",
                motion_at,
                crate::profile::phase_start(),
            );
        } else {
            self.phase_action_at.take();
        }
        let managed_hit = target.managed_hit;
        self.pointer_hit = managed_hit;
        self.update_pointer_focus(location, target.focus, time);
        managed_hit
    }

    /// Synchronize Smithay's pointer focus before routing any pointer event. Calling motion while
    /// an implicit grab is active preserves that grab's delivery target, while stationary presses
    /// and axes still observe the current scene stack.
    pub(super) fn update_pointer_focus(
        &mut self,
        location: Point<f64, Logical>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        time: u32,
    ) {
        // Axis events from this turn reach clients before any motion this focus update sends.
        self.flush_pending_axis();
        self.update_pointer_focus_inner(location, focus, time);
    }

    /// Re-resolves which surface is under the cursor and delivers focus there, without sending a
    /// relative delta (unlike `on_motion`), for callers whose pointer did not move.
    pub(crate) fn resolve_pointer_hover(&mut self) {
        let location = self.pointer;
        let target = self.pointer_target(location);
        self.pointer_hit = target.managed_hit;
        self.update_pointer_focus(location, target.focus, 0);
    }

    /// Re-resolves pointer focus under a stationary cursor after a map, unmap, move or relayout,
    /// since only motion reaches `update_pointer_focus` otherwise. Gated by `refocus_due`, so an
    /// idle frame pays one tuple compare. Returns true when the hover target changed and the caller
    /// owes a scene paint.
    pub(crate) fn refocus_under_cursor(&mut self) -> bool {
        // A captured-cursor owner that changed inside smithay's pointer dispatch re-syncs here,
        // outside it (see `capture_resync_pending`).
        let resynced = self.drain_capture_resync();
        let key = (self.model.revision(), self.focus_revision.surfaces);
        // The idle path stops at the compare: the gate inputs below are only read after a change.
        if self.focus_revision.resolved == key || !refocus_enabled() {
            return resynced;
        }
        let blocked = refocus_blocked(
            self.grab.is_some(),
            self.motion_constraint().is_some(),
            self.refresh_capture().is_some(),
            self.session_locked,
            self.seat.get_pointer().is_some(),
        );
        if !refocus_due(self.focus_revision.resolved, key, blocked) {
            return resynced;
        }
        self.focus_revision.resolved = key;
        let location = self.pointer;
        let before = self.pointer_hit;
        let target = self.pointer_target(location);
        self.pointer_hit = target.managed_hit;
        self.update_pointer_focus(location, target.focus, monotonic_msec());
        resynced || motion_needs_scene(before, target.managed_hit)
    }

    fn update_pointer_focus_inner(
        &mut self,
        location: Point<f64, Logical>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        time: u32,
    ) {
        self.deliver_pointer_focus(location, focus, time, true);
    }

    /// Syncs constraints, then delivers the motion. A release that warps the cursor to a lock hint
    /// (`warp_to_lock_hint`) changes `self.pointer` under this call: the client must then get the
    /// warped point, with focus re-resolved there, or it and the compositor cursor disagree. The
    /// warped delivery runs with `may_warp` off, so one motion syncs at most twice.
    fn deliver_pointer_focus(
        &mut self,
        location: Point<f64, Logical>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        time: u32,
        may_warp: bool,
    ) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let previous = pointer.current_focus();
        // A stretched client is addressed in its own coordinates, so the event carries the
        // client-space point that `tree_focus_at` hit-tested against.
        let client_location = self.client_space_location(focus.as_ref(), location);
        // The same surface at the same client-space point is what the pointer already delivered:
        // a repeated axis or clamped motion would only resend identical coordinates and an empty frame.
        let same_surface = previous.as_ref() == focus.as_ref().map(|(surface, _)| surface);
        // Constraint sync reads only the surfaces it is given, never the pointer's current focus,
        // so it runs before motion takes ownership of `focus`.
        let warped =
            self.sync_pointer_constraints(&pointer, previous, focus.as_ref(), client_location);
        if warped && may_warp {
            let at = self.pointer;
            let target = self.pointer_target(at);
            self.pointer_hit = target.managed_hit;
            return self.deliver_pointer_focus(at, target.focus, time, false);
        }
        if pointer.current_location() == client_location && same_surface {
            return;
        }
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: client_location,
                serial: next_serial(),
                time,
            },
        );
        pointer.frame(self);
    }

    /// The point a client receives for an output-space pointer `location`: the client's own
    /// coordinates when its window is stretched over the output, otherwise `location` unchanged.
    fn client_space_location(
        &self,
        focus: Option<&(WlSurface, Point<f64, Logical>)>,
        location: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let Some((surface, _)) = focus else {
            return location;
        };
        let Some(id) = self.window_for_surface(surface) else {
            return location;
        };
        // Only a stretched window is addressed in client space. Checking the stretch first keeps
        // the window-stack lookup for its rect off the common, unstretched path.
        let Some(stretch) = self.window_stretch(id) else {
            return location;
        };
        let Some(rect) = self.model.get(id) else {
            return location;
        };
        let origin = (f64::from(rect.rect.x), f64::from(rect.rect.y));
        let (x, y) =
            crate::fullscreen_stretch::to_client_space((location.x, location.y), origin, stretch);
        Point::from((x, y))
    }

    /// The constraint in force for this motion event, read once from the focused surface's data.
    pub(crate) fn motion_constraint(&self) -> Option<(WlSurface, MotionConstraint)> {
        let pointer = self.seat.get_pointer()?;
        let surface = pointer.current_focus()?;
        let motion = with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint.filter(|constraint| constraint.is_active())?;
            Some(match *constraint {
                PointerConstraint::Locked(_) => MotionConstraint::Locked,
                PointerConstraint::Confined(_) => MotionConstraint::Confined,
            })
        })?;
        Some((surface, motion))
    }

    /// The surface holding an active pointer lock, if any. While it holds, pointer focus stays on it
    /// and is not re-hit-tested: the cursor position is not the game's position and must not decide focus.
    pub(super) fn locked_focus(&self) -> Option<WlSurface> {
        self.motion_constraint()
            .and_then(|(surface, motion)| (motion == MotionConstraint::Locked).then_some(surface))
    }

    /// Relative motion while the focused surface holds a pointer lock. The caller passes the
    /// constraint it already read; `false` means no lock is active, so it runs the absolute path
    /// with the same value. The device delta is applied to the raw position without clamping to
    /// the output: the locked cursor stays put, and a game reading relative motion must see every
    /// count, including motion past an output edge.
    pub(crate) fn on_relative_motion(
        &mut self,
        delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        time: u32,
        constrained: Option<&(WlSurface, MotionConstraint)>,
    ) -> bool {
        let Some((surface, MotionConstraint::Locked)) = constrained else {
            return false;
        };
        self.raw_pointer = locked_raw_step(self.raw_pointer, delta);
        self.send_relative_motion(surface, delta, unaccel, time);
        true
    }

    fn send_relative_motion(
        &mut self,
        surface: &WlSurface,
        delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        time: u32,
    ) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // The origin of the focus is not used by the relative path; the cursor location stands in.
        let focus = Some((surface.clone(), self.pointer));
        let event = RelativeMotionEvent {
            delta,
            // The unaccelerated device delta, as zwp_relative_pointer_v1 defines `dx_unaccel`.
            delta_unaccel: unaccel,
            utime: u64::from(time) * 1000,
        };
        pointer.relative_motion(self, focus, &event);
        pointer.frame(self);
    }

    /// Confines a candidate position and, when the candidate is accepted, hands back the scene
    /// target already resolved there. A confined pointer otherwise resolves the same point twice:
    /// once to decide the step, then again for the hover and focus update.
    fn confined_motion(
        &self,
        surface: &WlSurface,
        previous: Point<f64, Logical>,
        candidate: Point<f64, Logical>,
    ) -> (Point<f64, Logical>, Option<PointerTarget>) {
        let Some(pointer) = self.seat.get_pointer() else {
            return (candidate, None);
        };
        let resolved = self.pointer_target(candidate);
        let inside = match resolved.focus.as_ref() {
            Some((hit, origin)) if hit == surface => {
                let local = candidate - *origin;
                let contains = with_pointer_constraint(surface, &pointer, |c| {
                    c.and_then(|c| c.region().map(|r| region_hit(r, local)))
                });
                constraint_wanted(true, contains)
            }
            _ => false,
        };
        let location = confined_step(previous, candidate, inside);
        (location, inside.then_some(resolved))
    }

    /// Target for the window an active move or resize grab carries. The dragged frame follows the
    /// pointer, so a full scene walk would only re-discover it every event; the decoration band
    /// still yields no client focus, exactly as the routed walk does.
    fn dragged_target(
        &self,
        id: WindowId,
        location: Point<f64, Logical>,
        resize: bool,
    ) -> PointerTarget {
        let Some(rect) = self.model.get(id).map(|window| window.rect) else {
            return PointerTarget::default();
        };
        let origin = Point::from((f64::from(rect.x), f64::from(rect.y)));
        let focus = rect
            .contains(location.x, location.y)
            .then(|| self.window_wl_surface(id))
            .flatten()
            .and_then(|surface| tree_focus_at(&surface, location, origin));
        PointerTarget {
            focus,
            managed_hit: resize.then_some(Hit::Resize(id)),
            scene_hit: true,
        }
    }

    /// Activates or deactivates the pointer constraints of the surfaces the pointer left or entered.
    /// Smithay sends `locked`/`confined` only when asked, so the compositor owns this policy.
    /// Returns `true` when a release warped the cursor to a lock hint.
    fn sync_pointer_constraints(
        &mut self,
        pointer: &PointerHandle<Self>,
        previous: Option<WlSurface>,
        next: Option<&(WlSurface, Point<f64, Logical>)>,
        location: Point<f64, Logical>,
    ) -> bool {
        let mut warped = false;
        if let Some(old) = previous.filter(|old| next.is_none_or(|(new, _)| new != old)) {
            warped |= self.release_constraint(&old, pointer);
        }
        let Some((surface, origin)) = next else {
            return warped;
        };
        let local = location - *origin;
        let Some((active, contains)) = with_pointer_constraint(surface, pointer, |c| {
            c.map(|c| (c.is_active(), c.region().map(|r| region_hit(r, local))))
        }) else {
            return warped;
        };
        // A managed window's constraint is wanted only while that window holds keyboard focus.
        let wanted = constraint_wanted(true, contains) && self.constraint_focus_allowed(surface);
        match constraint_transition(active, wanted) {
            Some(true) => {
                with_pointer_constraint(surface, pointer, |c| {
                    if let Some(c) = c {
                        c.activate();
                    }
                });
                self.refresh_capture();
            }
            Some(false) => warped |= self.release_constraint(surface, pointer),
            None => {}
        }
        warped
    }

    /// Deactivates an active constraint on `surface`. A lock that carries a cursor position hint
    /// (zwp_locked_pointer_v1 `set_cursor_position_hint`, which Xwayland's warp emulation sends) warps
    /// the compositor cursor to that hint on unlock, as the protocol specifies. The hint is read before
    /// `deactivate`, because a oneshot lock is destroyed by it.
    /// Returns `true` when the release warped the cursor to a lock hint.
    pub(super) fn release_constraint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
    ) -> bool {
        let hint = with_pointer_constraint(surface, pointer, |c| {
            let c = c.filter(|c| c.is_active())?;
            let hint = match &*c {
                PointerConstraint::Locked(locked) => locked.cursor_position_hint(),
                PointerConstraint::Confined(_) => None,
            };
            c.deactivate();
            hint
        });
        self.refresh_capture();
        match hint {
            Some(hint) => {
                self.lock_hint = None;
                self.warp_to_lock_hint(surface, hint)
            }
            None => {
                // The lock moved raw_pointer without moving the cursor; the next motion must start
                // from the cursor, not from that drift.
                self.raw_pointer = self.pointer;
                false
            }
        }
    }

    /// Applies a committed lock hint once its lock no longer exists. A lock that is merely inactive
    /// (pointer elsewhere) still exists and keeps the hint; a destroyed one (Xwayland's warp
    /// emulation drops its oneshot lock this way) has no callback, so the next pointer update
    /// finds it gone and warps there.
    pub(crate) fn settle_lock_hint(&mut self) {
        // Kill switch off: no warp, so a queued hint is dropped rather than kept for a later warp.
        if !super::capture::clamp_enabled() {
            self.lock_hint = None;
            return;
        }
        let Some((surface, _)) = self.lock_hint.as_ref() else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // While the lock still exists the hint stays queued; probing by reference keeps that
        // common case free of a focused-surface clone.
        if with_pointer_constraint(surface, &pointer, |c| c.is_some()) {
            return;
        }
        let Some((surface, hint)) = self.lock_hint.take() else {
            return;
        };
        self.warp_to_lock_hint(&surface, hint);
    }

    /// Moves the compositor cursor to a lock's position hint. The hint is surface-local in the
    /// client's own units, so a stretched window maps it back through the stretch first.
    /// Returns `true` when the cursor moved. The hint is converted through the client rect (the
    /// surface origin, below any titlebar) and the stretch, and clamped into that rect in f64.
    fn warp_to_lock_hint(&mut self, surface: &WlSurface, hint: Point<f64, Logical>) -> bool {
        // Kill switch off: the cursor is never warped, and no warped re-delivery follows.
        if !super::capture::clamp_enabled() {
            return false;
        }
        let Some(id) = self.window_for_surface(surface) else {
            return false;
        };
        let Some(rect) = self.model.get(id).map(|window| window.rect) else {
            return false;
        };
        let stretch = self.window_stretch(id);
        let (px, py) = super::capture::hint_output_point((hint.x, hint.y), rect, stretch);
        let location = Point::from((px, py));
        self.pointer = location;
        self.raw_pointer = location;
        self.pointer_hit = None;
        // A warp is a scene change outside the motion path: never answer from the old point.
        invalidate_managed_hit();
        self.request_cursor_paint();
        true
    }

    /// Resolve the first front-to-back scene owner under the pointer. It supplies both the
    /// client surface focus and, only for a managed winner, its compositor hit classification.
    pub(super) fn pointer_target(&self, location: Point<f64, Logical>) -> PointerTarget {
        use crate::scene::SceneItem;

        if !crate::session_lock::windows_reachable(self.session_locked) {
            // Locked: the pointer reaches the lock surface alone. Windows behind the lock get no
            // focus, decoration hits (close, maximize) or move/resize grabs.
            // Each output's lock surface is drawn at that output's origin, so the surface origin
            // is that output's rect corner, not (0, 0).
            let index =
                crate::output_layout::output_at(&self.pointer_layout, location.x, location.y);
            let origin = index
                .and_then(|i| self.pointer_layout.get(i))
                .map_or((0.0, 0.0), |rect| (f64::from(rect.x), f64::from(rect.y)));
            let on_output = index
                .and_then(|i| self.layout_outputs.get(i))
                .and_then(|name| {
                    crate::session_lock::newest_live_for(
                        &self.locked_outputs,
                        |locked| locked.output_name.as_str(),
                        |locked| locked.surface.alive(),
                        name,
                    )
                });
            let focus = match on_output {
                Some(locked) => Some((locked.surface.wl_surface().clone(), Point::from(origin))),
                None => self
                    .lock_surface()
                    .map(|lock| (lock.wl_surface().clone(), Point::from((0.0, 0.0)))),
            };
            return PointerTarget {
                focus,
                managed_hit: None,
                scene_hit: true,
            };
        }

        // Hit lookups resolve against the placed row the pointer is clamped to: a point on no
        // output (a gap or past the row) has no scene owner. Single output keeps the open lookup.
        if !crate::output_layout::hit_on_layout(&self.pointer_layout, location.x, location.y) {
            return PointerTarget::default();
        }

        // One managed hit answers "which window owns this point" for the whole walk, so resolve it
        // lazily once: re-asking inside every managed entry rescans the window stack per entry,
        // which is quadratic for a point no window covers (the desktop between windows).
        let mut managed: Option<Option<Hit>> = None;
        // Allocation-free: the scene walk stops at the first owner that claims the point.
        crate::scene::walk_front_to_back(self, |item| match item {
            SceneItem::Layer { surface, origin } => {
                let origin = origin.to_f64();
                surface
                    .surface_under(location - origin, WindowSurfaceType::ALL)
                    .map(|(surface, offset)| PointerTarget {
                        focus: Some((
                            surface,
                            origin + Point::from((f64::from(offset.x), f64::from(offset.y))),
                        )),
                        managed_hit: None,
                        scene_hit: true,
                    })
            }
            SceneItem::Unmanaged(index) => self
                .unmanaged
                .get(index)
                .and_then(|entry| unmanaged_focus(entry, location))
                .map(|focus| PointerTarget {
                    focus: Some(focus),
                    managed_hit: None,
                    scene_hit: true,
                }),
            SceneItem::Popup { surface, origin } => {
                let origin = origin.to_f64();
                tree_focus_at(&surface, location, origin).map(|focus| PointerTarget {
                    focus: Some(focus),
                    managed_hit: None,
                    scene_hit: true,
                })
            }
            SceneItem::Managed(id) => {
                // One cached classification per point per model generation: an unchanged point
                // does not rebuild every frame rectangle in the stack. Surface focus, popups and
                // input regions are still resolved below by the live scene walk.
                let hit =
                    (*managed.get_or_insert_with(|| cached_managed_hit(&self.model, location)))?;
                let hit_id = match hit {
                    Hit::Button(window, _)
                    | Hit::Titlebar(window)
                    | Hit::Resize(window)
                    | Hit::Client(window) => window,
                };
                if hit_id != id {
                    return None;
                }
                match pointer_route(Some(hit)) {
                    PointerRoute::Client(id) => {
                        let rect = self.model.get(id)?.rect;
                        let origin = Point::from((f64::from(rect.x), f64::from(rect.y)));
                        let surface = self.window_wl_surface(id)?;
                        // A stretched client is hit-tested in its own coordinates: the output point
                        // maps back through the stretch before the surface tree is searched.
                        let focus = match self.window_stretch(id) {
                            Some(stretch) => {
                                let (x, y) = crate::fullscreen_stretch::to_client_space(
                                    (location.x, location.y),
                                    (origin.x, origin.y),
                                    stretch,
                                );
                                tree_focus_at(&surface, Point::from((x, y)), origin)?
                            }
                            None => tree_focus_at(&surface, location, origin)?,
                        };
                        Some(PointerTarget {
                            focus: Some(focus),
                            managed_hit: Some(hit),
                            scene_hit: true,
                        })
                    }
                    // Decorations are an opaque compositor owner, not a reason to continue
                    // down the scene and focus a covered dock or desktop.
                    PointerRoute::Compositor => Some(PointerTarget {
                        focus: None,
                        managed_hit: Some(hit),
                        scene_hit: true,
                    }),
                    PointerRoute::Unmanaged => None,
                }
            }
        })
        .unwrap_or_default()
    }

    pub(super) fn on_axis<I: InputBackend>(&mut self, event: &impl PointerAxisEvent<I>) {
        if self.seat.get_pointer().is_none() {
            return;
        }
        // One read each: the source is consulted once per axis and the time twice per event.
        let time = event.time_msec();
        let source = event.source();
        let mut frame = AxisFrame::new(time).source(source);
        for axis in [Axis::Horizontal, Axis::Vertical] {
            if let Some(amount) = event.amount(axis) {
                frame = frame.value(axis, amount);
            }
            if source == AxisSource::Wheel
                && let Some(steps) = event.amount_v120(axis)
            {
                frame = frame.v120(axis, steps as i32);
            }
        }
        let first = PENDING_SCROLL.with(|pending| {
            let mut pending = pending.borrow_mut();
            let first = !pending.scheduled;
            pending.push(frame);
            pending.scheduled = true;
            first
        });
        if first {
            // Idle runs after this loop turn's event sources: all its axis events form one frame.
            self.loop_handle
                .insert_idle(|state| state.flush_pending_axis());
        }
    }

    /// Deliver one turn's accumulated axis events as one frame (jay `PendingScroll::take`).
    pub(crate) fn flush_pending_axis(&mut self) {
        let Some(frame) = PENDING_SCROLL.with(|pending| pending.borrow_mut().take()) else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = self.pointer;
        if self.locked_focus().is_none() {
            // A popup or layer can map or unmap without moving the pointer or bumping the model,
            // so every axis frame re-hit-tests the live scene as before.
            let target = self.pointer_target(location);
            self.update_pointer_focus_inner(location, target.focus, frame.time);
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}

/// True when a geometry change lands a window's home on a different output row.
///
/// Only such a step can change which output a window belongs to, so a drag rebuilds the output
/// assignments then and not on every in-output step.
fn home_output_changed(state: &State, previous: Rect, next: Rect) -> bool {
    let primary = [state.output_rect()];
    let outputs = crate::output_layout::pointer_layout(&state.pointer_layout, &primary);
    crate::output_layout::output_for_rect(outputs, previous)
        != crate::output_layout::output_for_rect(outputs, next)
}

/// A constraint is wanted while the pointer is over its surface and, when it has a region, inside.
pub(super) fn constraint_wanted(over_surface: bool, region_contains: Option<bool>) -> bool {
    over_surface && region_contains.unwrap_or(true)
}

/// The activation change a constraint needs, or `None` when it already matches the wanted state.
pub(super) fn constraint_transition(active: bool, wanted: bool) -> Option<bool> {
    (active != wanted).then_some(wanted)
}

/// A confined pointer keeps its previous position when the candidate would leave the region.
pub(super) fn confined_step(
    previous: Point<f64, Logical>,
    candidate: Point<f64, Logical>,
    inside: bool,
) -> Point<f64, Logical> {
    if inside { candidate } else { previous }
}

/// The base of a device-relative move: the raw position when locked, the cursor otherwise.
/// The motion path now reads the base from the state it already established (see
/// `drm::input::apply_motion`), so only the unit tests still exercise this pure rule.
#[cfg(test)]
pub(super) fn pick_relative_base(
    locked: bool,
    pointer: Point<f64, Logical>,
    raw: Point<f64, Logical>,
) -> Point<f64, Logical> {
    if locked { raw } else { pointer }
}

/// Relative motion is the raw position change; with no acceleration the unaccelerated delta matches it.
pub(super) fn relative_delta(
    raw_previous: Point<f64, Logical>,
    raw_next: Point<f64, Logical>,
) -> Point<f64, Logical> {
    raw_next - raw_previous
}

/// The raw device position after one locked relative step. Deliberately unclamped: clamping it to
/// the output would swallow the overshoot past an edge and make the game's motion stop short.
pub(super) fn locked_raw_step(
    raw: Point<f64, Logical>,
    delta: Point<f64, Logical>,
) -> Point<f64, Logical> {
    raw + delta
}

/// Integer key of a grab position. Everything a grab derives from the pointer rounds it either as
/// an offset from the grab anchor (the move/resize rect) or as an absolute point (snap target and
/// restore geometry). A motion that changes none of these four values cannot change the ring, the
/// rectangle or the snap target.
pub(super) fn grab_position_key(
    anchor: (f64, f64),
    pointer: Point<f64, Logical>,
) -> (i32, i32, i32, i32) {
    (
        (pointer.x - anchor.0).round() as i32,
        (pointer.y - anchor.1).round() as i32,
        pointer.x.round() as i32,
        pointer.y.round() as i32,
    )
}

/// Whether a grab motion crossed a pixel boundary and must recompute geometry. Sub-pixel and
/// duplicate events inside one frame reuse the last result instead of repeating the output and
/// work-area lookups on every event.
pub(super) fn grab_motion_needs_work(
    anchor: (f64, f64),
    previous: Point<f64, Logical>,
    current: Point<f64, Logical>,
) -> bool {
    grab_position_key(anchor, previous) != grab_position_key(anchor, current)
}

/// The pointer that anchored a move or resize grab; the key above is measured from it.
pub(super) fn grab_anchor(grab: Grab) -> (f64, f64) {
    match grab {
        Grab::Move { pointer, .. } | Grab::Resize { pointer, .. } => pointer,
    }
}

/// The titlebar button a hit names: the only pointer-dependent pixels the scene draws (hover
/// feedback). Resize, titlebar and client hits change the cursor image, not the scene.
pub(super) fn hover_button(hit: Option<Hit>) -> Option<(WindowId, Button)> {
    match hit {
        Some(Hit::Button(id, button)) => Some((id, button)),
        _ => None,
    }
}

/// Whether a pointer move from one hit to another changes the scene's pixels. Motion inside one
/// hit region (or across regions that draw nothing) needs only a cursor repaint.
pub(super) fn motion_needs_scene(before: Option<Hit>, after: Option<Hit>) -> bool {
    hover_button(before) != hover_button(after)
}

/// The single paint one motion event owes. A grab branch that already requested the paint wins;
/// otherwise a scene change wins over a cursor move, and a stationary event owes nothing. Keeping
/// the choice in one pure decision prevents a grab and the common tail from queueing two frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MotionPaint {
    None,
    Pointer,
    Scene,
}

pub(super) fn motion_paint(painted: bool, scene_changed: bool, moved: bool) -> MotionPaint {
    if painted {
        MotionPaint::None
    } else if scene_changed {
        MotionPaint::Scene
    } else if moved {
        MotionPaint::Pointer
    } else {
        MotionPaint::None
    }
}

/// Pure recording predicate: a motion owes a phase only when a scene paint was actually
/// requested, either by a grab branch (`painted`) or by the common tail (`MotionPaint::Scene`).
/// A cursor-only move (`MotionPaint::Pointer`) never does.
pub(super) const fn motion_owes_phase(painted: bool, paint: MotionPaint) -> bool {
    painted || matches!(paint, MotionPaint::Scene)
}

/// Surface-local region test; the protocol region is in integer surface coordinates.
fn region_hit(
    region: &smithay::wayland::compositor::RegionAttributes,
    local: Point<f64, Logical>,
) -> bool {
    region.contains(Point::<i32, Logical>::from((
        local.x.round() as i32,
        local.y.round() as i32,
    )))
}

/// Kill switch `FLAMEWM_POINTER_REFOCUS=0`: focus is re-resolved only by motion, as before. Read once.
pub(crate) fn refocus_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("FLAMEWM_POINTER_REFOCUS").map_or(true, |v| v != "0"))
}

/// Whether a stationary-cursor refocus must wait: a grab moves the pointer's own target, a pointer
/// constraint or capture owns the cursor position, a session lock owns focus, and without a pointer
/// there is no position to resolve.
pub(crate) fn refocus_blocked(
    grab: bool,
    constrained: bool,
    captured: bool,
    session_locked: bool,
    has_pointer: bool,
) -> bool {
    grab || constrained || captured || session_locked || !has_pointer
}

/// Whether focus must be re-resolved now: nothing blocks it, and the revision pair differs from the
/// pair of the last resolve. An unchanged pair (every idle frame) is false.
pub(crate) fn refocus_due(resolved: (u64, u64), current: (u64, u64), blocked: bool) -> bool {
    !blocked && resolved != current
}

/// Monotonic milliseconds for a focus delivery that has no backend timestamp.
fn monotonic_msec() -> u32 {
    let time: std::time::Duration = smithay::utils::Clock::<smithay::utils::Monotonic>::new()
        .now()
        .into();
    u32::try_from(time.as_millis()).unwrap_or(0)
}

#[cfg(test)]
mod refocus_tests {
    use super::*;

    #[test]
    fn unchanged_revision_pair_is_never_due() {
        assert!(!refocus_due((4, 2), (4, 2), false));
    }

    #[test]
    fn model_or_surface_revision_change_is_due_when_unblocked() {
        assert!(refocus_due((4, 2), (5, 2), false));
        assert!(refocus_due((4, 2), (4, 3), false));
    }

    #[test]
    fn blocked_refocus_waits_and_is_due_once_the_block_lifts() {
        assert!(!refocus_due((0, 0), (1, 0), true));
        assert!(refocus_due((0, 0), (1, 0), false));
    }

    #[test]
    fn each_blocking_state_blocks_and_a_quiet_pointer_does_not() {
        assert!(refocus_blocked(true, false, false, false, true));
        assert!(refocus_blocked(false, true, false, false, true));
        assert!(refocus_blocked(false, false, true, false, true));
        assert!(refocus_blocked(false, false, false, true, true));
        assert!(refocus_blocked(false, false, false, false, false));
        assert!(!refocus_blocked(false, false, false, false, true));
    }
}

#[cfg(test)]
mod motion_repaint_tests {
    use super::*;

    /// Plain desktop motion (no hit before or after) never needs the scene: a cursor paint only.
    #[test]
    fn motion_over_empty_desktop_is_cursor_only() {
        assert!(!motion_needs_scene(None, None));
    }

    /// Moving inside one window's client area or across its titlebar leaves the pixels unchanged.
    #[test]
    fn motion_between_non_button_hits_is_cursor_only() {
        assert!(!motion_needs_scene(
            Some(Hit::Client(7)),
            Some(Hit::Client(7))
        ));
        assert!(!motion_needs_scene(
            Some(Hit::Client(7)),
            Some(Hit::Titlebar(7))
        ));
        assert!(!motion_needs_scene(
            Some(Hit::Titlebar(7)),
            Some(Hit::Resize(7))
        ));
        assert!(!motion_needs_scene(None, Some(Hit::Client(7))));
    }

    /// Entering, leaving or moving between titlebar buttons changes the hover feedback in the scene.
    #[test]
    fn titlebar_button_hover_changes_need_the_scene() {
        let min = Hit::Button(7, Button::Minimize);
        let close = Hit::Button(7, Button::Close);
        assert!(motion_needs_scene(None, Some(min)));
        assert!(motion_needs_scene(Some(min), None));
        assert!(motion_needs_scene(Some(min), Some(close)));
        assert!(!motion_needs_scene(Some(min), Some(min)));
    }

    /// One event owes at most one paint: a grab's own request suppresses the tail, a scene change
    /// beats a cursor move, and a duplicate event at the same point owes nothing.
    #[test]
    fn motion_owes_exactly_one_coalesced_paint() {
        assert_eq!(motion_paint(false, false, false), MotionPaint::None);
        assert_eq!(motion_paint(false, false, true), MotionPaint::Pointer);
        assert_eq!(motion_paint(false, true, true), MotionPaint::Scene);
        assert_eq!(motion_paint(true, true, true), MotionPaint::None);
        assert_eq!(motion_paint(true, false, false), MotionPaint::None);
    }

    /// A cursor-only move is the dominant marquee event; it must never emit a phase sample.
    #[test]
    fn phase_is_owed_only_for_a_scene_paint() {
        assert!(!motion_owes_phase(false, motion_paint(false, false, true)));
        assert!(!motion_owes_phase(false, motion_paint(false, false, false)));
        assert!(motion_owes_phase(false, motion_paint(false, true, true)));
        assert!(motion_owes_phase(true, motion_paint(true, false, true)));
    }

    /// Scene-building count over one simulated second of desktop motion at 1 kHz with a titlebar
    /// crossing: the pure decision gives one scene rebuild per button-hover transition, and every
    /// other event is a cursor paint on the cached scene.
    #[cfg(feature = "drm")]
    #[test]
    fn one_second_of_motion_rebuilds_the_scene_only_on_hover_transitions() {
        use crate::state::{SceneBuild, scene_build};
        let mut hits = Vec::with_capacity(1000);
        for step in 0..1000u32 {
            // Pointer walks across the desktop, then over a button for 10 events and off again.
            let hit = match step {
                400..=409 => Some(Hit::Button(7, Button::Close)),
                _ => None,
            };
            hits.push(hit);
        }
        let mut previous = None;
        let (mut rebuilds, mut cursor_only) = (0u32, 0u32);
        let mut cached = false;
        for hit in hits {
            let scene_dirty = motion_needs_scene(previous, hit);
            match scene_build(cached, scene_dirty) {
                SceneBuild::Full => rebuilds += 1,
                SceneBuild::CursorOnly => cursor_only += 1,
            }
            cached = true;
            previous = hit;
        }
        // Two transitions (enter and leave) and the first event that builds the cache.
        assert_eq!(rebuilds, 3);
        assert_eq!(cursor_only, 997);
    }
}

#[cfg(test)]
mod pointer_constraint_tests {
    use super::*;

    #[test]
    fn wanted_requires_surface_and_region() {
        assert!(constraint_wanted(true, None));
        assert!(constraint_wanted(true, Some(true)));
        assert!(!constraint_wanted(true, Some(false)));
        assert!(!constraint_wanted(false, None));
        assert!(!constraint_wanted(false, Some(true)));
    }

    /// A changed input region must be observed on the next stationary event: the surface tree is
    /// still walked, and the region test rounds surface-local coordinates to integer surface pixels.
    #[test]
    fn input_region_change_is_observed_without_motion() {
        use smithay::utils::Rectangle;
        use smithay::wayland::compositor::{RectangleKind, RegionAttributes};

        let region = RegionAttributes {
            rects: vec![
                (RectangleKind::Add, Rectangle::from_size((10, 10).into())),
                (RectangleKind::Subtract, Rectangle::from_size((5, 5).into())),
            ],
        };
        assert!(!region_hit(&region, (4.4, 4.4).into()));
        assert!(region_hit(&region, (5.2, 5.4).into()));
        assert!(region_hit(&region, (9.4, 9.4).into()));

        // The same point with a different region flips the decision with no pointer motion: the
        // check is on the live region, never on the cached decoration hit.
        assert!(!constraint_wanted(
            true,
            Some(region_hit(&region, (4.0, 4.0).into()))
        ));
        assert!(constraint_wanted(
            true,
            Some(region_hit(&region, (5.0, 5.0).into()))
        ));
        let empty = RegionAttributes::default();
        assert!(!constraint_wanted(
            true,
            Some(region_hit(&empty, (5.0, 5.0).into()))
        ));
    }

    #[test]
    fn transition_only_when_state_differs() {
        assert_eq!(constraint_transition(false, true), Some(true));
        assert_eq!(constraint_transition(true, false), Some(false));
        assert_eq!(constraint_transition(true, true), None);
        assert_eq!(constraint_transition(false, false), None);
    }

    #[test]
    fn confined_keeps_previous_position_outside() {
        let previous = Point::<f64, Logical>::from((10.0, 10.0));
        let candidate = Point::<f64, Logical>::from((500.0, 10.0));
        assert_eq!(confined_step(previous, candidate, true), candidate);
        assert_eq!(confined_step(previous, candidate, false), previous);
    }

    #[test]
    fn relative_base_is_raw_only_when_locked() {
        let pointer = Point::<f64, Logical>::from((10.0, 10.0));
        let raw = Point::<f64, Logical>::from((50.0, 60.0));
        assert_eq!(pick_relative_base(false, pointer, raw), pointer);
        assert_eq!(pick_relative_base(true, pointer, raw), raw);
        // Without any constraint the raw position equals the cursor, so both bases agree.
        assert_eq!(
            pick_relative_base(false, pointer, pointer),
            pick_relative_base(true, pointer, pointer)
        );
    }

    #[test]
    fn relative_delta_is_raw_change() {
        let a = Point::<f64, Logical>::from((100.0, 40.0));
        let b = Point::<f64, Logical>::from((103.5, 37.0));
        assert_eq!(relative_delta(a, b), Point::from((3.5, -3.0)));
        assert_eq!(relative_delta(b, b), Point::from((0.0, 0.0)));
    }

    /// A locked step moves the raw position by the whole delta, even past the output edge. Clamping
    /// it there (the absolute path) swallowed the overshoot: the game saw motion stop at the edge.
    #[test]
    fn locked_step_is_not_clamped_to_the_output() {
        let edge = Point::<f64, Logical>::from((1919.0, 5.0));
        let stepped = locked_raw_step(edge, Point::from((40.0, -12.0)));
        assert_eq!(stepped, Point::from((1959.0, -7.0)));
        // Coming back is measured from the unclamped position, so no count is lost on the way.
        let back = locked_raw_step(stepped, Point::from((-40.0, 12.0)));
        assert_eq!(back, edge);
    }

    /// Travel across several locked steps accumulates every delta: the sum of the raw steps equals
    /// the raw distance, even with the raw position far outside a 1920x1080 output.
    #[test]
    fn locked_steps_accumulate_past_every_edge() {
        let deltas = [
            (700.0, 0.0),
            (700.0, 0.0),
            (700.0, 0.0),
            (0.0, -900.0),
            (0.0, -900.0),
        ];
        let mut raw = Point::<f64, Logical>::from((960.0, 540.0));
        for d in deltas {
            raw = locked_raw_step(raw, Point::from(d));
        }
        assert_eq!(raw, Point::from((960.0 + 2100.0, 540.0 - 1800.0)));
        assert!(
            raw.x > 1920.0 && raw.y < 0.0,
            "travel must not stop at the output edge"
        );
    }

    /// Unlocked motion is clamped to the output: the absolute path keeps the cursor on screen.
    #[test]
    fn unlocked_motion_is_clamped_to_the_output() {
        let output = [crate::model::Rect::new(0, 0, 1920, 1080)];
        let (x, y) = crate::output_layout::clamp_point_to_layout(2500.0, -40.0, &output);
        assert!(
            x < 1920.0 && x >= 0.0 && y >= 0.0 && y < 1080.0,
            "got ({x}, {y})"
        );
    }

    #[test]
    fn grab_key_uses_rounded_offset_and_absolute_point() {
        let anchor = (10.2, 20.2);
        let p = Point::<f64, Logical>::from((30.6, 41.2));
        assert_eq!(grab_position_key(anchor, p), (20, 21, 31, 41));
    }

    #[test]
    fn subpixel_grab_motion_is_coalesced() {
        let anchor = (10.0, 20.0);
        let a = Point::<f64, Logical>::from((30.2, 41.3));
        let b = Point::<f64, Logical>::from((30.49, 41.49));
        assert!(!grab_motion_needs_work(anchor, a, b));
        assert!(!grab_motion_needs_work(anchor, a, a));
    }

    #[test]
    fn grab_motion_crossing_any_rounded_boundary_is_processed() {
        let a = Point::<f64, Logical>::from((30.2, 41.3));
        // Offset delta crosses 20 -> 21.
        let anchor = (10.0, 20.0);
        let by_offset = Point::<f64, Logical>::from((30.6, 41.3));
        assert!(grab_motion_needs_work(anchor, a, by_offset));
        // Absolute point crosses 30 -> 31 while the offset step stays 31.
        let shifted_anchor = (-0.4, 20.0);
        let by_point = Point::<f64, Logical>::from((30.6, 41.3));
        assert!(grab_motion_needs_work(shifted_anchor, a, by_point));
    }
}

#[cfg(test)]
mod scroll_coalescing_tests {
    use super::*;

    #[test]
    fn multiple_axis_events_become_one_frame() {
        let mut pending = PendingScroll::default();
        for (time, value, steps) in [(10, 2.0, 120), (11, -0.5, -120), (12, 4.0, 240)] {
            pending.push(
                AxisFrame::new(time)
                    .source(AxisSource::Wheel)
                    .value(Axis::Vertical, value)
                    .v120(Axis::Vertical, steps),
            );
        }
        pending.push(
            AxisFrame::new(13)
                .source(AxisSource::Finger)
                .stop(Axis::Vertical),
        );
        let frame = pending.take().unwrap();
        assert_eq!(frame.axis.1, 5.5);
        assert_eq!(frame.v120, Some((0, 240)));
        assert_eq!(frame.source, Some(AxisSource::Finger));
        assert_eq!(frame.time, 13);
        assert!(frame.stop.1);
        assert!(pending.take().is_none());
    }
}
