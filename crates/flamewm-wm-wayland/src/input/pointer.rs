//! Pointer input: motion, hit routing, focus-follows-mouse, and axis scrolling.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use super::*;
use smithay::input::pointer::{CursorIcon, CursorImageStatus, PointerHandle, RelativeMotionEvent};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_pointer::WlPointer;
use smithay::utils::Serial;
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};

use crate::cursor_warp::{local_inside, warp_accepted};

/// Sub-step fraction carried per axis (`[horizontal, vertical]`) from one wheel report to the next.
/// Each report still goes out as its own frame, as `KWin` forwards it (`PointerInputRedirection::
/// processAxis`); only the fraction outlives the frame that produced it.
#[derive(Default)]
struct StepResidual {
    /// Source the carried fractions came from. A report from another source starts from zero.
    source: Option<AxisSource>,
    /// Part of a step not yet emitted, per axis, `[horizontal, vertical]`.
    fraction: [f64; 2],
}

/// A finger or continuous scroll ends with a zero amount on the axis it leaves. The protocol
/// requires an explicit `axis_stop` for those sources; without it clients never see the end of
/// the gesture and keep their smooth or kinetic scroll open.
fn scroll_ends(source: AxisSource, amount: Option<f64>) -> bool {
    matches!(source, AxisSource::Finger | AxisSource::Continuous) && amount == Some(0.0)
}

/// Continuous `wl_pointer.axis` value for one axis. Backends that report a wheel step only as
/// v120 (the winit path: `amount` is `None`) would otherwise send `axis_discrete` alone, and a
/// client that reads `axis` never scrolls. A v120 step maps to 15 px, the convention sway and niri
/// use for wheel mice. Backends that give a pixel amount keep it unchanged.
fn continuous_axis_value(amount: Option<f64>, v120_steps: Option<f64>) -> Option<f64> {
    match (amount, v120_steps) {
        (Some(amount), _) => Some(amount),
        (None, Some(steps)) => Some(steps / 120.0 * 15.0),
        (None, None) => None,
    }
}

#[cfg(test)]
mod continuous_axis_tests {
    use super::continuous_axis_value;

    #[test]
    fn pixel_amount_is_kept_over_v120() {
        assert_eq!(continuous_axis_value(Some(7.5), Some(120.0)), Some(7.5));
        assert_eq!(continuous_axis_value(Some(-3.0), None), Some(-3.0));
    }

    #[test]
    fn wheel_step_without_amount_becomes_fifteen_px_per_notch() {
        assert_eq!(continuous_axis_value(None, Some(120.0)), Some(15.0));
        assert_eq!(continuous_axis_value(None, Some(-240.0)), Some(-30.0));
    }

    #[test]
    fn no_amount_and_no_steps_is_no_axis_value() {
        assert_eq!(continuous_axis_value(None, None), None);
    }
}

impl StepResidual {
    /// Scales one discrete wheel amount and returns the whole steps it yields now. The fraction
    /// stays per axis, so a step scaled below one still arrives once enough reports add up.
    fn scaled_steps(&mut self, axis: usize, steps: f64, scale: f64) -> i32 {
        let total = self.fraction[axis] + steps * scale;
        let whole = total.trunc();
        self.fraction[axis] = total - whole;
        whole as i32
    }

    /// Keys the carried fractions to `source`. A wheel's leftover fraction must not turn into part of
    /// a touchpad's scroll, or the reverse, so a change of source drops them.
    fn for_source(&mut self, source: AxisSource) {
        if self.source != Some(source) {
            self.source = Some(source);
            self.fraction = [0.0; 2];
        }
    }
}

/// One wheel or touchpad report as its own frame, scaled by `pointerScrollSpeed` (`scale`). `amounts`
/// and `steps_v120` are indexed `[horizontal, vertical]`; each is `None` when the report lacks it.
/// Nothing is merged across reports, so every notch reaches the client with its own value.
fn wheel_axis_frame(
    time: u32,
    source: AxisSource,
    amounts: [Option<f64>; 2],
    steps_v120: [Option<f64>; 2],
    scale: f64,
    residual: &mut StepResidual,
) -> AxisFrame {
    residual.for_source(source);
    let mut frame = AxisFrame::new(time).source(source);
    for (index, axis) in [Axis::Horizontal, Axis::Vertical].into_iter().enumerate() {
        let amount = amounts[index];
        let steps = steps_v120[index];
        // A winit line step has no pixel amount: `continuous_axis_value` supplies one so
        // clients that read `axis` scroll too.
        if let Some(value) = continuous_axis_value(amount, steps) {
            frame = frame.value(axis, value * scale);
        }
        if scroll_ends(source, amount) {
            frame = frame.stop(axis);
        }
        if let Some(steps) = steps {
            // Accumulated, not rounded per event: `round` zeroed every sub-step scroll.
            frame = frame.v120(axis, residual.scaled_steps(index, steps, scale));
        }
    }
    frame
}

thread_local! {
    /// Focus origin smithay was last handed with a motion. A motion whose origin moved is never
    /// skipped as redundant: the client's local coordinates changed even when the point did not.
    static DELIVERED_ORIGIN: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    /// Buttons the client holds, mirroring smithay's pressed list (`PointerHandle::button` pushes a
    /// forwarded press and removes a forwarded release). Smithay exposes it only inside a grab, so
    /// the implicit grab reads this mirror instead.
    static PRESSED_BUTTONS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// The newest press forwarded to a client, with the surface it focused. An xdg move/resize
    /// request may cite only this serial: without it a client could start an interactive grab with
    /// no live button press behind it.
    static LAST_PRESS: RefCell<Option<PressGrant>> = const { RefCell::new(None) };
    static STEP_RESIDUAL: RefCell<StepResidual> = RefCell::new(StepResidual::default());
    /// libinput microsecond time of the newest relative report. The batch keeps only the millisecond
    /// age, so the exact `utime` for `zwp_relative_pointer_v1` is read here when the batch is sent.
    static RELATIVE_UTIME_USEC: Cell<u64> = const { Cell::new(0) };
    /// A relative batch was sent without its frame, so the absolute motion of the same libinput report
    /// closes it. Set by `flush_relative_motion_joining_frame`; cleared by the frame that closes it.
    static RELATIVE_FRAME_OPEN: Cell<bool> = const { Cell::new(false) };
    /// Surfaces that were handed a pointer constraint and may still hold one. Smithay reports
    /// creation (`new_constraint`) but never destruction, so an entry can outlive its constraint;
    /// `prune_constraint_surfaces` drops those on each focus change. Empty means no surface holds a
    /// constraint, and the motion path then skips every constraint lookup.
    static CONSTRAINT_SURFACES: RefCell<Vec<WlSurface>> = const { RefCell::new(Vec::new()) };
}

/// True when some surface may still hold a pointer constraint. `false` is exact: every constraint
/// creation was recorded by `note_pointer_constraint`, and pruning only drops surfaces without one.
fn constraints_possible() -> bool {
    CONSTRAINT_SURFACES.with(|surfaces| !surfaces.borrow().is_empty())
}

/// True while a pointer press that was handed to a client is still held. A client-driven move or
/// resize is only honoured then: with no button down, nothing would end the grab but a later
/// unrelated release, and the window would follow the cursor until then.
pub(crate) fn client_button_held() -> bool {
    PRESSED_BUTTONS.with(|held| !held.borrow().is_empty())
}

/// The press a client-initiated move or resize may cite: the serial handed to the surface, and the
/// surface itself so a request from another window is refused.
pub(crate) struct PressGrant {
    pub serial: Serial,
    pub surface: WlSurface,
}

/// Remembers the serial and focus surface of a press that was just forwarded to a client. Called
/// exactly where the press reaches the client, so the grant can never name a press it did not see.
pub(crate) fn note_forwarded_press(serial: Serial, surface: &WlSurface) {
    LAST_PRESS.with(|grant| {
        *grant.borrow_mut() = Some(PressGrant {
            serial,
            surface: surface.clone(),
        });
    });
}

/// The serial and focus surface of the newest forwarded press, if one is recorded. The caller
/// decides whether that surface belongs to its toplevel; this only reports what was recorded.
pub(crate) fn last_press() -> Option<(Serial, WlSurface)> {
    LAST_PRESS.with(|grant| {
        grant
            .borrow()
            .as_ref()
            .map(|grant| (grant.serial, grant.surface.clone()))
    })
}

/// Drops the grant once no forwarded button remains down: a released press must never authorize a
/// later move or resize.
fn clear_press_grant_if_idle() {
    let idle = PRESSED_BUTTONS.with(|held| held.borrow().is_empty());
    if idle {
        LAST_PRESS.with(|grant| *grant.borrow_mut() = None);
    }
}

/// Forgets a held press whose focus surface is gone: its release will never reach the client, so the
/// mirror and the grant must not outlive it.
fn forget_held_press() {
    PRESSED_BUTTONS.with(|held| held.borrow_mut().clear());
    LAST_PRESS.with(|grant| *grant.borrow_mut() = None);
}

/// Whether a client-initiated move or resize may start. `press` carries the newest forwarded press
/// serial and whether that press focused this toplevel's surface tree; `held` says a forwarded
/// button is still down. All gates are explicit so the rule is testable without a seat or surface.
pub(crate) fn client_grab_allowed(
    request: Serial,
    press: Option<(Serial, bool)>,
    held: bool,
    session_locked: bool,
    window_allows: bool,
) -> bool {
    !session_locked
        && window_allows
        && held
        && press.is_some_and(|(serial, same_tree)| same_tree && serial == request)
}

/// Keeps only the entries `holds` still confirms. Pure so the retention rule is testable without a
/// Wayland fixture; the caller supplies the live constraint lookup.
pub(super) fn prune_constraint_surfaces<T>(items: &mut Vec<T>, mut holds: impl FnMut(&T) -> bool) {
    items.retain(|item| holds(item));
}

/// Remembers a surface that just created a pointer constraint, so the motion path knows to look.
fn record_constraint_surface(surface: &WlSurface) {
    CONSTRAINT_SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        // A destroyed surface can no longer hold a constraint; dropping it here bounds the list
        // when a client cycles surfaces without any focus change to trigger the prune.
        surfaces.retain(Resource::is_alive);
        if !surfaces.contains(surface) {
            surfaces.push(surface.clone());
        }
    });
}

/// The cursor position hint a compositor release keeps queued. Only a lock that survives the release
/// keeps its hint, for the client's own destroy to apply later; a lock the release destroyed (oneshot)
/// takes its hint with it, so focus loss never warps. Pure so the rule is testable without a fixture.
pub(super) fn hint_kept_after_release<H>(hint: Option<H>, lock_survives: bool) -> Option<H> {
    hint.filter(|_| lock_survives)
}

/// Client-requested warps must not reposition the pointer during a compositor grab.
fn pointer_warp_blocked(grab_active: bool, constrained: bool, session_locked: bool) -> bool {
    grab_active || constrained || session_locked
}

/// A released client's position hint must never move the pointer during a compositor grab.
fn lock_hint_may_settle(grab_active: bool, clamp_enabled: bool) -> bool {
    !grab_active && clamp_enabled
}

/// Drops recorded surfaces whose constraint is gone (destroyed clients), keeping the gate tight.
fn prune_constraints(pointer: &PointerHandle<State>) {
    CONSTRAINT_SURFACES.with(|surfaces| {
        prune_constraint_surfaces(&mut *surfaces.borrow_mut(), |surface| {
            with_pointer_constraint(surface, pointer, |constraint| constraint.is_some())
        });
    });
}

thread_local! {
    /// Bumped by every capture-owner transition (keyboard focus moved). Anything stamped with an older
    /// value belongs to the previous owner and is stale.
    static CAPTURE_OWNER_GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// The current capture-owner generation. Read by deferred work that must drop stale owners.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn capture_owner_generation() -> u64 {
    CAPTURE_OWNER_GENERATION.with(Cell::get)
}

