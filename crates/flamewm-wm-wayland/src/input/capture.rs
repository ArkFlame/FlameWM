//! Pointer capture: while a window holds keyboard focus and either holds an active pointer lock or
//! confine, or its client has hidden the cursor, the pointer stays inside that window's client rect.
//! Games that hide the cursor (SDL, most under `XWayland`) otherwise let it leave the window.
//!
//! Cost per pointer motion: when nothing is captured, one thread-local `Option` check. A captured
//! motion reads a cached window (id, surface, rect) and validates it in constant time: focus, the
//! model revision (any window move or resize) and the output layout. Only a mismatch rebuilds the
//! cache. The cache is also rebuilt on focus, cursor-image and constraint changes.

use std::cell::RefCell;
use std::sync::OnceLock;

use smithay::input::pointer::CursorImageStatus;
use smithay::utils::IsAlive;
use smithay::wayland::pointer_constraints::with_pointer_constraint;

use super::pointer::{capture_owner_generation, generation_is_stale};
use super::*;
use crate::model::{Mode, Rect, WindowId};

/// Output rect, layout row count and first layout row, the layout a cached capture was read under.
pub(crate) type CaptureLayout = (Rect, usize, Option<Rect>);

/// What a cached capture was read under. Matching this key means no state the rect depends on moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureKey {
    pub(crate) id: WindowId,
    pub(crate) revision: u64,
    pub(crate) layout: CaptureLayout,
}

/// The captured window, cached. `hidden` is the cursor-image answer; a constraint answer is
/// re-read on every captured motion because clients can drop a constraint without a callback.
struct Captured {
    key: CaptureKey,
    surface: WlSurface,
    rect: Rect,
    hidden: bool,
}

thread_local! {
    /// The captured window, or `None`: the common case costs one check per motion.
    static CAPTURED: RefCell<Option<Captured>> = const { RefCell::new(None) };
    /// The surface whose client hid the cursor last. A visible cursor image clears it.
    static HIDDEN_CURSOR: RefCell<Option<WlSurface>> = const { RefCell::new(None) };
    /// The hidden-cursor owner that lost the keyboard. Its pointer focus is suppressed (see
    /// `pointer_hit_suppressed`) so relative motion stops reaching it, until it holds the keyboard again.
    static RELEASED_OWNER: RefCell<Option<ReleasedOwner>> = const { RefCell::new(None) };
}

/// A hidden-cursor owner that lost the keyboard. `was_hidden` remembers whether its cursor was hidden
/// at release, so a return to the surface restores the hidden cursor and its capture.
#[derive(Clone)]
struct ReleasedOwner {
    surface: WlSurface,
    was_hidden: bool,
}

/// Whether a released owner regains its hidden cursor on return: it was hidden at release and its
/// hidden cursor still qualifies (`hidden_capture_allowed`).
pub(crate) const fn released_owner_restores_hidden(was_hidden: bool, allowed: bool) -> bool {
    was_hidden && allowed
}

/// Whether a hidden-cursor owner loses its capture: it owns the cursor and the keyboard is not on its
/// surface (show desktop, Alt+Tab to the desktop, a layer, minimise, close).
pub(crate) const fn hidden_owner_unfocused(owned: bool, keyboard_on_owner: bool) -> bool {
    owned && !keyboard_on_owner
}

/// Whether a released owner's pointer focus is suppressed: the surface lost the keyboard, so its hover
/// hit yields to the desktop and its relative motion stops.
pub(crate) const fn pointer_hit_suppressed_for(released: bool, keyboard_on: bool) -> bool {
    released && !keyboard_on
}

/// The surface that owns the hidden cursor: the pointer's surface, and only while the client asks for a
/// hidden cursor and that same surface holds the keyboard. The switcher takes input without changing
/// the seat's keyboard focus until selection, so it also suspends ownership. Pure for transition tests.
pub(crate) fn hidden_cursor_owner<T: PartialEq + Clone>(
    requested_hidden: bool,
    pointer: Option<&T>,
    keyboard: Option<&T>,
    switcher_active: bool,
) -> Option<T> {
    if switcher_active {
        return None;
    }
    match (requested_hidden, pointer, keyboard) {
        (true, Some(pointer), Some(keyboard)) if pointer == keyboard => Some(pointer.clone()),
        _ => None,
    }
}

/// Whether a hidden image from the client is shown. It is shown only while a hidden-cursor owner holds
/// it, unless the kill switch is off (then the old behaviour shows it unconditionally).
pub(crate) const fn shows_hidden_cursor(owner_present: bool, clamp: bool) -> bool {
    owner_present || !clamp
}

/// Whether an active lock or confine must end: it is active but its surface may no longer hold it.
pub(crate) const fn constraint_must_release(active: bool, allowed: bool) -> bool {
    active && !allowed
}

/// Whether a pointer constraint may be active for a surface. `managed` is `Some(focused)` for a managed
/// window, `None` for an unmanaged or layer surface. Every surface needs the keyboard, as in `KWin`
/// (`pointer_input.cpp:706-715`: constraints need the active window and its pointer surface).
pub(crate) const fn constraint_allowed_for(managed: Option<bool>, keyboard_on: bool) -> bool {
    match managed {
        None => keyboard_on,
        Some(focused) => focused && keyboard_on,
    }
}

/// Kill switch: `FLAMEWM_POINTER_CAPTURE_CLAMP=0` turns the clamp, the lock-hint warp and the warped
/// re-delivery off, restoring the behaviour from before commit 0118aaa62. Read once.
pub(crate) fn clamp_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var("FLAMEWM_POINTER_CAPTURE_CLAMP").map_or(true, |v| v != "0"))
}

/// Nearest point to `(x, y)` inside `rect`. The rect is half-open, as `Rect::contains` is: the far
/// edge is outside, and the largest f64 below it is the last point inside. Sub-pixel positions up
/// to that edge are kept, so slow motion next to the edge does not lose its fraction to rounding.
/// An empty rect has no inside, so the point is returned unchanged.
pub(crate) fn clamp_to_capture_rect(x: f64, y: f64, rect: Rect) -> (f64, f64) {
    if rect.w <= 0 || rect.h <= 0 {
        return (x, y);
    }
    let max_x = f64::from(rect.x + rect.w).next_down();
    let max_y = f64::from(rect.y + rect.h).next_down();
    (
        x.clamp(f64::from(rect.x), max_x),
        y.clamp(f64::from(rect.y), max_y),
    )
}