/// Starts a new owner generation and returns it. Wrapping keeps it total; equality is all that matters.
fn bump_capture_owner_generation() -> u64 {
    CAPTURE_OWNER_GENERATION.with(|cell| {
        let next = next_generation(cell.get());
        cell.set(next);
        next
    })
}

/// The generation after `current`. Pure so the wrap rule is testable.
pub(crate) const fn next_generation(current: u64) -> u64 {
    current.wrapping_add(1)
}

/// True when work stamped with `stamp` was queued under an owner that has since changed.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const fn generation_is_stale(stamp: u64, current: u64) -> bool {
    stamp != current
}

/// Relative motion goes to the pointer focus only when that focus is not a managed window that lost
/// keyboard ownership. Unmanaged or layer surfaces are never focus-gated, so they keep their feed.
pub(crate) const fn relative_focus_allowed(managed: bool, keyboard_owner: bool) -> bool {
    !managed || keyboard_owner
}

/// A relative batch is delivered only to a live surface that still holds relative motion.
pub(crate) const fn relative_deliverable_for(
    alive: bool,
    managed: bool,
    keyboard_owner: bool,
) -> bool {
    alive && relative_focus_allowed(managed, keyboard_owner)
}

/// A queued lock position hint survives an owner change only while its surface still holds the keyboard.
pub(crate) fn hint_owner_current<T: PartialEq>(hint_owner: &T, keyboard: Option<&T>) -> bool {
    keyboard == Some(hint_owner)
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
    /// The point smithay is given for `focus`, produced by the same [`client_mapping`] that
    /// hit-tested it. `None` means the output point is already the client point (no stretch).
    pub(super) client_point: Option<Point<f64, Logical>>,
}

/// The one output-to-client mapping for a managed window. It yields the focus origin smithay
/// receives and the client-space point it is given, so hit testing and motion dispatch cannot
/// disagree about where a stretched client is. `origin` is the window rect's top-left, `offset`
/// the surface's position inside that window's tree (zero for the root), and `stretch` the per-axis
/// scale from `fullscreen_stretch::stretch`. Both values are in smithay's global space: smithay
/// sends the client `point - origin`.
#[must_use]
pub(super) fn client_mapping(
    origin: (f64, f64),
    offset: (f64, f64),
    location: (f64, f64),
    stretch: Option<(f64, f64)>,
) -> ((f64, f64), (f64, f64)) {
    let focus = (origin.0 + offset.0, origin.1 + offset.1);
    let client = match stretch {
        Some(scale) => crate::fullscreen_stretch::to_client_space(location, origin, scale),
        None => location,
    };
    (focus, client)
}

/// Whether a motion would repeat exactly what smithay already holds: same surface, same client
/// point and same focus origin. Only then may dispatch skip the event.
#[must_use]
pub(super) const fn redundant_motion(
    same_surface: bool,
    same_location: bool,
    same_origin: bool,
) -> bool {
    same_surface && same_location && same_origin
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

impl MotionConstraint {
    /// Whether this constraint is a pointer lock, which freezes the cursor. A confine only bounds it.
    pub(crate) fn is_locked(self) -> bool {
        matches!(self, Self::Locked)
    }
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
    let geometry = entry.placed_geometry();
    let origin = geometry.loc.to_f64();
    let inside = location.x >= origin.x
        && location.y >= origin.y
        && location.x < origin.x + f64::from(geometry.size.w)
        && location.y < origin.y + f64::from(geometry.size.h);
    if !inside {
        return None;
    }
    let surface = entry.surface.wl_surface()?;
    // Inverse of the render stretch: a placed, stretched client is hit-tested in its own coordinates
    // (same mapping as `State::pointer_client_location` for managed windows).
    let location = match entry.placed_stretch() {
        Some(stretch) => {
            let (x, y) = crate::fullscreen_stretch::to_client_space(
                (location.x, location.y),
                (origin.x, origin.y),
                stretch,
            );
            Point::from((x, y))
        }
        None => location,
    };
    tree_focus_at(&surface, location, origin)
}

/// Whether the pointer has moved far enough from a grab's press point to detach a fullscreen window.
/// Uses the same threshold as a plain move activation.
pub(super) fn grab_detach_due(pointer: (f64, f64), location: (f64, f64)) -> bool {
    let (dx, dy) = grab_delta(pointer, location);
    move_activated(dx, dy)
}

/// `(origin, stretch, extent)` of a managed window's client surface, see
/// [`State::window_surface_frame`].
type SurfaceFrame = ((f64, f64), Option<(f64, f64)>, (f64, f64));

impl State {
    /// Start a compositor-owned move or resize. A focused client may still own a pointer
    /// constraint even if its keyboard focus did not change. Release it before the next
    /// device report, while leaving persistent constraints available after the grab.
    pub(crate) fn begin_pointer_grab(&mut self, grab: Grab) {
        self.flush_relative_motion();
        let client_owned = grab.client_owned();
        self.grab = Some(grab);
        if client_owned {
            // Protocol (KWin, Mutter, anvil MoveSurfaceGrab): a client-driven move or resize takes the
            // pointer away from the client. It gets a leave now, and no motion or release until the
            // grab ends; `deliver_pointer_focus` keeps focus empty while the grab is held.
            self.update_pointer_focus(self.pointer, None, monotonic_msec());
        }
        self.release_unwanted_pointer_constraint();
        // A client may destroy its now-inactive persistent lock during the grab. Its
        // previous hint must not warp the compositor's pointer when that happens.
        self.lock_hint = None;
        self.refresh_capture();
        self.refresh_cursor_status();
    }

    /// A Super grab of a fullscreen window detaches it (`Model::detach_fullscreen_borderless`) only
    /// once the pointer passes the drag threshold, then rebases the grab on the detached rect: the
    /// start rect, restore, anchors and resize edge are recomputed from it. Returns the grab to run
    /// for this motion or release, or `None` while the window is still fullscreen and below the
    /// threshold, when nothing may move. A grab on any other window is returned unchanged.
    pub(super) fn settle_fullscreen_grab(
        &mut self,
        grab: Grab,
        location: Point<f64, Logical>,
    ) -> Option<Grab> {
        let (id, pointer, titlebar, client_owned) = match grab {
            Grab::Move {
                id,
                pointer,
                titlebar,
                client_owned,
                ..
            } => (id, pointer, titlebar, client_owned),
            Grab::Resize {
                id,
                pointer,
                client_owned,
                ..
            } => (id, pointer, false, client_owned),
        };
        if self
            .model
            .get(id)
            .is_none_or(|window| window.mode != Mode::Fullscreen)
        {
            return Some(grab);
        }
        if !grab_detach_due(pointer, (location.x, location.y)) {
            return None;
        }
        let anchor = (pointer.0.round() as i32, pointer.1.round() as i32);
        if !self.model.detach_fullscreen_borderless(id, anchor) {
            return None;
        }
        self.apply_geometry(id);
        self.refresh_window_outputs();
        self.request_paint();
        let managed = self.model.get(id)?;
        let rebased = match grab {
            Grab::Move { .. } => Grab::move_window(id, pointer, managed, titlebar, client_owned),
            Grab::Resize { .. } => Grab::Resize {
                id,
                pointer,
                start: managed.rect,
                edge: ResizeEdge::quadrant(managed.rect, pointer.0, pointer.1),
                client_owned,
            },
        };
        self.grab = Some(rebased);
        Some(rebased)
    }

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
            .map(|managed| Grab::move_window(id, (x, y), managed, true, false))
        else {
            return false;
        };
        self.set_focus(Some(id));
        self.begin_pointer_grab(grab);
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
            // Scripted and XWayland motion carries only the millisecond time; libinput reports use the batch path.
            self.send_relative_motion(surface, delta, delta, u64::from(time) * 1000, true);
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
        self.hot_corner_sample();
        // A window held at an outer edge may cross to the neighbouring desktop. The arrival point
        // replaces the sampled one, so this motion does not move the window twice.
        let location = self.desktop_edge_sample().unwrap_or(location);
        // Set when a live resize grab changed the rect, the one grab outcome that still needs the
        // generic scene repaint below; a move grab requests its own paint only when something moved.
        let mut resize_scene = false;
        // Set when a grab branch already asked for the scene paint, so the common tail below does
        // not ask again: a second request repeats the resize-pacing computation for nothing.
        let mut painted = false;
        // Set when a move grab moved a cursor-slice ring without changing the scene: the common tail
        // then repaints the cursor alone (paced), never a full scene rebuild.
        let mut ring_paint = false;
        // A fullscreen window grabbed by Super is detached here, on the first motion past the drag
        // threshold. Until then the grab is pending (`None`) and moves nothing.
        let grab = match self.grab {
            Some(grab) => self.settle_fullscreen_grab(grab, location),
            None => None,
        };
        if let Some(grab) = grab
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
                    if activated && let Some(live) = self.grab.as_mut() {
                        let first = matches!(
                            *live,
                            Grab::Move {
                                activated: false,
                                ..
                            }
                        );
                        live.mark_activated();
                        if first {
                            self.refresh_cursor_status();
                        }
                    }
                    // A client-side window draws its own bar: no band in its drag geometry. One
                    // lookup also keeps the pre-move rect for the live-rect guard below; each
                    // `get` walks the managed stack.
                    let (titlebars, previous_rect) = self.model.get(id).map_or_else(
                        || (self.model.titlebars(), None),
                        |window| (window.band_drawn(), Some(window.rect)),
                    );
                    let floating = clamp_move_candidate(
                        move_candidate_framed(
                            start, start_mode, restore, pointer, location, anchor_num, anchor_den,
                            anchor_y, activated, titlebars,
                        ),
                        self.move_bounds(),
                        titlebars,
                    );
                    let floating_frame = frame_for_client(floating, titlebars);
                    // `snapPreviewEnabled` off hides the zone ring only; release still snaps. The
                    // zone is the only consumer of the target here, so the output, work-area and
                    // threshold lookups are skipped while the ring is off.
                    let zone = if self.snap_preview_enabled {
                        let (target, work) = snap_target_and_work(self, location, activated);
                        (target != SnapTarget::None).then(|| {
                            // The declared minimum is read only for a real zone: most motions have none.
                            let client_min = self.client_size_limits(id).0;
                            self.model
                                .snap_client_geometry(id, target, work, client_min)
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
                    let ring_changed = match feedback.ring {
                        Some(ring) => self.snap_preview.show(ring),
                        None => self.snap_preview.hide(),
                    };
                    if needs_scene_rebuild(self.snap_preview.fast(), ring_changed, rect_changed) {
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
                    ..
                } => {
                    let (dx, dy) = grab_delta(pointer, (location.x, location.y));
                    let rect = self.limit_resize(id, edge, start, edge.resized(start, dx, dy));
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
            None => self
                .held_target(location)
                .unwrap_or_else(|| resolved.unwrap_or_else(|| self.pointer_target(location))),
        };
        let decor_cursor = match target.managed_hit {
            Some(Hit::Resize(id)) => self.model.get(id).and_then(|window| {
                resize_cursor(resize_edge_at(
                    window.frame(),
                    window.rect,
                    self.model.grips_for_rect(window.rect),
                    location.x,
                    location.y,
                ))
            }),
            Some(Hit::Titlebar(_) | Hit::Button(_, _)) => Some(CursorIcon::Default),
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
        self.update_pointer_target(location, target, time);
        managed_hit
    }

    /// Synchronize Smithay's pointer focus before routing any pointer event. Calling motion while
    /// an implicit grab is active preserves that grab's delivery target, while stationary presses
    /// and axes still observe the current scene stack.
    /// Focus sync from a bare `(surface, origin)` pair, for callers that did not keep the
    /// [`PointerTarget`]. It maps the point again through [`client_space_location`]; prefer
    /// [`update_pointer_target`], which reuses the mapping the hit test already made.
    pub(super) fn update_pointer_focus(
        &mut self,
        location: Point<f64, Logical>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        time: u32,
    ) {
        let client = self.client_space_location(focus.as_ref(), location);
        self.deliver_pointer_focus(location, focus, Some(client), time);
    }

    /// Focus sync from a resolved target. Its `client_point` is the point the hit test used, so
    /// hit testing and dispatch share one transform.
    pub(super) fn update_pointer_target(
        &mut self,
        location: Point<f64, Logical>,
        target: PointerTarget,
        time: u32,
    ) {
        self.deliver_pointer_focus(location, target.focus, target.client_point, time);
    }

    /// Re-resolves which surface is under the cursor and delivers focus there, without sending a
    /// relative delta (unlike `on_motion`), for callers whose pointer did not move.
    pub(crate) fn resolve_pointer_hover(&mut self) {
        let location = self.pointer;
        let target = self.target_for(location);
        self.pointer_hit = target.managed_hit;
        self.update_pointer_target(location, target, 0);
    }

    /// Re-resolves pointer focus under a stationary cursor after a map, unmap, move or relayout,
    /// since only motion reaches `update_pointer_focus` otherwise. Gated by `refocus_due`, so an
    /// idle frame pays one tuple compare. Returns true when the hover target changed and the caller
    /// owes a scene paint.
    pub(crate) fn refocus_under_cursor(&mut self) -> bool {
        // A captured-cursor owner that changed inside smithay's pointer dispatch re-syncs here,
        // outside it (see `capture_resync_pending`).
        let resynced = self.drain_capture_resync();
        // smithay has no destroy callback for a pointer lock, so an unlock with no following motion is
        // seen only by polling. Settling here (every paint and loop turn) applies a queued hint at the
        // first turn after the unlock; it reports a paint only when it actually moved the cursor.
        let before_hint = self.pointer;
        self.settle_lock_hint();
        let hint_moved = self.pointer != before_hint;
        let resynced = resynced || hint_moved;
        let key = (self.model.revision(), self.focus_revision.surfaces);
        // The idle path stops at the compare: the gate inputs below are only read after a change.
        if self.focus_revision.resolved == key || !refocus_enabled() {
            return resynced;
        }
        // A constraint already blocks, so the capture refresh (a full recompute that writes the cache)
        // is read only when nothing constrained the pointer. Under a lock this key stays unequal for
        // the whole lock (a blocked refocus never records it), so the refresh used to repeat every paint.
        let constrained = self.motion_constraint().is_some();
        let blocked = refocus_blocked(
            self.grab.is_some(),
            constrained,
            !constrained && self.refresh_capture().is_some(),
            self.session_locked,
            self.seat.get_pointer().is_some(),
        );
        if !refocus_due(self.focus_revision.resolved, key, blocked) {
            return resynced;
        }
        self.focus_revision.resolved = key;
        let location = self.pointer;
        let before = self.pointer_hit;
        let target = self.target_for(location);
        self.pointer_hit = target.managed_hit;
        let managed_hit = target.managed_hit;
        self.update_pointer_target(location, target, monotonic_msec());
        resynced || motion_needs_scene(before, managed_hit)
    }

    /// Syncs constraints, then delivers the motion. `client` is the client-space point for `focus`
    /// (`None`: the output point is the client point). Constraint syncs never move the cursor, so the
    /// point delivered here is the point the cursor is at.
    fn deliver_pointer_focus(
        &mut self,
        location: Point<f64, Logical>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        client: Option<Point<f64, Logical>>,
        time: u32,
    ) {
        // Relative motion collected before a focus or constraint change reaches the surface it was
        // collected for, before that surface's leave/enter. Non-libinput callers (warp, hover refocus,
        // keyboard-driven capture) reach here without the `handle_input` flush, so flush here too.
        self.flush_relative_motion();
        // An X file drag over a native window becomes a compositor drag, which follows the surface
        // really under the pointer rather than the one the button was pressed on.
        let mut focus = focus;
        let mut client = client;
        let held = self.xdnd.is_some() && PRESSED_BUTTONS.with(|held| !held.borrow().is_empty());
        // A press on the X desktop may become an icon drag, which needs the native hover too.
        let from_desktop = held
            && self
                .seat
                .get_pointer()
                .and_then(|pointer| pointer.current_focus())
                .is_some_and(|origin| {
                    self.unmanaged
                        .iter()
                        .any(|u| u.below && u.surface.wl_surface().as_ref() == Some(&origin))
                });
        if from_desktop
            || self
                .xdnd
                .as_ref()
                .is_some_and(super::super::xdnd_bridge::XdndBridge::active)
        {
            let hover = self.pointer_target(location);
            let surface = hover.focus.as_ref().map(|(surface, _)| surface);
            if self.xdnd_motion(held, surface, location, time) {
                focus = hover.focus;
                client = hover.client_point;
            }
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let previous = pointer.current_focus();
        // A client-driven move or resize owns the pointer: no surface gets focus until it ends.
        let focus = if self
            .grab
            .is_some_and(super::super::state::Grab::client_owned)
        {
            None
        } else {
            focus
        };
        let client_location = client.unwrap_or(location);
        let same_surface = previous.as_ref() == focus.as_ref().map(|(surface, _)| surface);
        if !same_surface && crate::input_trace::enabled() {
            crate::input_trace::focus_change(previous.as_ref(), focus.as_ref().map(|(s, _)| s));
        }
        // The focus origin is part of what smithay holds: a window that moved under a stationary
        // pointer keeps the same client point but has new local coordinates, so it must be sent.
        let origin = focus.as_ref().map(|(_, origin)| (origin.x, origin.y));
        let origin_moved = DELIVERED_ORIGIN.with(|last| last.replace(origin)) != origin;
        // Constraint sync reads only the surfaces it is given, never the pointer's current focus,
        // so it runs before motion takes ownership of `focus`.
        self.sync_pointer_constraints(&pointer, previous, focus.as_ref(), client_location);
        if !same_surface && super::capture::clamp_enabled() {
            // Protocol: a client sets its cursor in response to enter. A new pointer surface therefore starts
            // with the default image, and a hidden image from the previous surface must not carry over.
            self.client_cursor_status = CursorImageStatus::default_named();
            self.sync_hidden_cursor_owner(focus.as_ref().map(|(surface, _)| surface));
            self.refresh_cursor_status();
        }
        // The same surface at the same client point with the same origin is what the pointer
        // already delivered: a repeated axis or clamped motion would only resend an empty frame.
        let same_location = pointer.current_location() == client_location;
        if redundant_motion(same_surface, same_location, !origin_moved) {
            return;
        }
        // `Xwayland` posts a position that comes with relative counts on its relative-pointer device, and
        // one without them on a second device, while wheel steps always use the first. Chromium drops the
        // step that follows a device switch, so every position carries counts: the batch already in this
        // frame, or a zero one.
        let joined = RELATIVE_FRAME_OPEN.with(|open| open.replace(false)) && same_surface;
        let partner = if joined { None } else { focus.clone() };
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location: client_location,
                serial: next_serial(),
                time,
            },
        );
        if partner.is_some() {
            let still = RelativeMotionEvent {
                delta: Point::default(),
                delta_unaccel: Point::default(),
                utime: u64::from(time) * 1000,
            };
            pointer.relative_motion(self, partner, &still);
        }
        pointer.frame(self);
    }

    /// Fallback client point for a bare focus pair, used only by [`update_pointer_focus`]. It goes
    /// through the same [`client_mapping`] as the hit test. A subsurface focus is not a window
    /// root, so it maps unstretched here; the target path never takes this route.
    fn client_space_location(
        &self,
        focus: Option<&(WlSurface, Point<f64, Logical>)>,
        location: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let Some((surface, _)) = focus else {
            return location;
        };
        let Some(id) = self.window_for_surface_cached(surface) else {
            return location;
        };
        let Some(origin) = self.client_origin(id) else {
            return location;
        };
        let (_, client) = client_mapping(
            origin,
            (0.0, 0.0),
            (location.x, location.y),
            self.window_placement(id).map(|p| p.stretch()),
        );
        Point::from(client)
    }

    /// The surface-to-output frame of managed window `id`: `(origin, stretch, extent)`, where `origin`
    /// is where client (0,0) lands, `stretch` the scale (`None` for 1:1) and `extent` the client area
    /// in client units. Taken from the canonical placement that pointer focus uses (`client_origin`,
    /// `on_client_area`), so warps and lock hints cannot disagree with hit testing. A fitted, centred
    /// or letterboxed client has its origin offset from the window rect; that offset is the point.
    pub(crate) fn window_surface_frame(&self, id: WindowId) -> Option<SurfaceFrame> {
        let rect = self.model.get(id)?.rect;
        Some(match self.window_placement(id) {
            Some(placement) => {
                let stretch = placement.stretch();
                let origin = placement.origin();
                let extent = placement.bounds().map_or(
                    (f64::from(rect.w) / stretch.0, f64::from(rect.h) / stretch.1),
                    |bounds| (bounds.w, bounds.h),
                );
                ((origin.x, origin.y), Some(stretch), extent)
            }
            None => (
                {
                    let (gx, gy) = self
                        .window_wl_surface(id)
                        .map_or((0, 0), |s| crate::handlers::xdg_window_geometry_offset(&s));
                    (f64::from(rect.x - gx), f64::from(rect.y - gy))
                },
                None,
                (f64::from(rect.w), f64::from(rect.h)),
            ),
        })
    }

    /// Called by the `PointerConstraintsHandler::new_constraint` hook for every constraint a client
    /// creates, focused or not: a constraint on an unfocused surface must still be found later.
    pub(crate) fn note_pointer_constraint(&mut self, surface: &WlSurface) {
        record_constraint_surface(surface);
    }

    /// The constraint in force for this motion event, read once from the focused surface's data.
    pub(crate) fn motion_constraint(&self) -> Option<(WlSurface, MotionConstraint)> {
        // No surface ever created a constraint (or all were pruned): nothing can be in force.
        if !constraints_possible() {
            return None;
        }
        let pointer = self.seat.get_pointer()?;
        let surface = pointer.current_focus()?;
        let motion = with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint.filter(|constraint| constraint.is_active())?;
            Some(match *constraint {
                PointerConstraint::Locked(_) => MotionConstraint::Locked,
                PointerConstraint::Confined(_) => MotionConstraint::Confined,
            })
        })?;
        // A managed window's lock or confine counts only while that window holds keyboard focus.
        // Alt+Tab hands the keyboard to the switcher; the game keeps pointer focus until the next
        // motion releases the constraint, and relative motion must not reach it meanwhile.
        if !self.constraint_focus_allowed(&surface) {
            return None;
        }
        Some((surface, motion))
    }

    /// The surface holding an active pointer lock, if any. While it holds, pointer focus stays on it
    /// and is not re-hit-tested: the cursor position is not the game's position and must not decide focus.
    pub(super) fn locked_focus(&self) -> Option<WlSurface> {
        self.motion_constraint()
            .and_then(|(surface, motion)| (motion == MotionConstraint::Locked).then_some(surface))
    }

    /// One libinput report, delivered at device rate. The report joins the relative batch and is not
    /// sent here: `flush_relative_motion` sends the batch once per frame, before the paint and before
    /// any non-motion input. A locked report also advances the raw position without clamping to the
    /// output, so a game sees every count when the batch is flushed. Returns whether a pointer lock
    /// holds at this report, from the same constraint read that gates the locked raw step.
    pub(crate) fn on_device_report(
        &mut self,
        delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        time_usec: u64,
    ) -> bool {
        let time = device_msec(time_usec);
        // Shake-to-locate reads the unaccelerated horizontal delta, as the X11 raw feed does.
        self.shake_motion(unaccel.x.round() as i32, time);
        // A hidden cursor image that arrived since the last turn owns the capture before this report
        // is judged: sync it now, so the batch below is not sent under the previous owner's rules.
        if self.drain_capture_resync() {
            self.request_cursor_paint();
        }
        // One constraint read serves both the locked raw step and the batch target: nothing between
        // the two changes the constraint, and this runs once per libinput report (device rate).
        let constrained = self.motion_constraint();
        let locked = matches!(constrained, Some((_, MotionConstraint::Locked)));
        if locked {
            self.raw_pointer = locked_raw_step(self.raw_pointer, delta);
        }
        // The batch is for the surface that holds motion now. A report for another surface, or one
        // that has waited past the age bound, sends the batch it joins first (order and recipient).
        // The flush reads the usec time of the batch it sends, so it runs before this report's is set.
        let target = self.relative_target_for(constrained);
        if self.relative_motion.must_send_before(target.as_ref(), time) {
            self.flush_relative_motion();
        }
        RELATIVE_UTIME_USEC.with(|cell| cell.set(time_usec));
        let starts_batch = !self.relative_motion.is_pending();
        self.relative_motion
            .push((delta.x, delta.y), (unaccel.x, unaccel.y), time, target);
        if starts_batch {
            self.arm_relative_timer();
        }
        locked
    }

    /// Whether this report would send the pending relative batch before joining it (age bound or new
    /// surface). The caller then flushes the whole motion batch first: a relative-only frame followed by
    /// an absolute-only one makes `Xwayland` switch pointer devices, and clients drop a scroll step.
    pub(crate) fn relative_batch_due(&mut self, time_usec: u64) -> bool {
        if !self.relative_motion.is_pending() {
            return false;
        }
        let constrained = self.motion_constraint();
        let target = self.relative_target_for(constrained);
        self.relative_motion
            .must_send_before(target.as_ref(), device_msec(time_usec))
    }

    /// Arms the age bound for the batch that a report just started. Under a pointer lock the timer
    /// flushes the batch after `RELATIVE_MAX_AGE_MS` of loop time whether or not a paint or another
    /// report follows, so raw delta delivery never waits for the render loop. It requests no paint.
    /// A batch that flushes early is not cancelled: its timer fires later as a no-op, because the flush
    /// advanced the generation. Removing the source at each flush raced its wake-up in the same loop turn
    /// (calloop "non-existent source").
    fn arm_relative_timer(&mut self) {
        let generation = self.relative_motion.generation();
        let timer = Timer::from_duration(Duration::from_millis(u64::from(
            crate::state::RELATIVE_MAX_AGE_MS,
        )));
        let inserted = self
            .loop_handle
            .insert_source(timer, move |_, (), state: &mut State| {
                // A batch taken since this timer was armed is a different batch; it must not be flushed early.
                // Only a locked pointer is flushed here. An unlocked one also has absolute motion
                // pending, and both must share one frame (`flush_relative_motion_joining_frame`):
                // sent alone, the relative frame makes `Xwayland` switch devices and apps drop wheel
                // steps while the pointer moves.
                if state.relative_motion.generation() == generation
                    && state.relative_motion.is_pending()
                    && matches!(
                        state.motion_constraint(),
                        Some((_, MotionConstraint::Locked))
                    )
                {
                    state.flush_relative_motion();
                }
                TimeoutAction::Drop
            });
        if let Err(error) = inserted {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: relative motion age timer failed: {error}"
            );
        }
    }

    /// The surface relative motion goes to: the constraint's surface, else the pointer focus. It is
    /// independent of lock and confine (`zwp_relative_pointer_v1` ignores them).
    /// The constraint is read by the caller, so one report reads it once.
    fn relative_target_for(
        &self,
        constrained: Option<(WlSurface, MotionConstraint)>,
    ) -> Option<WlSurface> {
        constrained.map(|(surface, _)| surface).or_else(|| {
            let surface = self.seat.get_pointer()?.current_focus()?;
            // A managed window that lost keyboard ownership (Alt+Tab to Desktop) gets no deltas
            // while the pointer focus still lags behind; the focus transition re-syncs it.
            self.relative_deliverable(&surface).then_some(surface)
        })
    }

    /// Whether `surface` may receive the relative batch now. The same rule gates the report's target
    /// and the flush, so a batch whose owner lost relative motion in the meantime is dropped.
    fn relative_deliverable(&self, surface: &WlSurface) -> bool {
        // An unmanaged or layer surface is never focus-gated (`relative_focus_allowed`), so only its
        // liveness decides. Skipping the keyboard-ownership read saves its window scans per report.
        let window = self.window_for_surface_cached(surface);
        if window.is_none() {
            return surface.is_alive();
        }
        let keyboard_owner = self.constraint_focus_allowed_for(surface, window);
        relative_deliverable_for(surface.is_alive(), true, keyboard_owner)
    }

    /// Sends the pending relative batch as one `relative_motion` plus frame, to the surface it was
    /// collected for. A no-op when nothing is pending. A batch is dropped, not sent, only when its
    /// surface is gone. Focus was already gated when the batch was collected (`relative_target_for`), and
    /// the keyboard-focus handler flushes after focus moved, so a live owner still gets its last batch.
    pub(crate) fn flush_relative_motion(&mut self) {
        self.flush_relative_motion_with_frame(true);
    }

    /// Like `flush_relative_motion`, but leaves the frame open: the absolute motion of the same report
    /// follows in that frame. libinput delivers one report as relative and absolute motion together,
    /// and `KWin` sends both in one `wl_pointer.frame`. `Xwayland` routes a frame by whether it carries
    /// relative data, so a split frame makes it switch between its pointer and relative-pointer
    /// devices, and each switch is a `DeviceChanged` for the client. `close_open_relative_frame`
    /// emits the frame if no absolute motion follows.
    pub(crate) fn flush_relative_motion_joining_frame(&mut self) {
        self.flush_relative_motion_with_frame(false);
    }

    fn flush_relative_motion_with_frame(&mut self, frame: bool) {
        // `take` advances the batch generation, so this batch's age timer (if armed) fires as a no-op.
        let Some(((dx, dy), (ux, uy), _time_ms, target)) = self.relative_motion.take() else {
            return;
        };
        let utime = RELATIVE_UTIME_USEC.with(Cell::get);
        let deliver = target.filter(smithay::reexports::wayland_server::Resource::is_alive);
        if let Some(surface) = deliver {
            self.send_relative_motion(
                &surface,
                Point::from((dx, dy)),
                Point::from((ux, uy)),
                utime,
                frame,
            );
        }
    }

    /// Emits the frame that a `flush_relative_motion_joining_frame` left open, when no absolute motion
    /// closed it. A no-op when no relative batch is open.
    pub(crate) fn close_open_relative_frame(&mut self) {
        if !RELATIVE_FRAME_OPEN.with(|open| open.replace(false)) {
            return;
        }
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.frame(self);
        }
    }

    /// `wp_pointer_warp_v1`: moves the cursor to a surface-local point of a client surface. Honoured
    /// only for the pointer's focused surface, with the pointer's last enter serial, and only for a
    /// point inside the surface. No warp while a constraint or a session lock holds the cursor.
    pub(crate) fn warp_pointer_request(
        &mut self,
        surface: WlSurface,
        pointer: WlPointer,
        pos: Point<f64, Logical>,
        serial: Serial,
    ) {
        let Some(requested) = PointerHandle::<State>::from_resource(&pointer) else {
            return;
        };
        let Some(seat_pointer) = self.seat.get_pointer() else {
            return;
        };
        if requested != seat_pointer
            || pointer_warp_blocked(
                self.grab.is_some(),
                self.motion_constraint().is_some(),
                self.session_locked,
            )
        {
            return;
        }
        let Some(id) = self.window_for_surface(&surface) else {
            return;
        };
        let Some((origin, stretch, extent)) = self.window_surface_frame(id) else {
            return;
        };
        let focused = seat_pointer.current_focus().as_ref() == Some(&surface);
        let inside = local_inside(pos, extent);
        if !warp_accepted(seat_pointer.last_enter(), serial, focused, inside) {
            return;
        }
        let (x, y) = super::capture::placed_output_point((pos.x, pos.y), origin, stretch, extent);
        let location = Point::from((x, y));
        self.pointer = location;
        self.raw_pointer = location;
        let target = self.pointer_target(location);
        self.pointer_hit = target.managed_hit;
        self.update_pointer_focus(location, target.focus, monotonic_msec());
        self.request_cursor_paint();
    }

    fn send_relative_motion(
        &mut self,
        surface: &WlSurface,
        delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        utime: u64,
        frame: bool,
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
            // Exact libinput microseconds, not the millisecond batch time scaled back up.
            utime,
        };
        pointer.relative_motion(self, focus, &event);
        if frame {
            pointer.frame(self);
        } else {
            RELATIVE_FRAME_OPEN.with(|open| open.set(true));
        }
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
        let managed_hit = resize.then_some(Hit::Resize(id));
        // A point outside the frame cannot focus: the focus condition below starts with the same
        // `rect.contains`, so reject the miss here, before any placement lookup.
        if !rect.contains(location.x, location.y) {
            return PointerTarget {
                managed_hit,
                scene_hit: true,
                ..PointerTarget::default()
            };
        }
        // One placement read serves the origin, the stretch and the client-area check. Computing
        // it separately in `client_origin`, `window_placement` and `on_client_area` recomputed the
        // same fit, toplevel scan and drawn surface size three times per motion.
        let placement = self.window_placement(id);
        let origin = placement.map_or_else(
            || Point::from((f64::from(rect.x), f64::from(rect.y))),
            |placement| {
                let origin = placement.origin();
                Point::from((origin.x, origin.y))
            },
        );
        let (_, client) = client_mapping(
            (origin.x, origin.y),
            (0.0, 0.0),
            (location.x, location.y),
            placement.map(|placement| placement.stretch()),
        );
        let client = Point::from(client);
        // A point in a letterbox bar is the desktop's, not the client's: no focus there.
        let focus = placement
            .is_none_or(|placement| {
                placement.contains_global(crate::presentation::Point::new(location.x, location.y))
            })
            .then(|| self.window_wl_surface(id))
            .flatten()
            .and_then(|surface| tree_focus_at(&surface, client, origin));
        PointerTarget {
            client_point: focus.as_ref().map(|_| client),
            focus,
            managed_hit,
            scene_hit: true,
        }
    }

    /// Activates or deactivates the pointer constraints of the surfaces the pointer left or entered.
    /// Smithay sends `locked`/`confined` only when asked, so the compositor owns this policy.
    fn sync_pointer_constraints(
        &mut self,
        pointer: &PointerHandle<Self>,
        previous: Option<WlSurface>,
        next: Option<&(WlSurface, Point<f64, Logical>)>,
        location: Point<f64, Logical>,
    ) {
        // Every constraint lookup below is answered by `false` when no surface holds one, so a
        // constraint-free seat (the common case) pays nothing per motion.
        if !constraints_possible() {
            return;
        }
        let focus_changed = previous.as_ref() != next.map(|(surface, _)| surface);
        self.sync_constraints_for_focus(pointer, previous, next, location);
        if focus_changed {
            prune_constraints(pointer);
        }
    }

    /// The constraint transitions for one motion: release on focus loss, activate or deactivate on
    /// the focused surface. Called only through `sync_pointer_constraints`, which gates it.
    fn sync_constraints_for_focus(
        &mut self,
        pointer: &PointerHandle<Self>,
        previous: Option<WlSurface>,
        next: Option<&(WlSurface, Point<f64, Logical>)>,
        location: Point<f64, Logical>,
    ) {
        if let Some(old) = previous.filter(|old| next.is_none_or(|(new, _)| new != old)) {
            self.release_constraint(&old, pointer);
        }
        let Some((surface, origin)) = next else {
            return;
        };
        let local = location - *origin;
        let Some((active, contains)) = with_pointer_constraint(surface, pointer, |c| {
            c.map(|c| (c.is_active(), c.region().map(|r| region_hit(r, local))))
        }) else {
            return;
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
            Some(false) => self.release_constraint(surface, pointer),
            None => {}
        }
    }

    /// Deactivates an active constraint on `surface` because the compositor released it (focus
    /// left the surface, the pointer left its region, or keyboard focus moved away). Such a release
    /// never warps the cursor: the client did not unlock. A committed cursor position hint stays
    /// queued only while the lock itself survives, so the client's own destroy can still apply it
    /// (`settle_lock_hint`). A oneshot lock is destroyed by `deactivate`, so its hint is dropped.
    pub(super) fn release_constraint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
    ) {
        // A batch collected under this lock is delivered under it, before the lock is released.
        self.flush_relative_motion();
        let mut deactivated = false;
        let hint = with_pointer_constraint(surface, pointer, |c| {
            let c = c.filter(|c| c.is_active())?;
            deactivated = true;
            let hint = match &*c {
                PointerConstraint::Locked(locked) => locked.cursor_position_hint(),
                PointerConstraint::Confined(_) => None,
            };
            c.deactivate();
            Some(hint)
        })
        .flatten();
        if deactivated {
            let lock_survives = with_pointer_constraint(surface, pointer, |c| c.is_some());
            match hint_kept_after_release(hint, lock_survives) {
                Some(hint) => self.lock_hint = Some((surface.clone(), hint)),
                None if self
                    .lock_hint
                    .as_ref()
                    .is_some_and(|(queued, _)| queued == surface) =>
                {
                    self.lock_hint = None;
                }
                None => {}
            }
        }
        self.refresh_capture();
        // The lock may have moved raw_pointer without moving the cursor; the next motion must start
        // from the cursor, not from that drift.
        self.raw_pointer = self.pointer;
    }

    /// The one capture-owner transition, run after keyboard focus moved (window pick, Desktop, layer).
    /// Order: bump the generation; drop a queued lock hint whose surface lost the keyboard; re-derive the
    /// hidden-cursor owner from the pointer and keyboard, so a hidden cursor shows only over the keyboard
    /// surface; release a lock or confine that surface may no longer hold; then re-sync the capture and
    /// pointer focus at the current global position (no motion, no warp).
    /// The old lock or confine is released by `on_keyboard_focus_changed`, which runs first.
    /// Never called from inside smithay's pointer dispatch (it re-enters the pointer through the sync).
    pub(crate) fn capture_owner_transition(&mut self) {
        bump_capture_owner_generation();
        let keyboard = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let stale_hint = matches!(
            self.lock_hint.as_ref(),
            Some((hint_surface, _)) if !hint_owner_current(hint_surface, keyboard.as_ref())
        );
        if stale_hint {
            self.lock_hint = None;
        }
        let pointer_focus = self
            .seat
            .get_pointer()
            .and_then(|pointer| pointer.current_focus());
        self.sync_hidden_cursor_owner(pointer_focus.as_ref());
        self.release_unwanted_pointer_constraint();
        self.apply_pointer_capture();
    }

    /// Applies a committed lock hint once its lock no longer exists. A lock that is merely inactive
    /// (pointer elsewhere) still exists and keeps the hint. A lock the client destroyed (its unlock,
    /// which has no callback in smithay) is found gone by the next pointer update, and the hint warps
    /// the cursor there, but only while its surface still holds pointer focus: an unlock that happens
    /// after focus moved away drops the hint rather than warping into an unfocused window.
    pub(crate) fn settle_lock_hint(&mut self) {
        // Kill switch off: no warp, so a queued hint is dropped rather than kept for a later warp.
        if !lock_hint_may_settle(self.grab.is_some(), super::capture::clamp_enabled()) {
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
        if pointer.current_focus().as_ref() == Some(&surface) {
            self.warp_to_lock_hint(&surface, hint);
        }
    }

    /// Moves the compositor cursor to a lock's position hint. The hint is surface-local in the
    /// client's own units, so a stretched window maps it back through the stretch first.
    /// Returns `true` when the cursor moved. The hint is converted through the client rect (the
    /// surface origin, below any titlebar) and the stretch, and clamped into that rect in f64.
    fn warp_to_lock_hint(&mut self, surface: &WlSurface, hint: Point<f64, Logical>) -> bool {
        // Kill switch off: the cursor is never warped.
        if !super::capture::clamp_enabled() {
            return false;
        }
        let Some(id) = self.window_for_surface(surface) else {
            return false;
        };
        let Some((origin, stretch, extent)) = self.window_surface_frame(id) else {
            return false;
        };
        let (px, py) =
            super::capture::placed_output_point((hint.x, hint.y), origin, stretch, extent);
        let location = Point::from((px, py));
        self.pointer = location;
        self.raw_pointer = location;
        self.pointer_hit = None;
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
                client_point: None,
            };
        }

        if crate::cursor::debug_cursor_enabled() {
            static HIT: crate::cursor::DebugSlot = crate::cursor::DebugSlot::new();
            // Build the layout Vec and the line only when the slot has stopped rate-limiting:
            // during a motion burst every line inside the one-second window is dropped anyway.
            if HIT.wants() {
                let index =
                    crate::output_layout::output_at(&self.pointer_layout, location.x, location.y);
                let local = index.and_then(|i| self.pointer_layout.get(i)).map(|rect| {
                    (
                        location.x - f64::from(rect.x),
                        location.y - f64::from(rect.y),
                    )
                });
                let layout: Vec<(i32, i32, i32, i32)> = self
                    .pointer_layout
                    .iter()
                    .map(|rect| (rect.x, rect.y, rect.w, rect.h))
                    .collect();
                HIT.emit(format!(
                    "hit pointer_global_logical=({:.3},{:.3}) output_index={index:?} \
                     output_local_logical={local:?} hit_on_layout={} layout_xywh={layout:?}",
                    location.x,
                    location.y,
                    crate::output_layout::hit_on_layout(
                        &self.pointer_layout,
                        location.x,
                        location.y,
                    ),
                ));
            }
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
                        client_point: None,
                    })
            }
            SceneItem::Unmanaged(index) => self
                .unmanaged
                .get(index)
                // A fullscreen game without the keyboard is drawn but takes no input (scene step 3c).
                .filter(|entry| !crate::scene::unmanaged_unfocused_fullscreen(self, entry))
                .and_then(|entry| unmanaged_focus(entry, location))
                .map(|focus| PointerTarget {
                    focus: Some(focus),
                    managed_hit: None,
                    scene_hit: true,
                    client_point: None,
                }),
            SceneItem::Popup { surface, origin } => {
                let origin = origin.to_f64();
                tree_focus_at(&surface, location, origin).map(|focus| PointerTarget {
                    focus: Some(focus),
                    managed_hit: None,
                    scene_hit: true,
                    client_point: None,
                })
            }
            SceneItem::Managed(id) => {
                // One classification per walk, answered by the model's spatial index.
                // Surface focus, popups and input regions are still resolved below by the
                // live scene walk.
                let hit = (*managed.get_or_insert_with(|| self.model.hit(location.x, location.y)))?;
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
                        let surface = self.window_wl_surface(id)?;
                        // A letterbox bar belongs to the desktop: the walk continues below this window.
                        if !self.on_client_area(id, (location.x, location.y)) {
                            return None;
                        }
                        // A released capture owner (lost the keyboard, see `release_unfocused_capture_owner`)
                        // keeps its hit for click-to-focus but takes no pointer focus, so no relative motion.
                        if self.pointer_hit_suppressed(&surface) {
                            return Some(PointerTarget {
                                focus: None,
                                managed_hit: Some(hit),
                                scene_hit: true,
                                client_point: None,
                            });
                        }
                        // A stretched client is hit-tested in its own coordinates. The mapping is
                        // computed once here and handed to dispatch as `client_point`.
                        let origin = Point::from(self.client_origin(id)?);
                        let (_, client) = client_mapping(
                            (origin.x, origin.y),
                            (0.0, 0.0),
                            (location.x, location.y),
                            self.window_placement(id).map(|p| p.stretch()),
                        );
                        let client = Point::from(client);
                        let focus = tree_focus_at(&surface, client, origin)?;
                        Some(PointerTarget {
                            focus: Some(focus),
                            managed_hit: Some(hit),
                            scene_hit: true,
                            client_point: Some(client),
                        })
                    }
                    // Decorations are an opaque compositor owner, not a reason to continue
                    // down the scene and focus a covered dock or desktop.
                    PointerRoute::Compositor => Some(PointerTarget {
                        focus: None,
                        managed_hit: Some(hit),
                        scene_hit: true,
                        client_point: None,
                    }),
                    PointerRoute::Unmanaged => None,
                }
            }
        })
        .unwrap_or_default()
    }

    /// The target every pointer event uses: the implicit grab while the client holds a button, the
    /// front-to-back walk otherwise.
    pub(super) fn target_for(&self, location: Point<f64, Logical>) -> PointerTarget {
        self.held_target(location)
            .unwrap_or_else(|| self.pointer_target(location))
    }

    /// Mirrors smithay's pressed list for a button event that was forwarded to the client. Call it
    /// exactly where `PointerHandle::button` is called, so the mirror matches what smithay holds.
    pub(super) fn note_forwarded_button(pressed: bool, button: u32) {
        PRESSED_BUTTONS.with(|held| {
            let mut held = held.borrow_mut();
            if pressed {
                if !held.contains(&button) {
                    held.push(button);
                }
            } else {
                held.retain(|b| *b != button);
            }
        });
        if !pressed {
            clear_press_grant_if_idle();
        }
    }

    /// Sends a release to the client for every button the forwarded-button mirror still holds, so a
    /// press whose release is swallowed (a VT switch eats the chord) cannot keep a client's implicit
    /// grab or drag latched. Smithay exposes no held-button list on `PointerHandle`, so this drains
    /// the mirror, which `note_forwarded_button` keeps equal to smithay's pressed list.
    pub(crate) fn release_all_pressed_buttons(&mut self) {
        let held: Vec<u32> = PRESSED_BUTTONS.with(|held| std::mem::take(&mut *held.borrow_mut()));
        LAST_PRESS.with(|grant| *grant.borrow_mut() = None);
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let time = monotonic_msec();
        for &button in &held {
            let event = ButtonEvent {
                button,
                state: ButtonState::Released,
                serial: next_serial(),
                time,
            };
            pointer.button(self, &event);
        }
        if !held.is_empty() {
            pointer.frame(self);
        }
    }

    /// Ends the held presses before a new press is routed. A client that still holds a press but no
    /// longer owns the keyboard (focus moved on, or the switcher is open) gets the release now, so a
    /// stale held-button mirror cannot send the new press into that client's implicit grab.
    pub(super) fn release_implicit_grab_for_press(&mut self) {
        if !client_button_held() {
            return;
        }
        let Some(surface) = self
            .seat
            .get_pointer()
            .and_then(|pointer| pointer.current_focus())
        else {
            return;
        };
        if self.switcher_active || !self.keyboard_on(&surface) {
            self.release_all_pressed_buttons();
        }
    }

    /// Forgets every held button. A lock or session pause can swallow the release that would clear
    /// the mirror; a stale entry would keep the implicit grab on one window after the session returns.
    /// Pending wake swallows are forgotten too, for the same reason: their releases never come.
    pub(crate) fn clear_forwarded_buttons() {
        forget_held_press();
        forget_swallowed_buttons();
    }

    /// Implicit grab: while the client holds a button, smithay keeps the press's focus, so motion,
    /// the release and axis frames stay with that window even when the cursor leaves it. Only a
    /// managed window's root surface is kept here (its origin is the rect origin, the same origin
    /// smithay stored). Anything else falls back to the walk.
    fn held_target(&self, location: Point<f64, Logical>) -> Option<PointerTarget> {
        if !crate::session_lock::windows_reachable(self.session_locked) {
            return None;
        }
        if PRESSED_BUTTONS.with(|held| held.borrow().is_empty()) {
            return None;
        }
        let pointer = self.seat.get_pointer()?;
        let surface = match pointer.current_focus() {
            Some(surface) if surface.is_alive() => surface,
            _ => {
                // The focused surface died with a button still held: smithay will never deliver that
                // release, so the mirror must not keep `client_button_held()` true.
                forget_held_press();
                return None;
            }
        };
        let id = self.window_for_surface_cached(&surface)?;
        // The origin smithay stored at press time: the fit origin for a fitted window.
        let origin = self.client_origin(id)?;
        let (_, client) = client_mapping(
            origin,
            (0.0, 0.0),
            (location.x, location.y),
            self.window_placement(id).map(|p| p.stretch()),
        );
        Some(PointerTarget {
            focus: Some((surface, Point::from(origin))),
            managed_hit: None,
            scene_hit: true,
            client_point: Some(Point::from(client)),
        })
    }

    pub(super) fn on_axis<I: InputBackend>(&mut self, event: &impl PointerAxisEvent<I>) {
        let source = event.source();
        let amounts = [event.amount(Axis::Horizontal), event.amount(Axis::Vertical)];
        let steps = if source == AxisSource::Wheel {
            [
                event.amount_v120(Axis::Horizontal),
                event.amount_v120(Axis::Vertical),
            ]
        } else {
            [None, None]
        };
        self.on_axis_raw(event.time_msec(), source, amounts, steps);
    }

    /// The axis core shared by libinput and the virtual pointer. `amounts` and `steps` are indexed
    /// `[horizontal, vertical]`: a pixel amount and a v120 wheel step, each `None` when absent.
    pub(crate) fn on_axis_raw(
        &mut self,
        time: u32,
        source: AxisSource,
        amounts: [Option<f64>; 2],
        steps_v120: [Option<f64>; 2],
    ) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // Super+scroll is a chord: the Super release after it must not open Start.
        self.super_tap = false;
        // `pointerScrollSpeed`: one multiplier for every pointer axis, wheel and touchpad alike.
        let scale = f64::from(self.pointer_controls.scroll_speed) / 100.0;
        let frame = STEP_RESIDUAL.with(|residual| {
            wheel_axis_frame(
                time,
                source,
                amounts,
                steps_v120,
                scale,
                &mut residual.borrow_mut(),
            )
        });
        // Each report is delivered on its own, at once: no idle deferral, no merge with the next
        // report. Like KWin's `processAxis`, an axis never sends motion: it goes to the pointer's
        // current focus and closes its own frame. Focus is re-resolved only when the surface under the
        // cursor really changed (a popup or layer that maps there), and that change is delivered as
        // enter/leave, not as a motion-only frame. An open relative frame is closed by this frame.
        if self.locked_focus().is_none() {
            let target = self.target_for(self.pointer);
            let under = target.focus.as_ref().map(|(surface, _)| surface);
            if pointer.current_focus().as_ref() != under {
                // The focus change owns the enter/leave and its motion; the axis below follows it.
                self.deliver_pointer_focus(
                    self.pointer,
                    target.focus,
                    target.client_point,
                    frame.time,
                );
            }
        }
        if crate::input_trace::enabled() {
            crate::input_trace::forward(pointer.current_focus().as_ref());
        }
        RELATIVE_FRAME_OPEN.with(|open| open.set(false));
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