/// Output-space point of a surface-local point (a lock's `set_cursor_position_hint`, or a warp
/// target). `origin` is where client (0,0) lands, `stretch` the per-axis scale (`None` for 1:1) and
/// `extent` the client area in client units. The local point is clamped into that area, so an
/// out-of-range hint cannot land in a letterbox bar, a decoration or another window. The inputs
/// come from the window's canonical placement, the same mapping pointer focus uses.
pub(crate) fn placed_output_point(
    local: (f64, f64),
    origin: (f64, f64),
    stretch: Option<(f64, f64)>,
    extent: (f64, f64),
) -> (f64, f64) {
    let scale = stretch.unwrap_or((1.0, 1.0));
    let clamp_axis = |value: f64, size: f64| {
        if size > 0.0 {
            value.clamp(0.0, size.next_down())
        } else {
            value
        }
    };
    (
        origin.0 + clamp_axis(local.0, extent.0) * scale.0,
        origin.1 + clamp_axis(local.1, extent.1) * scale.1,
    )
}

/// The motion path's point under a cached capture rect. `None` (nothing captured) returns the
/// point unchanged, without any arithmetic.
pub(crate) fn capture_point(cached: Option<Rect>, x: f64, y: f64) -> (f64, f64) {
    match cached {
        Some(rect) => clamp_to_capture_rect(x, y, rect),
        None => (x, y),
    }
}

/// Capture state transition: capture applies only with the kill switch on, the captured window
/// owning the keyboard (`keyboard_owned`: the seat's focus surface is that window's surface, so a
/// layer or popup holding the keyboard releases it), and either an active lock or confine on its
/// surface or a hidden cursor the caller already judged allowed.
pub(crate) fn capture_wanted(
    enabled: bool,
    keyboard_owned: bool,
    constrained: bool,
    hidden: bool,
) -> bool {
    enabled && keyboard_owned && (constrained || hidden)
}

/// Whether the open Alt+Tab switcher turns off a pointer constraint. Every surface is blocked, layers
/// and unmanaged owners included, matching `compute_capture` which returns no capture while the
/// switcher is open. Kill switch off keeps the old behaviour.
pub(crate) const fn constraint_blocked_by_switcher(switcher_active: bool, clamp: bool) -> bool {
    switcher_active && clamp
}

/// A compositor grab always wins over client constraints, including when the optional
/// hidden-cursor clamp is disabled. The switcher retains its existing compatibility policy.
pub(crate) const fn constraint_blocked_by_interaction(
    grab_active: bool,
    switcher_active: bool,
    clamp: bool,
) -> bool {
    grab_active || constraint_blocked_by_switcher(switcher_active, clamp)
}

/// A session lock holds the pointer while it is active or any lock surface exists. No window is
/// captured then: windows behind the lock are unreachable and their pointer state must not leak.
pub(crate) fn lock_blocks_capture(session_locked: bool, lock_surface_live: bool) -> bool {
    session_locked || lock_surface_live
}

/// Whether a client's hidden cursor alone (no lock or confine) may capture the pointer. A window in
/// `Mode::Fullscreen` qualifies on any backend (native Wayland included). An X11 window whose client
/// rect covers at least 90% of its output also qualifies. Terminals, video players and password
/// fields hide the cursor inside a normal window; those are never clamped. Real constraints (lock,
/// confine) do not use this rule.
pub(crate) fn hidden_capture_allowed(
    is_x11: bool,
    fullscreen: bool,
    client: Rect,
    output: Rect,
) -> bool {
    fullscreen || (is_x11 && covers_most_of(client, output))
}

/// Whether `client` covers at least 9/10 of `output`'s area, in exact integer arithmetic.
fn covers_most_of(client: Rect, output: Rect) -> bool {
    let output_area = i64::from(output.w.max(0)) * i64::from(output.h.max(0));
    let client_area = i64::from(client.w.max(0)) * i64::from(client.h.max(0));
    output_area > 0 && client_area * 10 >= output_area * 9
}

/// Whether a cached capture still answers for the live state. Any change of focus, window geometry
/// (the model revision) or output layout makes it stale.
pub(crate) fn capture_key_matches(
    cached: CaptureKey,
    focused: Option<WindowId>,
    revision: u64,
    layout: CaptureLayout,
) -> bool {
    focused == Some(cached.id) && cached.revision == revision && cached.layout == layout
}

impl State {
    /// Whether a constraint on `surface` may be active now. Every surface needs the keyboard: a managed
    /// window must also be the focused window, and layers, popups and unmanaged surfaces need the
    /// keyboard themselves. A constraint is never active on a surface that is not the active window,
    /// as `KWin` rules (`pointer_input.cpp:706-715`).
    /// Kill switch off restores the pre-0118aaa62 rule: constraints are not focus-gated.
    pub(crate) fn constraint_focus_allowed(&self, surface: &WlSurface) -> bool {
        self.constraint_focus_allowed_for(surface, self.window_for_surface_cached(surface))
    }

    /// `constraint_focus_allowed` for a caller that already looked up the surface's managed window
    /// (`window`, from `window_for_surface_cached`), so the per-report relative path does one lookup.
    pub(crate) fn constraint_focus_allowed_for(
        &self,
        surface: &WlSurface,
        window: Option<WindowId>,
    ) -> bool {
        // Interactive move/resize belongs to the compositor, even when the client keeps
        // keyboard focus. A client lock must not prevent the grab reaching a desktop edge.
        if self.session_locked
            || constraint_blocked_by_interaction(
                self.grab.is_some(),
                self.switcher_active,
                clamp_enabled(),
            )
        {
            return false;
        }
        if !clamp_enabled() {
            return true;
        }
        // A managed window that is minimised or on another workspace shows no lock or confine. A
        // constraint it still holds after a workspace switch must not keep routing presses to it.
        if let Some(id) = window {
            let shown = self
                .model
                .get(id)
                .is_some_and(|w| !w.minimized && w.workspace == self.model.current_workspace());
            if !shown {
                return false;
            }
        }
        // The lookup answers both "is this a managed window" and "does it hold focus".
        let focused = window.map(|window| Some(window) == self.focused);
        constraint_allowed_for(focused, self.keyboard_on(surface))
    }