/// Opt-in gate for swallowing the pointer press that wakes dark outputs. `FLAMEWM_SWALLOW_WAKE_BUTTON=1`
/// turns it on. Read once; default off, so every press is delivered exactly as before.
pub(crate) fn swallow_wake_button_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        swallow_wake_button_from_env(std::env::var("FLAMEWM_SWALLOW_WAKE_BUTTON").ok().as_deref())
    })
}

/// Pure parse of the gate value: only exactly `1` enables it.
pub(crate) fn swallow_wake_button_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Whether a pointer button event is swallowed as the wake of dark outputs. Only a press can be
/// swallowed; the flag, the output state and the activity rule are all required.
pub(crate) fn wake_swallows_button_press(enabled: bool, power_off: bool, pressed: bool) -> bool {
    enabled
        && pressed
        && super::activity::should_swallow_wake(
            power_off,
            super::activity::ActivityClass::PointerButton,
            false,
        )
}

/// Pending wake-swallowed button codes. A swallowed press never reaches smithay, so its release is
/// dropped here instead of being forwarded without its press.
pub(crate) fn record_swallowed_button(swallowed: &mut Vec<u32>, button: u32) {
    if !swallowed.contains(&button) {
        swallowed.push(button);
    }
}

/// Consumes the pending swallow for `button`. Returns true when its release must be dropped.
/// Other buttons' entries are untouched.
pub(crate) fn take_swallowed_button(swallowed: &mut Vec<u32>, button: u32) -> bool {
    match swallowed.iter().position(|code| *code == button) {
        Some(index) => {
            swallowed.remove(index);
            true
        }
        None => false,
    }
}

/// Drops a stale swallow for `button` when a press of it is forwarded, so that press's later release
/// is not eaten.
pub(crate) fn drop_stale_swallowed_button(swallowed: &mut Vec<u32>, button: u32) {
    swallowed.retain(|code| *code != button);
}

thread_local! {
    static SWALLOWED_BUTTONS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Remembers a wake-swallowed press of `button` so its release is consumed too.
pub(crate) fn record_swallowed_button_press(button: u32) {
    SWALLOWED_BUTTONS.with(|held| record_swallowed_button(&mut held.borrow_mut(), button));
}

/// Consumes the swallow for `button`'s release. True means the release must not reach the client.
pub(crate) fn consume_swallowed_button_release(button: u32) -> bool {
    SWALLOWED_BUTTONS.with(|held| take_swallowed_button(&mut held.borrow_mut(), button))
}

/// Forwarded press of `button`: any leftover swallow for it is stale and is dropped.
pub(crate) fn forget_stale_swallowed_button(button: u32) {
    SWALLOWED_BUTTONS.with(|held| drop_stale_swallowed_button(&mut held.borrow_mut(), button));
}

/// Drops every pending button swallow (lock, session pause). Their releases will not arrive.
pub(crate) fn forget_swallowed_buttons() {
    SWALLOWED_BUTTONS.with(|held| held.borrow_mut().clear());
}

#[cfg(test)]
mod swallowed_button_tests {
    use super::{
        drop_stale_swallowed_button, record_swallowed_button, swallow_wake_button_from_env,
        take_swallowed_button, wake_swallows_button_press,
    };

    const BTN_LEFT: u32 = 0x110;
    const BTN_RIGHT: u32 = 0x111;

    #[test]
    fn flag_is_opt_in_and_exact() {
        assert!(!swallow_wake_button_from_env(None));
        assert!(!swallow_wake_button_from_env(Some("0")));
        assert!(!swallow_wake_button_from_env(Some("true")));
        assert!(swallow_wake_button_from_env(Some("1")));
    }

    #[test]
    fn wake_press_is_swallowed_only_when_enabled_dark_and_pressed() {
        assert!(wake_swallows_button_press(true, true, true));
        assert!(!wake_swallows_button_press(false, true, true));
        assert!(!wake_swallows_button_press(true, false, true));
        // A release of a dark output's wake is never a swallow start.
        assert!(!wake_swallows_button_press(true, true, false));
    }

    #[test]
    fn press_then_release_is_consumed_exactly_once() {
        let mut swallowed = Vec::new();
        record_swallowed_button(&mut swallowed, BTN_LEFT);
        assert!(take_swallowed_button(&mut swallowed, BTN_LEFT));
        assert!(!take_swallowed_button(&mut swallowed, BTN_LEFT));
        assert_eq!(swallowed.len(), 0);
    }

    #[test]
    fn unrelated_button_release_leaves_pending_swallow_alone() {
        let mut swallowed = Vec::new();
        record_swallowed_button(&mut swallowed, BTN_LEFT);
        assert!(!take_swallowed_button(&mut swallowed, BTN_RIGHT));
        assert_eq!(swallowed, vec![BTN_LEFT]);
    }

    #[test]
    fn forwarded_press_drops_stale_swallow_so_its_release_is_kept() {
        let mut swallowed = Vec::new();
        record_swallowed_button(&mut swallowed, BTN_LEFT);
        drop_stale_swallowed_button(&mut swallowed, BTN_LEFT);
        assert!(!take_swallowed_button(&mut swallowed, BTN_LEFT));
    }

    #[test]
    fn repeated_swallow_of_one_button_keeps_one_entry() {
        let mut swallowed = Vec::new();
        record_swallowed_button(&mut swallowed, BTN_LEFT);
        record_swallowed_button(&mut swallowed, BTN_LEFT);
        assert_eq!(swallowed.len(), 1);
    }
}

#[cfg(test)]
mod motion_constraint_tests {
    use super::MotionConstraint;

    #[test]
    fn only_a_lock_freezes_the_cursor() {
        assert!(MotionConstraint::Locked.is_locked());
        assert!(!MotionConstraint::Confined.is_locked());
    }
}

#[cfg(test)]
mod grab_detach_tests {
    use super::grab_detach_due;

    #[test]
    fn sub_threshold_motion_keeps_fullscreen_grab_pending() {
        assert!(!grab_detach_due((100.0, 100.0), (100.0, 100.0)));
        assert!(!grab_detach_due((100.0, 100.0), (103.0, 101.0)));
        assert!(!grab_detach_due((100.0, 100.0), (97.0, 97.0)));
    }

    #[test]
    fn threshold_motion_on_either_axis_detaches() {
        assert!(grab_detach_due((100.0, 100.0), (104.0, 100.0)));
        assert!(grab_detach_due((100.0, 100.0), (96.0, 100.0)));
        assert!(grab_detach_due((100.0, 100.0), (100.0, 104.0)));
        assert!(grab_detach_due((100.0, 100.0), (100.0, 96.0)));
    }
}

#[cfg(test)]
mod client_mapping_tests {
    use super::*;

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    fn game_stretch() -> (f64, f64) {
        crate::fullscreen_stretch::stretch((800, 600), (1366, 768)).expect("stretch")
    }

    #[test]
    fn unstretched_window_keeps_the_output_point_and_rect_origin() {
        let (focus, client) = client_mapping((100.0, 50.0), (0.0, 0.0), (120.0, 70.0), None);
        assert!(close(focus, (100.0, 50.0)));
        assert!(close(client, (120.0, 70.0)));
    }

    #[test]
    fn stretched_output_centre_maps_to_the_client_centre() {
        let (focus, client) =
            client_mapping((0.0, 0.0), (0.0, 0.0), (683.0, 384.0), Some(game_stretch()));
        assert!(close(focus, (0.0, 0.0)));
        assert!(close(client, (400.0, 300.0)));
    }

    #[test]
    fn stretched_window_away_from_the_origin_maps_relative_to_its_rect() {
        let (focus, client) = client_mapping(
            (100.0, 50.0),
            (0.0, 0.0),
            (783.0, 434.0),
            Some(game_stretch()),
        );
        assert!(close(focus, (100.0, 50.0)));
        assert!(close(client, (500.0, 350.0)));
    }

    #[test]
    fn subsurface_offset_is_in_client_units_under_a_stretch() {
        // smithay sends `client - focus`: the subsurface's local point is the stretched point minus
        // its client-unit offset, not the output point minus the offset.
        let (focus, client) = client_mapping(
            (0.0, 0.0),
            (10.0, 5.0),
            (683.0, 384.0),
            Some(game_stretch()),
        );
        assert!(close(focus, (10.0, 5.0)));
        assert!(close(
            (client.0 - focus.0, client.1 - focus.1),
            (390.0, 295.0)
        ));
    }

    #[test]
    fn redundant_motion_needs_surface_point_and_origin_to_match() {
        assert!(redundant_motion(true, true, true));
        assert!(
            !redundant_motion(true, true, false),
            "moved origin is never redundant"
        );
        assert!(!redundant_motion(true, false, true));
        assert!(!redundant_motion(false, true, true));
    }
}

#[cfg(test)]
mod scroll_step_tests {
    use super::*;

    /// A quarter-speed scroll on one-step reports: each report is 0.25 steps and rounds to zero
    /// on its own. Rounding per event lost every one; the carried fraction keeps all of them.
    #[test]
    fn sub_step_reports_accumulate_instead_of_rounding_to_zero() {
        let mut residual = StepResidual::default();
        let total: i32 = (0..100).map(|_| residual.scaled_steps(1, 1.0, 0.25)).sum();
        assert_eq!(total, 25);
        assert_eq!(residual.fraction[1], 0.0);
    }

    #[test]
    fn a_change_of_source_drops_the_carried_fraction() {
        let mut residual = StepResidual::default();
        residual.for_source(AxisSource::Wheel);
        assert_eq!(residual.scaled_steps(0, 1.0, 0.5), 0);
        // The half step a wheel left behind must not complete into a touchpad's scroll.
        residual.for_source(AxisSource::Finger);
        assert_eq!(residual.scaled_steps(0, 1.0, 0.5), 0);
        // Same source again keeps what it carries.
        residual.for_source(AxisSource::Finger);
        assert_eq!(residual.scaled_steps(0, 1.0, 0.5), 1);
    }

    #[test]
    fn axes_keep_separate_fractions() {
        let mut residual = StepResidual::default();
        assert_eq!(residual.scaled_steps(0, 2.0, 0.25), 0);
        assert_eq!(residual.scaled_steps(1, 2.0, 0.25), 0);
        assert_eq!(residual.scaled_steps(0, 2.0, 0.25), 1);
        assert_eq!(residual.scaled_steps(1, 0.0, 0.25), 0);
    }

    #[test]
    fn negative_steps_truncate_toward_zero_and_stay_symmetric() {
        let mut up_state = StepResidual::default();
        let up: i32 = (0..10).map(|_| up_state.scaled_steps(1, 120.0, 0.25)).sum();
        let mut down_state = StepResidual::default();
        let down: i32 = (0..10)
            .map(|_| down_state.scaled_steps(1, -120.0, 0.25))
            .sum();
        assert_eq!(up, 300);
        assert_eq!(down, -300);
    }

    #[test]
    fn finger_and_continuous_zero_amounts_end_the_scroll() {
        assert!(scroll_ends(AxisSource::Finger, Some(0.0)));
        assert!(scroll_ends(AxisSource::Continuous, Some(0.0)));
        assert!(!scroll_ends(AxisSource::Finger, Some(3.5)));
        assert!(!scroll_ends(AxisSource::Finger, None));
        assert!(!scroll_ends(AxisSource::Wheel, Some(0.0)));
    }

    #[test]
    fn fraction_survives_from_one_report_to_the_next() {
        let mut residual = StepResidual::default();
        assert_eq!(residual.scaled_steps(1, 2.0, 0.25), 0);
        assert_eq!(residual.scaled_steps(1, 2.0, 0.25), 1);
    }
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
    fn client_warps_and_lock_hints_cannot_interrupt_a_grab() {
        for constrained in [false, true] {
            for locked in [false, true] {
                assert!(pointer_warp_blocked(true, constrained, locked));
            }
        }
        assert!(!pointer_warp_blocked(false, false, false));
        assert!(pointer_warp_blocked(false, true, false));
        assert!(pointer_warp_blocked(false, false, true));
        assert!(!lock_hint_may_settle(true, true));
        assert!(!lock_hint_may_settle(true, false));
        assert!(lock_hint_may_settle(false, true));
        assert!(!lock_hint_may_settle(false, false));
    }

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
            (0.0..1920.0).contains(&x) && (0.0..1080.0).contains(&y),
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
mod wheel_report_tests {
    use super::*;

    #[test]
    fn each_notch_is_its_own_frame_with_its_own_values() {
        let mut residual = StepResidual::default();
        for time in 10..13u32 {
            let frame = wheel_axis_frame(
                time,
                AxisSource::Wheel,
                [None, None],
                [None, Some(-120.0)],
                1.0,
                &mut residual,
            );
            assert_eq!(frame.time, time);
            assert_eq!(frame.v120, Some((0, -120)));
            assert_eq!(frame.axis.1, -15.0);
            assert_eq!(frame.source, Some(AxisSource::Wheel));
            assert_eq!((frame.stop.0, frame.stop.1), (false, false));
        }
    }

    #[test]
    fn pixel_wheel_report_keeps_its_pixel_value_and_scales_it() {
        let mut residual = StepResidual::default();
        let frame = wheel_axis_frame(
            5,
            AxisSource::Wheel,
            [None, Some(30.0)],
            [None, Some(120.0)],
            0.5,
            &mut residual,
        );
        assert_eq!(frame.axis.1, 15.0);
        assert_eq!(frame.v120, Some((0, 60)));
    }

    #[test]
    fn finger_end_stays_on_its_own_report() {
        let mut residual = StepResidual::default();
        let end = wheel_axis_frame(
            20,
            AxisSource::Finger,
            [None, Some(0.0)],
            [None, None],
            1.0,
            &mut residual,
        );
        assert!(end.stop.1);
        let next = wheel_axis_frame(
            21,
            AxisSource::Finger,
            [None, Some(4.0)],
            [None, None],
            1.0,
            &mut residual,
        );
        assert!(!next.stop.1);
        assert_eq!(next.axis.1, 4.0);
    }

    /// Wheel reports through the live path: each report is its own frame, scaled the way `on_axis_raw`
    /// scales it. Returns the v120 total the client receives across them. `residual` carries the
    /// sub-step fraction from one call to the next, as it does live.
    fn wheel_turn(residual: &mut StepResidual, scale: f64, reports: &[i32]) -> i32 {
        reports
            .iter()
            .enumerate()
            .map(|(time, &steps)| {
                wheel_axis_frame(
                    time as u32,
                    AxisSource::Wheel,
                    [None, None],
                    [None, Some(f64::from(steps))],
                    scale,
                    residual,
                )
                .v120
                .map_or(0, |(_, y)| y)
            })
            .sum()
    }

    #[test]
    fn ten_notches_in_are_ten_notches_out_at_full_speed() {
        let mut pending = StepResidual::default();
        assert_eq!(wheel_turn(&mut pending, 1.0, &[120; 10]), 1200);
    }

    #[test]
    fn ten_notches_at_half_speed_are_five_notches_out() {
        let mut pending = StepResidual::default();
        assert_eq!(wheel_turn(&mut pending, 0.5, &[120; 10]), 600);
    }

    #[test]
    fn a_notch_sent_one_report_per_turn_is_never_lost_at_quarter_speed() {
        // 40 turns of one notch each at 25 %: every 30-step report lands, 10 notches out.
        let mut pending = StepResidual::default();
        let total: i32 = (0..40)
            .map(|_| wheel_turn(&mut pending, 0.25, &[120]))
            .sum();
        assert_eq!(total, 1200);
    }

    #[test]
    fn hi_res_wheel_quarter_notch_reports_sum_to_whole_notches() {
        // A high-resolution wheel sends 30 per report, four reports per notch: 8 reports are 2 notches.
        let mut pending = StepResidual::default();
        assert_eq!(wheel_turn(&mut pending, 1.0, &[30; 8]), 240);
        // At 50 % each report is 15 steps; 8 reports are still exactly 1 notch (120).
        let mut half = StepResidual::default();
        assert_eq!(wheel_turn(&mut half, 0.5, &[30; 8]), 120);
    }

    #[test]
    fn eighth_notch_reports_at_half_speed_keep_every_step() {
        // 15 per report at 50 % is 7.5 steps: 16 reports carry exactly 120, the residual alternates.
        let mut pending = StepResidual::default();
        let total: i32 = (0..16).map(|_| wheel_turn(&mut pending, 0.5, &[15])).sum();
        assert_eq!(total, 120);
    }

    #[test]
    fn reverse_notches_mirror_forward_notches() {
        let mut pending = StepResidual::default();
        assert_eq!(wheel_turn(&mut pending, 0.5, &[-120; 10]), -600);
        assert_eq!(wheel_turn(&mut pending, 1.0, &[120, -120]), 0);
    }

    #[test]
    fn only_finger_and_continuous_zero_amounts_end_a_scroll() {
        assert!(scroll_ends(AxisSource::Finger, Some(0.0)));
        assert!(scroll_ends(AxisSource::Continuous, Some(0.0)));
        assert!(!scroll_ends(AxisSource::Wheel, Some(0.0)));
        assert!(!scroll_ends(AxisSource::Finger, Some(3.0)));
        assert!(!scroll_ends(AxisSource::Finger, None));
    }
}

#[cfg(test)]
mod constraint_gate_tests {
    use super::*;

    #[test]
    fn prune_keeps_only_surfaces_that_still_hold_a_constraint() {
        let mut recorded = vec![1, 2, 3, 4];
        prune_constraint_surfaces(&mut recorded, |id| id % 2 == 0);
        assert_eq!(recorded, vec![2, 4]);
    }

    #[test]
    fn prune_to_empty_closes_the_gate() {
        let mut recorded = vec![7, 9];
        prune_constraint_surfaces(&mut recorded, |_| false);
        assert_eq!(recorded.len(), 0);
    }

    #[test]
    fn prune_never_drops_a_holder_it_is_asked_about() {
        let mut recorded: Vec<u32> = Vec::new();
        prune_constraint_surfaces(&mut recorded, |_| true);
        assert_eq!(recorded.len(), 0);
        let mut recorded = vec![5];
        prune_constraint_surfaces(&mut recorded, |_| true);
        assert_eq!(recorded, vec![5]);
    }
}

#[cfg(test)]
mod relative_order_tests {
    //! Ordering of the relative batch against non-motion input, focus and constraint changes. The
    //! sources are read directly, as `capture.rs` does, so the order of calls is what is asserted.

    /// The body of the function whose signature starts with `signature`, up to its closing brace.
    fn body_of(source: &str, signature: &str) -> String {
        let start = source.find(signature).expect("signature present");
        // A free function starts at column 0 and ends at a column-0 brace; a method ends at the
        // four-space brace. Ending a free function at the first indented brace would cut it inside
        // its first `if` block.
        let terminator = if source[..start].ends_with('\n') {
            "\n}\n"
        } else {
            "\n    }\n"
        };
        let end = source[start..].find(terminator).expect("body end") + start;
        source[start..end].to_string()
    }

    fn at(body: &str, needle: &str) -> usize {
        body.find(needle)
            .unwrap_or_else(|| panic!("`{needle}` missing"))
    }

    /// Offset of the dispatch match in a body: the `match` on the event, or, if its spelling moves,
    /// the first `InputEvent::` arm. Either way it is the first point where non-motion input is handled.
    fn dispatch_at(body: &str) -> usize {
        body.find("match event")
            .or_else(|| body.find("InputEvent::PointerMotion"))
            .unwrap_or_else(|| panic!("libinput dispatch missing"))
    }

    #[test]
    fn libinput_non_motion_input_flushes_relative_motion_first() {
        let drm = include_str!("../drm/input.rs");
        // The gate lives in `dispatch_event`, which both the in-loop and the thread path call.
        let handle = body_of(drm, "fn dispatch_event<B: InputBackend>(");
        let flush_gate = at(&handle, "must_flush_before(is_motion)");
        assert!(flush_gate < dispatch_at(&handle));
        assert!(flush_gate < at(&handle, "InputEvent::Keyboard {"));
        let flush = body_of(drm, "pub(super) fn flush_pending_motion(");
        assert!(flush.contains("state.flush_relative_motion()"));
    }

    #[test]
    fn every_sent_position_carries_relative_counts() {
        // Without them Xwayland posts the position on another X device than the wheel, and Chromium
        // drops the next scroll step.
        let pointer = include_str!("pointer.rs");
        let deliver = body_of(pointer, "fn deliver_pointer_focus(");
        let sent = at(&deliver, "pointer.motion(");
        let counts = at(&deliver, "pointer.relative_motion(");
        assert!(sent < counts && counts < at(&deliver, "pointer.frame("));
    }

    #[test]
    fn focus_delivery_flushes_relative_motion_before_constraint_sync() {
        let pointer = include_str!("pointer.rs");
        let deliver = body_of(pointer, "fn deliver_pointer_focus(");
        assert!(
            at(&deliver, "flush_relative_motion()") < at(&deliver, "sync_pointer_constraints(")
        );
        assert!(at(&deliver, "flush_relative_motion()") < at(&deliver, "pointer.motion("));
    }

    #[test]
    fn lock_release_and_keyboard_focus_flush_before_the_lock_ends() {
        let pointer = include_str!("pointer.rs");
        let capture = include_str!("capture.rs");
        let release = body_of(pointer, "pub(super) fn release_constraint(");
        assert!(at(&release, "flush_relative_motion()") < at(&release, "c.deactivate()"));
        let keyboard = body_of(capture, "pub(crate) fn on_keyboard_focus_changed(");
        assert!(at(&keyboard, "flush_relative_motion()") < at(&keyboard, "release_constraint"));
    }

    #[test]
    fn switcher_open_flushes_relative_motion_before_input_is_rerouted() {
        let capture = include_str!("capture.rs");
        let sync = body_of(capture, "fn sync_switcher_active(");
        assert!(at(&sync, "flush_relative_motion()") < at(&sync, "self.switcher_active = open"));
        let switcher = include_str!("../control/switcher.rs");
        let step = body_of(switcher, "pub fn switcher_step(");
        assert!(
            at(&step, "state.flush_relative_motion()") < at(&step, "state.switcher_active = true")
        );
    }

    #[test]
    fn relative_batch_sends_the_exact_libinput_microseconds() {
        let pointer = include_str!("pointer.rs");
        let drm = include_str!("../drm/input.rs");
        let flush = body_of(pointer, "fn flush_relative_motion_with_frame(");
        assert!(flush.contains("RELATIVE_UTIME_USEC.with(Cell::get)"));
        assert!(
            !flush.contains("* 1000"),
            "no millisecond scaling on the batch path"
        );
        assert!(drm.contains("state.on_device_report(delta, unaccel, event.time());"));
    }

    #[test]
    fn a_settled_lock_hint_is_applied_by_the_loop_without_a_motion() {
        let pointer = include_str!("pointer.rs");
        let refocus = body_of(pointer, "pub(crate) fn refocus_under_cursor(");
        assert!(
            at(&refocus, "settle_lock_hint()") < at(&refocus, "focus_revision.resolved == key")
        );
    }
}

#[cfg(test)]
mod relative_coalescer_tests {
    use super::hint_kept_after_release;
    use crate::state::RELATIVE_MAX_AGE_MS;
    use crate::state::RelativeCoalescer;

    type Coalescer = RelativeCoalescer<u32>;

    #[test]
    fn empty_coalescer_flushes_nothing() {
        let mut coalescer = Coalescer::default();
        assert_eq!(coalescer.take(), None);
        assert!(!coalescer.must_send_before(Some(&1), 5));
    }

    #[test]
    fn batch_keeps_every_count_of_a_high_rate_burst() {
        // 8000 Hz for one millisecond: 8 reports of one count each, plus a second axis.
        let mut coalescer = Coalescer::default();
        for step in 0..8 {
            coalescer.push((1.0, -2.0), (1.0, -2.0), 100 + step, Some(7));
        }
        let (delta, unaccel, time, target) = coalescer.take().expect("pending batch");
        assert_eq!(delta, (8.0, -16.0));
        assert_eq!(unaccel, (8.0, -16.0));
        assert_eq!(time, 107, "the batch carries the newest report's time");
        assert_eq!(target, Some(7));
    }

    #[test]
    fn unaccelerated_sum_is_independent_of_the_accelerated_one() {
        let mut coalescer = Coalescer::default();
        coalescer.push((3.0, 0.0), (1.0, 0.0), 1, Some(7));
        coalescer.push((5.0, 0.0), (2.0, 0.0), 2, Some(7));
        let (delta, unaccel, _, _) = coalescer.take().expect("pending batch");
        assert_eq!(delta, (8.0, 0.0));
        assert_eq!(unaccel, (3.0, 0.0));
    }

    #[test]
    fn signs_survive_the_sum() {
        let mut coalescer = Coalescer::default();
        coalescer.push((-2.0, 3.0), (-1.0, 4.0), 1, Some(7));
        coalescer.push((1.0, -5.0), (0.5, -6.0), 2, Some(7));
        let (delta, unaccel, _, _) = coalescer.take().expect("pending batch");
        assert_eq!(delta, (-1.0, -2.0));
        assert_eq!(unaccel, (-0.5, -2.0));
    }

    #[test]
    fn take_empties_the_batch() {
        let mut coalescer = Coalescer::default();
        coalescer.push((4.0, 4.0), (4.0, 4.0), 9, Some(7));
        assert!(coalescer.take().is_some());
        assert_eq!(coalescer.take(), None);
        coalescer.push((1.0, 0.0), (1.0, 0.0), 10, Some(8));
        assert_eq!(
            coalescer.take().map(|(d, _, _, t)| (d, t)),
            Some(((1.0, 0.0), Some(8)))
        );
    }

    #[test]
    fn a_report_for_another_surface_flushes_the_batch_first() {
        let mut coalescer = Coalescer::default();
        coalescer.push((2.0, 0.0), (2.0, 0.0), 10, Some(7));
        assert!(
            coalescer.must_send_before(Some(&8), 10),
            "focus moved: flush first"
        );
        assert!(
            !coalescer.must_send_before(Some(&7), 10),
            "same surface joins the batch"
        );
    }

    #[test]
    fn a_batch_older_than_the_bound_is_sent_before_the_next_report() {
        let mut coalescer = Coalescer::default();
        coalescer.push((1.0, 0.0), (1.0, 0.0), 100, Some(7));
        assert!(!coalescer.must_send_before(Some(&7), 100 + RELATIVE_MAX_AGE_MS - 1));
        assert!(coalescer.must_send_before(Some(&7), 100 + RELATIVE_MAX_AGE_MS));
    }

    #[test]
    fn every_take_advances_the_generation_so_an_old_timer_is_stale() {
        let mut coalescer = Coalescer::default();
        coalescer.push((1.0, 0.0), (1.0, 0.0), 100, Some(7));
        let armed = coalescer.generation();
        assert!(coalescer.take().is_some());
        assert_ne!(
            coalescer.generation(),
            armed,
            "a flushed batch must not match its timer"
        );
        coalescer.push((1.0, 0.0), (1.0, 0.0), 110, Some(7));
        assert_ne!(
            coalescer.generation(),
            armed,
            "a new batch is not the armed one"
        );
    }

    #[test]
    fn a_pending_flag_tracks_only_the_current_batch() {
        let mut coalescer = Coalescer::default();
        assert!(!coalescer.is_pending());
        coalescer.push((1.0, 0.0), (1.0, 0.0), 100, Some(7));
        assert!(coalescer.is_pending());
        coalescer.take();
        assert!(
            !coalescer.is_pending(),
            "a taken batch leaves nothing for the timer to flush"
        );
    }

    #[test]
    fn a_compositor_release_keeps_the_hint_only_while_the_lock_survives() {
        // Focus loss on a persistent lock: the hint waits for the client's own unlock.
        assert_eq!(
            hint_kept_after_release(Some((4.0, 5.0)), true),
            Some((4.0, 5.0))
        );
        // Focus loss on a oneshot lock: deactivate destroys it, so no warp is ever owed.
        assert_eq!(hint_kept_after_release(Some((4.0, 5.0)), false), None);
        // No hint committed: nothing to keep either way.
        assert_eq!(hint_kept_after_release::<(f64, f64)>(None, true), None);
    }

    #[test]
    fn the_age_check_survives_a_wrapping_timestamp() {
        let mut coalescer = Coalescer::default();
        coalescer.push((1.0, 0.0), (1.0, 0.0), u32::MAX - 1, Some(7));
        assert!(!coalescer.must_send_before(Some(&7), 1));
        assert!(coalescer.must_send_before(Some(&7), 3));
    }

    #[test]
    fn the_batch_keeps_the_target_of_its_first_report() {
        let mut coalescer = Coalescer::default();
        coalescer.push((1.0, 0.0), (1.0, 0.0), 1, Some(7));
        coalescer.push((1.0, 0.0), (1.0, 0.0), 2, Some(7));
        let (_, _, time, target) = coalescer.take().expect("pending batch");
        assert_eq!((time, target), (2, Some(7)));
    }
}

#[cfg(test)]
mod forwarded_button_tests {
    use super::*;

    #[test]
    fn dead_focus_forgets_held_press() {
        State::clear_forwarded_buttons();
        State::note_forwarded_button(true, 272);
        forget_held_press();
        assert!(!client_button_held());
        assert!(last_press().is_none());
    }

    #[test]
    fn held_buttons_are_deduplicated_and_cleared_by_lock() {
        State::clear_forwarded_buttons();
        State::note_forwarded_button(true, 272);
        State::note_forwarded_button(true, 272);
        PRESSED_BUTTONS.with(|held| assert_eq!(*held.borrow(), vec![272]));
        State::clear_forwarded_buttons();
        PRESSED_BUTTONS.with(|held| assert!(held.borrow().is_empty()));
    }

    #[test]
    fn a_client_grab_needs_the_live_press_serial_on_the_same_tree() {
        let serial = Serial::from(7);
        // The live press, its own surface tree, an unlocked session and a movable window.
        assert!(client_grab_allowed(
            serial,
            Some((serial, true)),
            true,
            false,
            true
        ));
        // A stale or foreign serial, no press at all, a released press, a locked session and a
        // window that cannot move all refuse.
        assert!(!client_grab_allowed(
            Serial::from(8),
            Some((serial, true)),
            true,
            false,
            true
        ));
        assert!(!client_grab_allowed(serial, None, true, false, true));
        assert!(!client_grab_allowed(
            serial,
            Some((serial, false)),
            true,
            false,
            true
        ));
        assert!(!client_grab_allowed(
            serial,
            Some((serial, true)),
            false,
            false,
            true
        ));
        assert!(!client_grab_allowed(
            serial,
            Some((serial, true)),
            true,
            true,
            true
        ));
        assert!(!client_grab_allowed(
            serial,
            Some((serial, true)),
            true,
            false,
            false
        ));
    }
}

#[cfg(test)]
mod capture_owner_tests {
    use super::*;

    #[test]
    fn generation_advances_and_wraps() {
        assert_eq!(next_generation(0), 1);
        assert_eq!(next_generation(u64::MAX), 0);
        assert!(generation_is_stale(3, 4));
        assert!(!generation_is_stale(4, 4));
    }

    #[test]
    fn managed_window_loses_relative_motion_when_keyboard_moves_away() {
        // Alt+Tab to Desktop: the game is managed, no longer keyboard owner -> no deltas.
        assert!(!relative_focus_allowed(true, false));
        // Keyboard owner keeps its feed, and unmanaged or layer surfaces are never gated.
        assert!(relative_focus_allowed(true, true));
        assert!(relative_focus_allowed(false, false));
    }

    #[test]
    fn queued_batch_is_dropped_once_its_owner_loses_relative_motion() {
        // A destroyed surface never receives its batch, whatever its focus says.
        assert!(!relative_deliverable_for(false, false, true));
        // Alt+Tab took the keyboard from a managed owner: its batch stays unsent.
        assert!(!relative_deliverable_for(true, true, false));
        // The keyboard owner still gets its batch, and unmanaged surfaces are never gated.
        assert!(relative_deliverable_for(true, true, true));
        assert!(relative_deliverable_for(true, false, false));
    }

    #[test]
    fn lock_hint_survives_only_for_the_current_keyboard_owner() {
        assert!(hint_owner_current(&7, Some(&7)));
        assert!(!hint_owner_current(&7, Some(&8)));
        assert!(!hint_owner_current(&7, None));
    }
}