    /// Whether the seat's keyboard focus is exactly `surface`. A layer or popup holding the
    /// keyboard makes this false for the window underneath, which releases its capture.
    pub(crate) fn keyboard_on(&self, surface: &WlSurface) -> bool {
        self.seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.current_focus().as_ref() == Some(surface))
    }

    /// Re-derives the hidden-cursor owner from the pointer's surface and the keyboard (`hidden_cursor_owner`)
    /// and stores it. A change drops the cached capture and re-resolves the cursor image. Runs outside
    /// smithay's pointer dispatch only: it reads the seat keyboard, and callers pass the pointer focus.
    pub(crate) fn sync_hidden_cursor_owner(&mut self, pointer_focus: Option<&WlSurface>) {
        if !clamp_enabled() {
            return;
        }
        let requested = matches!(self.client_cursor_status, CursorImageStatus::Hidden);
        let keyboard = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let owner = hidden_cursor_owner(
            requested,
            pointer_focus,
            keyboard.as_ref(),
            self.switcher_active,
        );
        let changed = HIDDEN_CURSOR.with(|cell| {
            let mut cell = cell.borrow_mut();
            let changed = *cell != owner;
            *cell = owner;
            changed
        });
        if changed {
            self.clear_captured_rect();
            self.refresh_cursor_status();
        }
    }

    /// The client's cursor request as it is shown. A hidden image is shown only while a hidden-cursor
    /// owner exists (see `shows_hidden_cursor`); otherwise the desktop cursor is due.
    pub(crate) fn displayed_client_cursor(&self) -> CursorImageStatus {
        if self.grab.is_some() {
            return CursorImageStatus::default_named();
        }
        let owner_present =
            !self.switcher_active && HIDDEN_CURSOR.with(|cell| cell.borrow().is_some());
        match &self.client_cursor_status {
            CursorImageStatus::Hidden if !shows_hidden_cursor(owner_present, clamp_enabled()) => {
                CursorImageStatus::default_named()
            }
            other => other.clone(),
        }
    }

    /// Releases the pointer focus surface's lock or confine when it is active but no longer allowed:
    /// keyboard focus moved, the switcher opened, or a lock started. It only releases. Activation stays
    /// with the motion sync, which also checks the region.
    pub(crate) fn release_unwanted_pointer_constraint(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(surface) = pointer.current_focus() else {
            return;
        };
        let active = self.constraint_active_on(&surface);
        if constraint_must_release(active, self.constraint_focus_allowed(&surface)) {
            self.release_constraint(&surface, &pointer);
        }
    }

    /// Whether a hidden cursor may capture the window `id` now: fullscreen on any backend, or X11
    /// with near-full output coverage (see `hidden_capture_allowed`).
    fn hidden_capture_ok(&self, id: WindowId) -> bool {
        let Some(window) = self.model.get(id) else {
            return false;
        };
        hidden_capture_allowed(
            self.x11_window(id).is_some(),
            matches!(window.mode, Mode::Fullscreen),
            window.rect,
            self.output_rect_of(id),
        )
    }

    /// Releases the hidden-cursor owner `id` once its hidden cursor no longer qualifies to capture
    /// (it left fullscreen, or lost its near-full output coverage). The owner's cursor goes back to the
    /// desktop cursor; an owner that still qualifies keeps its hidden cursor and its capture.
    pub(crate) fn drop_hidden_cursor_if_not_allowed(&mut self, id: WindowId) {
        self.drop_dead_hidden_cursor();
        let Some(surface) = self.window_wl_surface(id) else {
            return;
        };
        let owned = HIDDEN_CURSOR.with(|cell| cell.borrow().as_ref() == Some(&surface));
        if !hidden_owner_released(owned, self.hidden_capture_ok(id)) {
            return;
        }
        HIDDEN_CURSOR.with(|cell| *cell.borrow_mut() = None);
        self.client_cursor_status = CursorImageStatus::default_named();
        self.refresh_cursor_status();
    }

    /// Drops the hidden-cursor owner and the released owner when their surface died (on resume, or at
    /// the next owner access). The desktop cursor is restored; a live owner keeps its hidden cursor and capture.
    pub(crate) fn drop_dead_hidden_cursor(&mut self) {
        // A released owner whose client died has no return to make: forget its record too.
        RELEASED_OWNER.with(|cell| {
            let mut released = cell.borrow_mut();
            if released
                .as_ref()
                .is_some_and(|owner| !owner.surface.alive())
            {
                *released = None;
            }
        });
        let dead = HIDDEN_CURSOR.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|surface| !surface.alive())
        });
        if !dead {
            return;
        }
        HIDDEN_CURSOR.with(|cell| *cell.borrow_mut() = None);
        self.client_cursor_status = CursorImageStatus::default_named();
        self.refresh_cursor_status();
    }

    /// Drops only the cached capture rect (VT pause): the hidden owner and released owner stay recorded.
    pub(crate) fn clear_captured_rect(&mut self) {
        CAPTURED.with(|cell| *cell.borrow_mut() = None);
    }

    /// Forgets the captured window and the hidden-cursor owner. Called when a session lock starts,
    /// so no pre-lock capture or cursor ownership survives behind the lock screen.
    pub(crate) fn clear_pointer_capture(&mut self) {
        CAPTURED.with(|cell| *cell.borrow_mut() = None);
        HIDDEN_CURSOR.with(|cell| *cell.borrow_mut() = None);
        RELEASED_OWNER.with(|cell| *cell.borrow_mut() = None);
        // The lock cancels an open switcher (`cancel_switcher` has no State), so its flag ends here too.
        self.switcher_active = false;
    }

    /// Ends the capture of a hidden-cursor owner that no longer holds the keyboard. Its constraint is
    /// released, its hidden cursor is dropped (desktop cursor restored) and its surface is recorded so
    /// `pointer_hit_suppressed` stops its hover from taking relative motion. Keyboard focus returning to
    /// the surface clears the record; the game re-captures when it sends a hidden cursor image again.
    pub(crate) fn release_unfocused_capture_owner(&mut self) {
        self.drop_dead_hidden_cursor();
        let keyboard_on = |this: &Self, surface: &WlSurface| this.keyboard_on(surface);
        let owner = HIDDEN_CURSOR.with(|cell| cell.borrow().clone());
        if let Some(owner) =
            owner.filter(|owner| hidden_owner_unfocused(true, keyboard_on(self, owner)))
        {
            let was_hidden = matches!(self.client_cursor_status, CursorImageStatus::Hidden);
            if let Some(pointer) = self.seat.get_pointer() {
                self.release_constraint(&owner, &pointer);
            }
            HIDDEN_CURSOR.with(|cell| *cell.borrow_mut() = None);
            RELEASED_OWNER.with(|cell| {
                *cell.borrow_mut() = Some(ReleasedOwner {
                    surface: owner,
                    was_hidden,
                });
            });
            if was_hidden {
                self.client_cursor_status = CursorImageStatus::default_named();
                self.refresh_cursor_status();
            }
        }
        let back = RELEASED_OWNER
            .with(|cell| cell.borrow().clone())
            .filter(|released| keyboard_on(self, &released.surface));
        if let Some(back) = back {
            RELEASED_OWNER.with(|cell| *cell.borrow_mut() = None);
            let id = self.window_for_surface(&back.surface);
            let allowed = id.is_some_and(|id| self.hidden_capture_ok(id));
            if released_owner_restores_hidden(back.was_hidden, allowed) {
                // The game kept its hidden cursor while away. The request comes back, and the owner is
                // re-derived: it returns only if the pointer is on the game as well as the keyboard.
                self.client_cursor_status = CursorImageStatus::Hidden;
                let pointer_focus = self
                    .seat
                    .get_pointer()
                    .and_then(|pointer| pointer.current_focus());
                self.sync_hidden_cursor_owner(pointer_focus.as_ref());
                self.refresh_cursor_status();
            }
        }
    }

    /// Whether the window's hover hit must yield to the desktop: its surface is the released owner and
    /// no longer holds the keyboard. Read by the managed-window pointer hit (`pointer_target`).
    pub(crate) fn pointer_hit_suppressed(&self, surface: &WlSurface) -> bool {
        let released = RELEASED_OWNER.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|released| &released.surface == surface)
        });
        pointer_hit_suppressed_for(released, self.keyboard_on(surface))
    }

    fn capture_layout(&self) -> CaptureLayout {
        (
            self.output_rect(),
            self.pointer_layout.len(),
            self.pointer_layout.first().copied(),
        )
    }

    fn constraint_active_on(&self, surface: &WlSurface) -> bool {
        self.seat.get_pointer().is_some_and(|pointer| {
            with_pointer_constraint(surface, &pointer, |c| c.is_some_and(|c| c.is_active()))
        })
    }

    fn compute_capture(&self) -> Option<Captured> {
        let locked = lock_blocks_capture(self.session_locked, self.lock_surface().is_some());
        if self.switcher_active || self.grab.is_some() || locked {
            return None;
        }
        let id = self.focused?;
        let surface = self.window_wl_surface(id)?;
        let owns_cursor = HIDDEN_CURSOR.with(|cell| cell.borrow().as_ref() == Some(&surface));
        let hidden = owns_cursor && self.hidden_capture_ok(id);
        let constrained = self.constraint_active_on(&surface);
        let keyboard_owned = self.keyboard_on(&surface);
        if !capture_wanted(clamp_enabled(), keyboard_owned, constrained, hidden) {
            return None;
        }
        let rect = self.model.get(id)?.rect;
        Some(Captured {
            key: CaptureKey {
                id,
                revision: self.model.revision(),
                layout: self.capture_layout(),
            },
            surface,
            rect,
            hidden,
        })
    }

    /// Reads the capture policy from the live state and stores it. Runs on focus, cursor-image and
    /// constraint changes, and when a cached capture is found stale. Returns the captured rect.
    pub(crate) fn refresh_capture(&self) -> Option<Rect> {
        let captured = self.compute_capture();
        let rect = captured.as_ref().map(|cap| cap.rect);
        CAPTURED.with(|cell| *cell.borrow_mut() = captured);
        rect
    }

    /// Whether the focused window owns a capture right now. Same truth as `refresh_capture().is_some()`
    /// but read-only: it never writes the `CAPTURED` cache, so key-path callers (Alt+Return) stay pure.
    pub(crate) fn is_capturing(&self) -> bool {
        self.compute_capture().is_some()
    }

    /// The captured rect from the cache. A cache whose key or constraint no longer matches is rebuilt.
    fn capture_rect_cached(&self) -> Option<Rect> {
        let fresh = CAPTURED.with(|cell| {
            let cache = cell.borrow();
            let cap = cache.as_ref()?;
            let valid = capture_key_matches(
                cap.key,
                self.focused,
                self.model.revision(),
                self.capture_layout(),
            ) && self.keyboard_on(&cap.surface)
                && (cap.hidden || self.constraint_active_on(&cap.surface));
            Some(valid.then_some(cap.rect))
        });
        match fresh {
            Some(Some(rect)) => Some(rect),
            _ => self.refresh_capture(),
        }
    }

    /// The point the motion path uses. Nothing captured: one thread-local check, point unchanged.
    pub(crate) fn capture_clamped(&self, location: Point<f64, Logical>) -> Point<f64, Logical> {
        // A cached capture can predate the grab. Never clamp compositor drag motion.
        if self.grab.is_some() {
            return location;
        }
        if CAPTURED.with(|cell| cell.borrow().is_none()) {
            return location;
        }
        let (x, y) = capture_point(self.capture_rect_cached(), location.x, location.y);
        Point::from((x, y))
    }

    /// The client's cursor image arrived. A hidden image makes the pointer-focused client the owner
    /// of a captured cursor; a visible image (named or surface) releases it.
    pub(crate) fn on_client_cursor_image(&mut self) {
        if !clamp_enabled() {
            return;
        }
        // This runs from `SeatHandler::cursor_image`, which smithay also calls from inside
        // `PointerHandle::motion` (focus change, client exit) while the pointer's inner mutex is
        // held. Touching the pointer here (`current_focus`, `apply_pointer_capture`) re-locks that
        // mutex on the same thread and freezes the compositor. Only the request is recorded; the
        // owner is resolved from the live pointer focus in `drain_capture_resync`, which runs on
        // the next loop turn, so it never reads a stale copy of the focus.
        self.capture_resync_pending = Some(capture_owner_generation());
        self.request_cursor_paint();
    }

    /// Runs the capture re-sync that `on_client_cursor_image` deferred, outside smithay's pointer
    /// dispatch. True when it ran and the caller owes a paint. A request queued under an earlier
    /// capture-owner generation is dropped, except for a hidden cursor, which is re-stamped so the
    /// next turn re-adopts it. A fresh cursor image after the return to the game also re-arms the sync.
    pub(crate) fn drain_capture_resync(&mut self) -> bool {
        // Escape closes the switcher through `cancel_open_switcher`, which has no State. Its close is
        // seen here, on the next turn, and the owner transition restores the capture.
        let switcher_changed = self.sync_switcher_active();
        let Some(stamp) = self.capture_resync_pending.take() else {
            return switcher_changed;
        };
        let current = capture_owner_generation();
        if !resync_applies(stamp, current) {
            // The owner changed while the request waited. A hidden cursor still owes a capture, so
            // re-stamp it under the current generation and let the next loop turn apply it.
            let hidden = matches!(self.client_cursor_status, CursorImageStatus::Hidden);
            self.capture_resync_pending = stale_resync_restamp(hidden, current);
            return false;
        }
        let was_owned = HIDDEN_CURSOR.with(|cell| cell.borrow().is_some());
        let pointer_focus = self
            .seat
            .get_pointer()
            .and_then(|pointer| pointer.current_focus());
        self.sync_hidden_cursor_owner(pointer_focus.as_ref());
        let owned = HIDDEN_CURSOR.with(|cell| cell.borrow().is_some());
        if owned || was_owned {
            self.apply_pointer_capture();
        }
        true
    }

    /// Brings `switcher_active` in line with the Service's switcher, and runs the owner transition when
    /// it changed. True when it changed, so the caller repaints. Cheap when nothing changed: one flag
    /// read and one borrow of the switcher slot.
    fn sync_switcher_active(&mut self) -> bool {
        let open = self
            .control
            .as_ref()
            .is_some_and(|service| service.switcher_open());
        if open == self.switcher_active {
            return false;
        }
        // Motion collected for the game is sent while the game still holds the pointer. The batch
        // ends here, before the switcher's routing starts, so no stray delta follows the open.
        if open {
            self.flush_relative_motion();
        }
        self.switcher_active = open;
        self.capture_owner_transition();
        true
    }

    /// Starts or re-syncs a capture at once: a pointer outside the captured rect is warped to its
    /// nearest inside point, then constraint sync runs for the pointer's current surface.
    pub(crate) fn apply_pointer_capture(&mut self) {
        self.apply_pointer_capture_policy(true);
    }

    /// `apply_pointer_capture` with the clamp chosen by the caller. Focus-change callers pass `false`:
    /// a returning game keeps the cursor where it is, not pulled to the window edge. Region and
    /// drain callers keep the clamp.
    pub(crate) fn apply_pointer_capture_policy(&mut self, clamp: bool) {
        if !clamp_enabled() {
            return;
        }
        if let Some(rect) = self.refresh_capture() {
            let inside = if clamp {
                let (x, y) = clamp_to_capture_rect(self.pointer.x, self.pointer.y, rect);
                Point::from((x, y))
            } else {
                self.pointer
            };
            if inside != self.pointer {
                self.pointer = inside;
                self.raw_pointer = inside;
                self.pointer_hit = None;
                self.request_cursor_paint();
            }
        }
        // A re-capture starts relative motion from the cursor, not from drift a lock left behind.
        self.raw_pointer = self.pointer;
        let location = self.pointer;
        let target = self.pointer_target(location);
        self.pointer_hit = target.managed_hit;
        self.update_pointer_target(location, target, monotonic_msec());
    }

    /// Keyboard focus moved away from `previous`. The old window's lock or confine is released now,
    /// the pointer is re-synced to the new focus, and a captured new focus takes effect at once.
    /// The hidden-cursor owner is kept: it captures only while its own window is focused, so focus
    /// returning to that window captures again without a new cursor request.
    pub(crate) fn on_keyboard_focus_changed(&mut self, previous: Option<WindowId>) {
        // Motion collected before the keyboard moved is sent before the lock it may belong to ends.
        self.flush_relative_motion();
        if !clamp_enabled() {
            return;
        }
        // Keyboard focus left the owner (desktop, layer, minimise): end its capture before re-sync.
        self.release_unfocused_capture_owner();
        if let Some(pointer) = self.seat.get_pointer() {
            let previous_surface = previous.and_then(|id| self.window_wl_surface(id));
            if let Some(surface) = choose_release_surface(previous_surface, pointer.current_focus())
            {
                self.release_constraint(&surface, &pointer);
            }
        }
        // Re-syncs the pointer target, which runs `sync_pointer_constraints` for the pointer's surface.
        // Focus change: no clamp, so a returning game keeps its cursor position.
        self.apply_pointer_capture_policy(false);
    }

    /// The one keyboard-focus path for every caller that moves focus (layers, popups, X11). When the
    /// keyboard actually changes surface, the window it left releases its lock or confine through
    /// `on_keyboard_focus_changed`. A same-surface call only re-sets focus and never releases.
    pub(crate) fn set_keyboard_focus_released(
        &mut self,
        surface: Option<WlSurface>,
        serial: smithay::utils::Serial,
    ) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let changed = keyboard.current_focus() != surface;
        let previous = self.focused;
        keyboard.set_focus(self, surface, serial);
        if changed {
            self.on_keyboard_focus_changed(previous);
            // A layer or popup taking or returning the keyboard moves the Docks over or under a
            // fullscreen game (`scene::cover_active_on`); X stacking must follow the drawn order.
            self.sync_xwayland_stacking();
        }
    }

    /// Releases the pointer's active lock or confine when the seat pauses. Runs before
    /// `clear_pointer_capture` so the constraint is deactivated while its surface is still known.
    pub(crate) fn release_pointer_constraint_for_pause(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // The seat is no longer ours: drop the pending relative batch instead of sending it through
        // `release_constraint`'s flush. Its age timer fires as a no-op, as after a flush.
        let _ = self.relative_motion.take();
        if let Some(surface) = pointer.current_focus() {
            self.release_constraint(&surface, &pointer);
        }
    }
}

/// The surface whose constraint a keyboard change releases: the old window's surface when it still
/// resolves, otherwise the pointer's current focus. The pointer focus is a safe fallback because a
/// release of an inactive constraint is a no-op.
pub(crate) fn choose_release_surface<T>(
    previous: Option<T>,
    pointer_focus: Option<T>,
) -> Option<T> {
    previous.or(pointer_focus)
}

/// Whether a deferred capture re-sync queued under `stamp` may still run under `current`. Pure so the
/// owner-generation rule is testable; a stale stamp is dropped, never re-applied.
pub(crate) const fn resync_applies(stamp: u64, current: u64) -> bool {
    !generation_is_stale(stamp, current)
}

/// Replacement for a stale re-sync request. A hidden cursor (a game that hid it once and never
/// resends the image) gets re-stamped under `current` so it regains capture on return; any other
/// status has nothing owed and drops the request.
pub(crate) const fn stale_resync_restamp(hidden: bool, current: u64) -> Option<u64> {
    if hidden { Some(current) } else { None }
}

/// Whether the hidden-cursor owner must be released: it owns the hidden cursor and no longer
/// qualifies under `hidden_capture_allowed`. An owner that still qualifies keeps its cursor.
pub(crate) const fn hidden_owner_released(owned: bool, allowed: bool) -> bool {
    owned && !allowed
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect::new(100, 50, 640, 480);

    #[test]
    fn hidden_owner_is_released_only_when_owned_and_no_longer_allowed() {
        assert!(hidden_owner_released(true, false));
        assert!(
            !hidden_owner_released(true, true),
            "still fullscreen keeps its cursor"
        );
        assert!(
            !hidden_owner_released(false, false),
            "not the owner: nothing to release"
        );
        assert!(!hidden_owner_released(false, true));
    }

    #[test]
    fn hidden_owner_loses_capture_when_keyboard_leaves_it() {
        assert!(
            hidden_owner_unfocused(true, false),
            "desktop/layer took the keyboard"
        );
        assert!(
            !hidden_owner_unfocused(true, true),
            "owner still focused keeps capture"
        );
        assert!(
            !hidden_owner_unfocused(false, false),
            "no owner: nothing to release"
        );
    }

    #[test]
    fn released_owner_hit_yields_until_it_regains_the_keyboard() {
        assert!(pointer_hit_suppressed_for(true, false));
        assert!(!pointer_hit_suppressed_for(true, true));
        assert!(
            !pointer_hit_suppressed_for(false, false),
            "never-owner hover is untouched"
        );
    }

    #[test]
    fn interactive_grab_blocks_constraints_until_it_ends() {
        for clamp in [false, true] {
            for switcher in [false, true] {
                assert!(constraint_blocked_by_interaction(true, switcher, clamp));
                assert_eq!(
                    constraint_blocked_by_interaction(false, switcher, clamp),
                    constraint_blocked_by_switcher(switcher, clamp),
                );
            }
        }
        assert!(!constraint_blocked_by_interaction(false, false, true));
        assert!(!constraint_blocked_by_interaction(false, false, false));
    }

    #[test]
    fn switcher_blocks_every_constraint_while_clamp_is_on() {
        assert!(
            constraint_blocked_by_switcher(true, true),
            "managed, layer and unmanaged owners"
        );
        assert!(
            !constraint_blocked_by_switcher(false, true),
            "no switcher open"
        );
        assert!(
            !constraint_blocked_by_switcher(true, false),
            "kill switch off: old behaviour"
        );
    }

    #[test]
    fn a_hidden_owner_returning_regains_its_cursor_only_if_it_was_hidden_and_still_qualifies() {
        assert!(released_owner_restores_hidden(true, true));
        assert!(
            !released_owner_restores_hidden(false, true),
            "visible cursor at release: nothing to restore"
        );
        assert!(
            !released_owner_restores_hidden(true, false),
            "left fullscreen while away: desktop cursor"
        );
    }

    #[test]
    fn resync_queued_under_the_current_owner_applies() {
        assert!(resync_applies(7, 7));
    }

    #[test]
    fn resync_queued_before_an_owner_transition_is_dropped() {
        // Game owns capture at 5, Alt+Tab to Desktop (6), back to the game (7): the old request dies.
        assert!(!resync_applies(5, 6));
        assert!(!resync_applies(5, 7));
        assert!(
            !resync_applies(u64::MAX, 0),
            "wrap still counts as a change"
        );
    }

    #[test]
    fn a_stale_request_from_a_hidden_cursor_is_restamped_and_then_applies() {
        // Game hid its cursor at 5, Alt+Tab to Desktop (6) dropped the old stamp. Back in the game
        // at 7 with the cursor still hidden: the restamp is 7, so the next turn applies it.
        assert!(!resync_applies(5, 7));
        let restamped = stale_resync_restamp(true, 7);
        assert_eq!(restamped, Some(7));
        assert!(resync_applies(restamped.expect("restamp"), 7));
    }

    #[test]
    fn a_stale_request_from_a_visible_cursor_is_dropped() {
        assert_eq!(stale_resync_restamp(false, 7), None);
    }

    #[test]
    fn a_fresh_request_after_the_return_to_the_game_resumes_capture() {
        // Returning to the game bumps to 7; a cursor image queued there is stamped 7 and applies.
        let returned = 7;
        assert!(resync_applies(returned, returned));
    }

    /// `on_client_cursor_image` runs from `SeatHandler::cursor_image`, which smithay calls inside
    /// `PointerHandle::motion` with the pointer's inner mutex held. Asking the pointer for
    /// anything there re-locks that mutex on the same thread: the compositor freezes in
    /// `futex_do_wait` (seen on the Coradir when a game that hid the cursor exited). The body must
    /// stay free of pointer access; the re-sync is deferred to `drain_capture_resync`.
    #[test]
    fn the_cursor_image_callback_never_touches_the_pointer() {
        let source = include_str!("capture.rs");
        let start = source
            .find("pub(crate) fn on_client_cursor_image")
            .expect("callback present");
        let end = source[start..]
            .find("pub(crate) fn drain_capture_resync")
            .expect("drain present")
            + start;
        let body = &source[start..end];
        for forbidden in ["current_focus(", "apply_pointer_capture(", "get_pointer("] {
            let code: String = body
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                !code.contains(forbidden),
                "on_client_cursor_image must not call {forbidden}"
            );
        }
    }

    #[test]
    fn release_goes_to_the_previous_window_then_falls_back_to_pointer_focus() {
        // The old window still resolves: its surface is released, whatever the pointer hovers.
        assert_eq!(choose_release_surface(Some(1), Some(2)), Some(1));
        // The old window no longer resolves (destroyed): the pointer's surface is released instead.
        assert_eq!(choose_release_surface(None, Some(2)), Some(2));
        assert_eq!(choose_release_surface::<u8>(None, None), None);
    }

    fn layout() -> CaptureLayout {
        let out = Rect::new(0, 0, 1920, 1080);
        (out, 1, Some(out))
    }

    fn key(id: WindowId, revision: u64) -> CaptureKey {
        CaptureKey {
            id,
            revision,
            layout: layout(),
        }
    }

    #[test]
    fn point_inside_the_rect_is_untouched() {
        assert_eq!(clamp_to_capture_rect(300.5, 200.25, RECT), (300.5, 200.25));
    }

    #[test]
    fn point_outside_is_pulled_to_the_last_point_inside_the_far_edges() {
        let right = 740.0_f64.next_down();
        let bottom = 530.0_f64.next_down();
        assert_eq!(clamp_to_capture_rect(-10.0, 9000.0, RECT), (100.0, bottom));
        assert_eq!(clamp_to_capture_rect(5000.0, 0.0, RECT), (right, 50.0));
        assert!(right < 740.0 && bottom < 530.0, "the far edge is outside");
    }

    #[test]
    fn fraction_just_inside_the_far_edge_survives_the_clamp() {
        // 738.9 + a 0.3 step lands at 739.2: still inside, so no rounding drift per event.
        assert_eq!(clamp_to_capture_rect(739.2, 100.5, RECT), (739.2, 100.5));
    }

    #[test]
    fn hint_maps_from_the_client_origin_under_a_titlebar() {
        // The frame starts at y=20 with a 30px titlebar, so the surface (client area) starts at y=50.
        // A hint at surface (0,0) must land on the client origin, not the frame origin.
        let origin = (100.0, 50.0);
        assert_eq!(
            placed_output_point((0.0, 0.0), origin, None, (640.0, 480.0)),
            (100.0, 50.0)
        );
        assert_eq!(
            placed_output_point((10.5, 20.25), origin, None, (640.0, 480.0)),
            (110.5, 70.25)
        );
    }

    #[test]
    fn stretched_hint_scales_to_the_output_rect() {
        // An 800x600 game filling a 1366x768 output at the origin: the centre hint is the centre.
        let stretch = crate::fullscreen_stretch::stretch((800, 600), (1366, 768));
        let (x, y) = placed_output_point((400.0, 300.0), (0.0, 0.0), stretch, (800.0, 600.0));
        assert!(
            (x - 683.0).abs() < 1e-9 && (y - 384.0).abs() < 1e-9,
            "got {x},{y}"
        );
    }

    #[test]
    fn stretched_hint_under_a_titlebar_offset_keeps_the_client_origin() {
        // Client area at (10,40), 1000x750, showing an 800x600 surface: scale 1.25 on both axes.
        let stretch = crate::fullscreen_stretch::stretch((800, 600), (1000, 750));
        assert_eq!(
            placed_output_point((400.0, 300.0), (10.0, 40.0), stretch, (800.0, 600.0)),
            (10.0 + 500.0, 40.0 + 375.0)
        );
    }

    #[test]
    fn centred_fit_hint_uses_the_placement_origin_not_the_window_rect() {
        // An 800x600 client fitted (letterboxed) into a 1366x768 output: scale 1.28, origin centred at
        // x=171. A hint at the client centre must land on the centre of the picture, not at the rect's
        // left edge, which is where a rect-based mapping put it.
        let stretch = crate::fullscreen_stretch::stretch((800, 600), (1024, 768));
        let (x, y) = placed_output_point((400.0, 300.0), (171.0, 0.0), stretch, (800.0, 600.0));
        assert!(
            (x - 683.0).abs() < 1e-9 && (y - 384.0).abs() < 1e-9,
            "got {x},{y}"
        );
    }

    #[test]
    fn out_of_range_hint_is_clamped_into_the_client_area() {
        let (x, y) = placed_output_point((-5.0, 9999.0), (10.0, 40.0), None, (1000.0, 750.0));
        assert_eq!(x, 10.0);
        assert!((y - 790.0).abs() < 1e-9, "got {y}");
    }

    #[test]
    fn empty_rect_leaves_the_point_alone() {
        assert_eq!(
            clamp_to_capture_rect(3.0, 4.0, Rect::new(0, 0, 0, 10)),
            (3.0, 4.0)
        );
    }

    #[test]
    fn capture_needs_kill_switch_focus_and_a_cursor_or_constraint() {
        assert!(capture_wanted(true, true, true, false));
        assert!(capture_wanted(true, true, false, true));
        assert!(!capture_wanted(true, true, false, false));
        assert!(!capture_wanted(false, true, true, true), "kill switch off");
        assert!(
            !capture_wanted(true, false, true, true),
            "no focused window"
        );
    }

    #[test]
    fn a_session_lock_or_its_surface_blocks_every_capture() {
        assert!(lock_blocks_capture(true, false), "locked session");
        assert!(lock_blocks_capture(false, true), "lock surface exists");
        assert!(lock_blocks_capture(true, true));
        assert!(!lock_blocks_capture(false, false));
    }

    #[test]
    fn keyboard_held_elsewhere_releases_a_constraint_capture() {
        // A layer or popup holding the keyboard means the window is not keyboard-owned: no capture,
        // even with an active lock on its surface.
        assert!(
            !capture_wanted(true, false, true, false),
            "lock, keyboard on a layer"
        );
        assert!(
            !capture_wanted(true, false, false, true),
            "hidden cursor, keyboard on a popup"
        );
        assert!(capture_wanted(true, true, true, false));
    }

    #[test]
    fn hidden_cursor_alone_needs_fullscreen_or_x11_near_full_coverage() {
        let out = Rect::new(0, 0, 1920, 1080);
        // Fullscreen X11 window: captured.
        assert!(hidden_capture_allowed(
            true,
            true,
            Rect::new(0, 0, 800, 600),
            out
        ));
        // X11 covering 1920x1000 of 1920x1080 (92.6%): captured.
        assert!(hidden_capture_allowed(
            true,
            false,
            Rect::new(0, 0, 1920, 1000),
            out
        ));
        // Exactly 90% boundary is included: 1920x972 = 90%.
        assert!(hidden_capture_allowed(
            true,
            false,
            Rect::new(0, 0, 1920, 972),
            out
        ));
        // Just under 90% (1920x971): a normal window, not captured.
        assert!(!hidden_capture_allowed(
            true,
            false,
            Rect::new(0, 0, 1920, 971),
            out
        ));
        // A normal terminal or video window: never captured by a hidden cursor.
        assert!(!hidden_capture_allowed(
            true,
            false,
            Rect::new(100, 100, 900, 600),
            out
        ));
        // Native Wayland fullscreen qualifies on the hidden cursor alone (returning game regains it).
        assert!(hidden_capture_allowed(false, true, out, out));
        // Native Wayland windowed, even covering the whole output, never qualifies (no fullscreen).
        assert!(!hidden_capture_allowed(false, false, out, out));
        // Native Wayland windowed video player hiding its cursor stays unclamped.
        assert!(!hidden_capture_allowed(
            false,
            false,
            Rect::new(0, 0, 1920, 1000),
            out
        ));
        // Native Wayland fullscreen with a small client rect still qualifies (mode decides).
        assert!(hidden_capture_allowed(
            false,
            true,
            Rect::new(100, 100, 400, 300),
            out
        ));
        // Degenerate output cannot be covered.
        assert!(!hidden_capture_allowed(
            true,
            false,
            out,
            Rect::new(0, 0, 0, 0)
        ));
    }

    #[test]
    fn inactive_fast_path_returns_the_point_unchanged() {
        // Nothing cached: the motion point passes through untouched, even far outside any output.
        assert_eq!(capture_point(None, -5000.5, 9e6), (-5000.5, 9e6));
        assert_eq!(capture_point(None, 1.0, 2.0), (1.0, 2.0));
    }

    #[test]
    fn cached_capture_clamps_the_motion_point() {
        assert_eq!(capture_point(Some(RECT), -1.0, -1.0), (100.0, 50.0));
    }

    #[test]
    fn cache_holds_while_focus_revision_and_layout_are_unchanged() {
        let cached = key(7, 3);
        assert!(capture_key_matches(cached, Some(7), 3, layout()));
    }

    #[test]
    fn cache_drops_when_focus_moves_or_nothing_is_focused() {
        let cached = key(7, 3);
        assert!(
            !capture_key_matches(cached, Some(8), 3, layout()),
            "focus moved"
        );
        assert!(!capture_key_matches(cached, None, 3, layout()), "no focus");
    }

    #[test]
    fn cache_drops_when_the_window_moves_or_resizes() {
        let cached = key(7, 3);
        assert!(
            !capture_key_matches(cached, Some(7), 4, layout()),
            "revision bumped"
        );
    }

    #[test]
    fn cache_drops_when_the_output_layout_changes() {
        let cached = key(7, 3);
        let small = Rect::new(0, 0, 1280, 720);
        assert!(
            !capture_key_matches(cached, Some(7), 3, (small, 1, Some(small))),
            "output changed"
        );
        assert!(
            !capture_key_matches(
                cached,
                Some(7),
                3,
                (
                    Rect::new(0, 0, 1920, 1080),
                    2,
                    Some(Rect::new(0, 0, 1920, 1080))
                )
            ),
            "layout row count changed"
        );
    }

    #[test]
    fn desktop_focus_releases_the_owner_and_motion_cannot_regrab_it() {
        // release_unfocused_capture_owner: the hidden-cursor owner lost the keyboard to the Desktop.
        assert!(hidden_owner_unfocused(true, false));
        // pointer_hit_suppressed: its hover yields to the desktop instead of taking relative motion.
        assert!(pointer_hit_suppressed_for(true, false));
        // A motion event cannot rebuild the capture while the keyboard is elsewhere, even with a
        // live constraint and a hidden cursor on the surface.
        assert!(!capture_wanted(true, false, true, true));
    }

    #[test]
    fn return_to_the_game_allows_a_single_reacquisition() {
        // Keyboard back on the owner: suppression lifts and it is not released again.
        assert!(!pointer_hit_suppressed_for(true, true));
        assert!(!hidden_owner_unfocused(true, true));
        // The still-hidden cursor captures again.
        assert!(capture_wanted(true, true, false, true));
        // The deferred re-sync queued before the Desktop trip is dropped; the hidden cursor is
        // restamped exactly once under the returned generation, and a visible cursor re-arms none.
        assert!(!resync_applies(5, 7));
        assert_eq!(stale_resync_restamp(true, 7), Some(7));
        assert!(resync_applies(7, 7));
        assert_eq!(stale_resync_restamp(false, 7), None);
    }

    #[test]
    fn closing_the_owner_while_captured_clears_it() {
        // A closed window cannot hold the keyboard: the owner is released and no longer allowed.
        assert!(hidden_owner_unfocused(true, false));
        assert!(hidden_owner_released(true, false));
        // The release targets the old surface even when the pointer has no focus left...
        assert_eq!(choose_release_surface::<u8>(Some(1), None), Some(1));
        // ...and falls back to pointer focus when the closed window no longer resolves.
        assert_eq!(choose_release_surface::<u8>(None, Some(2)), Some(2));
        // Once cleared, nothing is owned any more.
        assert!(!hidden_owner_unfocused(false, false));
    }

    #[test]
    fn repeated_release_of_the_same_owner_is_idempotent() {
        // First call: owned and unfocused, so it releases.
        assert!(hidden_owner_unfocused(true, false));
        // Second call: the owner was cleared, so nothing is released a second time.
        assert!(!hidden_owner_unfocused(false, false));
        assert!(!hidden_owner_released(false, false));
        // The released record is unchanged by the repeat: suppression holds until return.
        assert!(pointer_hit_suppressed_for(true, false));
        assert!(!pointer_hit_suppressed_for(true, true));
    }

    /// Surface ids for the transition tests: a game, a desktop, a layer.
    const GAME: u8 = 1;
    const DESKTOP: u8 = 2;
    const LAYER: u8 = 3;

    /// `hidden_cursor_owner` with plain ids: `pointer` and `keyboard` are the surfaces under each focus.
    fn owner(requested: bool, pointer: Option<u8>, keyboard: Option<u8>) -> Option<u8> {
        hidden_cursor_owner(requested, pointer.as_ref(), keyboard.as_ref(), false)
    }

    #[test]
    fn hidden_cursor_needs_the_pointer_and_the_keyboard_on_the_same_surface() {
        assert_eq!(owner(true, Some(GAME), Some(GAME)), Some(GAME));
        assert_eq!(
            owner(true, Some(GAME), Some(DESKTOP)),
            None,
            "game unfocused"
        );
        assert_eq!(owner(true, Some(GAME), None), None, "no keyboard focus");
        assert_eq!(
            owner(true, None, Some(GAME)),
            None,
            "pointer off every surface"
        );
        assert_eq!(
            owner(false, Some(GAME), Some(GAME)),
            None,
            "no hidden request"
        );
    }

    #[test]
    fn unfocused_game_that_hides_again_never_owns_the_cursor() {
        // Keyboard moved to a layer while the game kept the pointer. The game re-sends its hidden image
        // on every frame: the owner stays empty, so the desktop cursor is shown.
        assert_eq!(owner(true, Some(GAME), Some(LAYER)), None);
    }

    #[test]
    fn switcher_suspends_hidden_cursor_even_when_game_retains_seat_focus() {
        // Alt+Tab keeps the game's keyboard focus until selection. Repeated hidden requests while
        // the switcher is open must not hide the desktop cursor. Closing it restores ownership.
        assert_eq!(
            hidden_cursor_owner(true, Some(&GAME), Some(&GAME), true),
            None
        );
        assert_eq!(
            hidden_cursor_owner(true, Some(&GAME), Some(&GAME), false),
            Some(GAME)
        );
    }

    #[test]
    fn leaving_the_game_drops_the_owner_and_returning_restores_it() {
        // Owned while the game has both pointer and keyboard.
        assert_eq!(owner(true, Some(GAME), Some(GAME)), Some(GAME));
        // Pointer moves to the desktop, keyboard still on the game: no owner, desktop cursor.
        assert_eq!(owner(true, Some(DESKTOP), Some(GAME)), None);
        // Pointer returns to the game: owned again without a new request.
        assert_eq!(owner(true, Some(GAME), Some(GAME)), Some(GAME));
    }

    #[test]
    fn keyboard_focus_moving_to_the_desktop_releases_the_owner() {
        assert_eq!(owner(true, Some(GAME), Some(GAME)), Some(GAME));
        // Desktop takes the keyboard while the pointer stays over the game: released.
        assert_eq!(owner(true, Some(GAME), None), None);
        // Keyboard returns to the game: the owner comes back with the pointer still on it.
        assert_eq!(owner(true, Some(GAME), Some(GAME)), Some(GAME));
    }

    #[test]
    fn withdrawing_the_hidden_request_ends_ownership() {
        assert_eq!(owner(true, Some(GAME), Some(GAME)), Some(GAME));
        assert_eq!(owner(false, Some(GAME), Some(GAME)), None);
    }

    #[test]
    fn hidden_image_shows_only_with_an_owner_unless_the_kill_switch_is_off() {
        assert!(shows_hidden_cursor(true, true), "owner present, clamp on");
        assert!(
            !shows_hidden_cursor(false, true),
            "no owner, clamp on: desktop cursor"
        );
        assert!(
            shows_hidden_cursor(false, false),
            "kill switch off: old behaviour"
        );
        assert!(shows_hidden_cursor(true, false));
    }

    #[test]
    fn constraint_is_released_only_when_active_and_no_longer_allowed() {
        assert!(constraint_must_release(true, false), "active, focus lost");
        assert!(
            !constraint_must_release(true, true),
            "active, still allowed"
        );
        assert!(!constraint_must_release(false, false), "nothing to release");
        assert!(!constraint_must_release(false, true));
    }

    #[test]
    fn every_surface_needs_the_keyboard_for_a_constraint() {
        // Managed window: focused window and keyboard.
        assert!(constraint_allowed_for(Some(true), true));
        assert!(
            !constraint_allowed_for(Some(true), false),
            "focused but no keyboard"
        );
        assert!(
            !constraint_allowed_for(Some(false), true),
            "keyboard on a non-focused window"
        );
        // Unmanaged or layer surface: the keyboard alone decides. Before this fix it was always allowed.
        assert!(constraint_allowed_for(None, true));
        assert!(!constraint_allowed_for(None, false));
    }

    #[test]
    fn switcher_or_lock_on_the_game_releases_its_constraint() {
        // Switcher open: `constraint_blocked_by_switcher` denies every surface, so an active lock must go.
        assert!(constraint_blocked_by_switcher(true, true));
        let allowed_with_switcher =
            !constraint_blocked_by_switcher(true, true) && constraint_allowed_for(Some(true), true);
        assert!(constraint_must_release(true, allowed_with_switcher));
        // Lock screen takes the keyboard: the game is no longer the focused window, so it is not allowed.
        assert!(constraint_must_release(
            true,
            constraint_allowed_for(Some(false), false)
        ));
    }
}
