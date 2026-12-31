use super::*;
use smithay::desktop::layer_map_for_output;
use smithay::wayland::compositor::{SurfaceAttributes, get_parent, with_states};
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer as WlrLayer, LayerSurface as WlrLayerSurface,
    LayerSurfaceCachedState,
};

/// What a layer surface's keyboard request asks the seat to do. Pure policy, unit-tested below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerKeyboard {
    /// Move keyboard focus to the layer now.
    Grant,
    /// Hand keyboard focus back to the previous window.
    Release,
    /// No change.
    Keep,
}

/// `exclusive` on Top or Overlay takes the keyboard for as long as the layer is alive.
pub(crate) fn grabs_keyboard(interactivity: KeyboardInteractivity, layer: WlrLayer) -> bool {
    interactivity == KeyboardInteractivity::Exclusive
        && matches!(layer, WlrLayer::Top | WlrLayer::Overlay)
}

/// `exclusive` and `on_demand` both take the keyboard when the layer is pressed.
pub(crate) fn takes_click_focus(interactivity: KeyboardInteractivity) -> bool {
    matches!(
        interactivity,
        KeyboardInteractivity::Exclusive | KeyboardInteractivity::OnDemand
    )
}

/// Keyboard action for a layer after its commit. `holds_focus` is whether the seat already
/// focuses that layer. A layer that drops to `none` gives the keyboard back.
pub(crate) fn layer_keyboard_on_commit(
    interactivity: KeyboardInteractivity,
    layer: WlrLayer,
    holds_focus: bool,
) -> LayerKeyboard {
    if grabs_keyboard(interactivity, layer) {
        return if holds_focus {
            LayerKeyboard::Keep
        } else {
            LayerKeyboard::Grant
        };
    }
    if holds_focus
        && (interactivity == KeyboardInteractivity::None
            || (interactivity == KeyboardInteractivity::Exclusive
                && !grabs_keyboard(interactivity, layer)))
    {
        return LayerKeyboard::Release;
    }
    LayerKeyboard::Keep
}

/// Whether a layer may pin the keyboard: exclusive on Top or Overlay and actually mapped. A client
/// that detaches its buffer keeps its layer role, and smithay keeps the role until destroy, so the
/// role alone never proves a visible layer.
// The live call sites test `grabs_keyboard` first (so the layer-map scan is skipped); this keeps the
// combined predicate as one tested definition.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn pins_keyboard(
    interactivity: KeyboardInteractivity,
    layer: WlrLayer,
    mapped: bool,
) -> bool {
    mapped && grabs_keyboard(interactivity, layer)
}

fn layer_keyboard_state(layer: &WlrLayerSurface) -> (KeyboardInteractivity, WlrLayer) {
    smithay::wayland::compositor::with_states(layer.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<LayerSurfaceCachedState>();
        let current = cached.current();
        (current.keyboard_interactivity, current.layer)
    })
}

/// The root of a press target: the layer surface itself for any subsurface inside it.
fn layer_root_of(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

impl State {
    /// A layer is mapped when its output's layer map holds it and it has a committed buffer.
    fn layer_is_mapped(&self, surface: &WlSurface) -> bool {
        let has_buffer = with_states(surface, |states| {
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .buffer
                .is_some()
        });
        // A detached buffer is unmapped whatever the layer map says: skip the output lookup and
        // the map scan in that case.
        if !has_buffer {
            return false;
        }
        let out = self.output_handle_of(surface);
        layer_map_for_output(&out)
            .layers()
            .any(|layer| layer.layer_surface().wl_surface() == surface)
    }

    /// The newest live, mapped layer that holds the keyboard exclusively, if any.
    fn exclusive_layer_surface(&self) -> Option<WlSurface> {
        self.layer_shell
            .layer_surfaces()
            .rev()
            .filter(smithay::wayland::shell::wlr_layer::LayerSurface::alive)
            .find_map(|layer| {
                let surface = layer.wl_surface();
                let (interactivity, kind) = layer_keyboard_state(&layer);
                // `pins_keyboard` is `mapped && grabs_keyboard`: test the cheap tier rule first so
                // the layer-map scan runs only for a layer that could pin at all.
                (grabs_keyboard(interactivity, kind) && self.layer_is_mapped(surface))
                    .then(|| surface.clone())
            })
    }

    fn live_layer_for(&self, surface: &WlSurface) -> Option<WlrLayerSurface> {
        self.layer_shell
            .layer_surfaces()
            .find(|layer| layer.alive() && layer.wl_surface() == surface)
    }

    /// Keeps the keyboard on a live exclusive layer. Returns `true` when pinned, so the caller
    /// must not move focus to a window. A session lock always wins over a layer.
    #[must_use]
    pub fn pin_focus_to_exclusive_layer(&mut self) -> bool {
        if self.session_locked {
            return false;
        }
        let Some(surface) = self.exclusive_layer_surface() else {
            return false;
        };
        // Through the release path: the window the keyboard just left drops its lock or confine.
        if self
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.current_focus().as_ref() != Some(&surface))
        {
            self.set_keyboard_focus_released(Some(surface), SERIAL_COUNTER.next_serial());
        }
        true
    }

    /// Read-only: whether a live exclusive layer holds the keyboard now. A lock is not a layer pin,
    /// and nothing is moved. Used by policy that must not take keyboard focus under a pin.
    pub(crate) fn keyboard_pinned_by_layer(&self) -> bool {
        !self.session_locked && self.exclusive_layer_surface().is_some()
    }

    /// Applies a layer's keyboard request after its commit. Called once the layer has been
    /// configured, so an unconfigured surface never takes the keyboard.
    pub fn sync_layer_keyboard(&mut self, surface: &WlSurface) {
        if self.session_locked {
            return;
        }
        let Some(layer) = self.live_layer_for(surface) else {
            return;
        };
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let holds = keyboard.current_focus().as_ref() == Some(surface);
        // An unmapped layer (buffer detached) never takes or keeps the keyboard.
        if !self.layer_is_mapped(surface) {
            if holds {
                self.release_layer_keyboard(surface);
            }
            return;
        }
        let (interactivity, kind) = layer_keyboard_state(&layer);
        match layer_keyboard_on_commit(interactivity, kind, holds) {
            LayerKeyboard::Grant => {
                // An exclusive layer takes the keys, so a popup keyboard grab must end first: smithay's
                // grab would keep re-focusing the popup and sending every key to the menu's client.
                if self.popup_grab.is_some() {
                    self.dismiss_popup_grab();
                }
                // Through the release path: the window the keyboard left drops its lock or confine,
                // and the capture re-syncs (`on_keyboard_focus_changed`).
                self.set_keyboard_focus_released(
                    Some(surface.clone()),
                    SERIAL_COUNTER.next_serial(),
                );
            }
            LayerKeyboard::Release => self.release_layer_keyboard(surface),
            LayerKeyboard::Keep => {}
        }
    }

    /// A press on an `on_demand` or `exclusive` layer gives that layer the keyboard. Other
    /// presses never move keyboard focus to a layer. Never runs while a lock is active.
    ///
    /// A live exclusive Top/Overlay layer keeps the keyboard (see `set_focus`), so a press on any
    /// other layer leaves focus alone. The exclusive layer itself stays clickable.
    pub fn focus_layer_on_press(&mut self, press_focus: Option<&WlSurface>) {
        if self.session_locked {
            return;
        }
        let Some(pressed) = press_focus else {
            return;
        };
        // A press can land on a subsurface of the layer; the layer root is what owns focus.
        let root = layer_root_of(pressed);
        // Same predicate `pin_focus_to_exclusive_layer` pins with: the pinned layer blocks every
        // other layer's click-focus.
        if self
            .exclusive_layer_surface()
            .is_some_and(|exclusive| exclusive != root)
        {
            return;
        }
        let Some(layer) = self.live_layer_for(&root) else {
            return;
        };
        let (interactivity, _) = layer_keyboard_state(&layer);
        if !takes_click_focus(interactivity) || !self.layer_is_mapped(&root) {
            return;
        }
        if self
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| keyboard.current_focus().as_ref() != Some(&root))
        {
            self.set_keyboard_focus_released(Some(root), SERIAL_COUNTER.next_serial());
        }
    }

    /// Gives keyboard focus back when a layer that held it goes away. The previous window
    /// (`self.focused`) is restored, or the lock surface while locked. Another live exclusive
    /// layer takes over when there is one.
    pub fn release_layer_keyboard(&mut self, surface: &WlSurface) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if keyboard.current_focus().as_ref() != Some(surface) {
            return;
        }
        if self.session_locked {
            let _ = self.pin_focus_to_lock();
            return;
        }
        if self.pin_focus_to_exclusive_layer() {
            return;
        }
        let previous = self.focused.and_then(|id| self.window_wl_surface(id));
        let x11 = self.focused.and_then(|id| self.x11_window(id)).cloned();
        // An X11 window restored after a layer leaves needs X input focus too, not only seat focus.
        self.set_keyboard_focus_with_x11(previous, x11);
        // The window owns the keyboard again: its capture policy is read afresh, without a clamp.
        self.apply_pointer_capture_policy(false);
    }

    /// Single focus authority: raises the window, activates it and moves keyboard focus.
    ///
    /// While a session lock is active no other client may take focus: the lock surface is the
    /// only thing allowed to receive input, or the lock could be bypassed by keystrokes.
    pub fn set_focus(&mut self, id: Option<WindowId>) {
        if self.pin_focus_to_lock() {
            return;
        }
        // Keys never go to a window nothing shows (minimised, on another workspace, or no longer
        // managed). Callers that mean to focus one reveal it first, as `Command::Activate` and xdg
        // activation do.
        if id.is_some_and(|id| !self.model.is_shown(id)) {
            return;
        }
        // A live exclusive layer keeps the keyboard (and X input focus). The window still activates:
        // the model records it, it is raised and its geometry applied, so shortcuts and the stack
        // act on it and it regains the keyboard when the layer goes away.
        let pinned = self.pin_focus_to_exclusive_layer();
        // A popup chain whose root window was just hidden (by `reveal` or a shortcut) ends here, so
        // its keyboard grab does not keep sending keys to an invisible menu. The pinned clear below
        // keeps the model focus, so it dismisses first; the restore inside skips keys when pinned.
        if pinned && id.is_none() {
            self.dismiss_popup_grab_if_root_hidden();
            return;
        }
        let previous = self.focused;
        self.focused = id;
        // A window that takes focus has its attention request answered.
        if let Some(focused) = id {
            self.model.set_urgent(focused, false);
        }
        self.dismiss_popup_grab_if_root_hidden();
        if previous != id {
            // A release the old focus never delivered must not swallow the next Alt+Enter, and a
            // bare Super pressed before the change must not open the launcher when it is released.
            self.forget_swallowed_keys();
        }
        // Focus leaving a window that holds a temporary-mode lease restores the desktop mode (G19).
        if let Some(left) = previous.filter(|left| Some(*left) != id) {
            self.release_mode_lease(left, crate::mode_lease_queue::EndReason::FocusLost);
        }
        // Focus leaving the window an Alt+F7/F8 grab is on ends the grab, so its keys reach the new window.
        self.end_keyboard_move_on_focus(id);
        // Only the top of the visible stack can change when one window is raised to the end of the
        // stacking vector: a hidden window (minimised or on another workspace) leaves the visible
        // order alone, and a window already on top keeps it. Comparing that one id is exactly the
        // full `visible_top_first` list comparison the two `Vec<WindowId>` copies used to do, with
        // no allocation and no O(windows) walk per focus event.
        let top_before = self.model.visible_top_first_iter().next();
        if let Some(id) = id {
            self.model.raise(id);
        }
        let stack_changed = self.model.visible_top_first_iter().next() != top_before;
        self.apply_focus_geometry(previous, id);
        let keyboard = self.seat.get_keyboard();
        let surface = id.and_then(|id| self.window_wl_surface(id));
        let mut keyboard_moved = false;
        if !pinned && let Some(keyboard) = keyboard {
            keyboard_moved = keyboard.current_focus() != surface;
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
        // After the keyboard moved: whether a fullscreen cover hides the Docks reads the seat focus
        // (`scene::cover_active_on`), so an earlier restack leaves the taskbar above the game in X.
        if keyboard_moved || focus_needs_restack(previous, id, stack_changed) {
            self.sync_xwayland_stacking();
        }
        if !pinned && let Some(window) = id.and_then(|id| self.x11_window(id)).cloned() {
            self.set_x11_input_focus(&window);
        }
        // The model focus moved (keyboard focus only when not pinned): the old window's lock or
        // confine lets go, and the pointer re-syncs, releasing any capture the layer now holds.
        // Every focus change ends a capture whose owner no longer holds the keyboard, including the
        // pinned case (layer keeps the keyboard) that skips the keyboard-change branch below.
        self.release_unfocused_capture_owner();
        if previous != id {
            self.on_keyboard_focus_changed(previous);
            self.capture_owner_transition();
        }
        // Repaint now. A focus change with an outstanding configure must not wait for the client's
        // commit: the geometry hold keeps a size-changing window's old frame until it draws the new size.
        self.request_redraw();
    }

    /// A press or tap on a window's content: activates it and makes sure its client has the
    /// keyboard. `set_focus` alone is silent when the seat already focuses the surface, so a
    /// window focused by `refocus` gets a leave and a fresh enter on its first click.
    pub(crate) fn focus_on_click(&mut self, id: WindowId) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            let surface = self.window_wl_surface(id);
            let seat_on_window = surface.is_some() && keyboard.current_focus() == surface;
            // A lock or a layer pin moves the seat off the window, so this never fires under one.
            if click_needs_reenter(self.unclicked_focus, id, seat_on_window) {
                keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
            }
        }
        self.unclicked_focus = None;
        self.set_focus(Some(id));
    }

    /// Keeps the keyboard on the lock surface while locked.
    ///
    /// Returns `true` when a lock is active, meaning the caller must not move focus. A lock
    /// surface can appear or be replaced at any time, so the focus is re-asserted rather than
    /// assumed still correct.
    #[must_use]
    pub fn pin_focus_to_lock(&mut self) -> bool {
        if !self.session_locked {
            return false;
        }
        // With no live locker the keyboard is cleared, never handed to a window behind the lock.
        let surface = self.lock_surface().map(|lock| lock.wl_surface().clone());
        if let Some(keyboard) = self.seat.get_keyboard() {
            let moved = keyboard.current_focus() != surface;
            // Read before set_focus, as set_keyboard_focus_released does, so the old window is named.
            let previous = self.focused;
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
            // Keyboard focus left the previous window: its lock or confine must end now, as in
            // `set_focus`, or the pointer stays constrained behind the lock screen.
            if moved {
                self.on_keyboard_focus_changed(previous);
                self.capture_owner_transition();
            }
        }
        true
    }

    /// A minimise the client asked for itself (xdg `set_minimized`, ICCCM `WM_CHANGE_STATE`).
    /// Games (SDL, Wine) send it when they lose focus; a screen-covering window that no longer
    /// has focus stays where it is, behind the window that took over.
    pub(crate) fn client_minimize_window(&mut self, id: WindowId) {
        let covers_in_background = self.focused != Some(id)
            && self
                .model
                .get(id)
                .is_some_and(|window| window.mode == Mode::Fullscreen || window.borderless_cover());
        if !covers_in_background {
            self.minimize_window(id);
        }
    }

    /// Hide a window immediately, regardless of an outstanding client configure.
    /// All minimize entry points share the same focus and repaint transition.
    pub(crate) fn minimize_window(&mut self, id: WindowId) {
        if self.model.get(id).is_none_or(|window| window.minimized) {
            return;
        }
        self.model.minimize(id);
        self.dismiss_popup_grab_if_root_hidden();
        if self.focused == Some(id) {
            self.refocus();
        }
        // Refocusing may have sent a deactivation configure to the hidden window.
        // Its acknowledgement must not hold the visible outputs' repaint.
        self.geometry_txn.forget(id);
        self.holds.forget(id);
        if self.pending_configure == Some(id) {
            self.pending_configure = None;
        }
        self.request_redraw();
    }

    /// Focuses the topmost visible window, or clears focus when the workspace is empty.
    pub fn refocus(&mut self) {
        self.refocus_ending_grab(true);
    }

    /// [`Self::refocus`] after a workspace switch: a held window that is merely off the new desktop
    /// keeps its pointer move, because the release is what brings it there.
    pub fn refocus_holding_grab(&mut self) {
        let moving = matches!(
            self.grab,
            Some(Grab::Move { id, .. }) if self.model.get(id).is_some_and(|w| !w.minimized)
        );
        self.refocus_ending_grab(!moving);
    }

    fn refocus_ending_grab(&mut self, may_end: bool) {
        // A pointer move or resize on a window that a shortcut just minimised or sent to another
        // workspace must end, or the hidden window keeps following the pointer until release.
        let hidden_grab = match self.grab {
            Some(Grab::Move { id, .. } | Grab::Resize { id, .. })
                if may_end && self.model.is_hidden(id) =>
            {
                Some(id)
            }
            _ => None,
        };
        if let Some(id) = hidden_grab {
            self.grab = None;
            self.refresh_cursor_status();
            self.snap_preview.hide();
            // A resize configure the grab deferred would go out on the next paint and open a
            // geometry transaction, holding the visible outputs' repaint for a window nothing
            // shows. Same as `minimize_window`.
            if self.pending_configure == Some(id) {
                self.pending_configure = None;
            }
        }
        let next = self.model.visible_top_first_iter().next();
        self.set_focus(next);
        self.unclicked_focus = next;
        if hidden_grab.is_some() {
            self.resolve_pointer_hover();
        }
    }

    /// `focusFollowsMouse`: focuses the window under the pointer without raising it.
    ///
    /// Entry must not restack, or sweeping the pointer across a stack would shuffle it. X11's
    /// `focus_hover` calls `focus_with_stacking(client, false)` for exactly this reason, and this
    /// is the same move: keyboard focus only.
    pub fn focus_hover(&mut self, id: WindowId) {
        if self.pin_focus_to_lock() || self.pin_focus_to_exclusive_layer() {
            return;
        }
        if self.focused == Some(id) {
            return;
        }
        // Same invariant as `set_focus`: hover never gives keys to a window nothing shows.
        if !self.model.is_shown(id) {
            return;
        }
        let previous = self.focused;
        self.focused = Some(id);
        self.forget_swallowed_keys();
        if let Some(left) = previous {
            self.release_mode_lease(left, crate::mode_lease_queue::EndReason::FocusLost);
        }
        self.end_keyboard_move_on_focus(Some(id));
        // Activation travels only on geometry configures, so hover focus pushes it like click focus
        // does. Neither window is restacked here: `apply_geometry` never raises.
        self.apply_focus_geometry(previous, Some(id));
        let keyboard = self.seat.get_keyboard();
        let surface = self.window_wl_surface(id);
        if let Some(keyboard) = keyboard {
            let serial = SERIAL_COUNTER.next_serial();
            keyboard.set_focus(self, surface, serial);
        }
        // Hover focus can (de)activate a fullscreen cover, which moves the Docks in X stacking.
        self.sync_xwayland_stacking();
        if let Some(window) = self.x11_window(id).cloned() {
            self.set_x11_input_focus(&window);
        }
        self.on_keyboard_focus_changed(previous);
        self.capture_owner_transition();
        self.request_redraw();
    }

    /// Sends the activation change of a focus move: the window that lost focus and the one that
    /// gained it each get a configure, because `xdg_toplevel.activated` and the X11 focused state
    /// are carried only by geometry configures. Every focus path calls this, so the client's view
    /// of which window is active cannot depend on how focus moved.
    fn apply_focus_geometry(&mut self, previous: Option<WindowId>, current: Option<WindowId>) {
        if let Some(prev) = previous.filter(|prev| Some(*prev) != current) {
            self.apply_geometry(prev);
        }
        if let Some(id) = current {
            self.apply_geometry(id);
        }
    }
}

/// Whether a click must send the keyboard enter again: only the first click on an automatically
/// focused window that the seat already focuses. Later clicks never cause a leave (menus stay).
fn click_needs_reenter(unclicked: Option<WindowId>, id: WindowId, seat_on_window: bool) -> bool {
    seat_on_window && unclicked == Some(id)
}

#[cfg(test)]
mod click_focus_tests {
    use super::*;

    #[test]
    fn only_an_unclicked_focused_window_is_re_entered() {
        assert!(click_needs_reenter(Some(1), 1, true));
        // A seat on another surface gets its enter from `set_focus`.
        assert!(!click_needs_reenter(Some(1), 1, false));
        // Another window, or one already clicked, is left alone.
        assert!(!click_needs_reenter(Some(2), 1, true));
        assert!(!click_needs_reenter(None, 1, true));
    }
}

#[cfg(test)]
mod layer_keyboard_tests {
    use super::*;

    #[test]
    fn exclusive_on_top_or_overlay_grabs_the_keyboard() {
        assert!(grabs_keyboard(
            KeyboardInteractivity::Exclusive,
            WlrLayer::Top
        ));
        assert!(grabs_keyboard(
            KeyboardInteractivity::Exclusive,
            WlrLayer::Overlay
        ));
        assert!(!grabs_keyboard(
            KeyboardInteractivity::Exclusive,
            WlrLayer::Bottom
        ));
        assert!(!grabs_keyboard(
            KeyboardInteractivity::Exclusive,
            WlrLayer::Background
        ));
    }

    #[test]
    fn on_demand_never_grabs_and_none_never_takes_clicks() {
        assert!(!grabs_keyboard(
            KeyboardInteractivity::OnDemand,
            WlrLayer::Overlay
        ));
        assert!(!grabs_keyboard(
            KeyboardInteractivity::None,
            WlrLayer::Overlay
        ));
        assert!(takes_click_focus(KeyboardInteractivity::OnDemand));
        assert!(takes_click_focus(KeyboardInteractivity::Exclusive));
        assert!(!takes_click_focus(KeyboardInteractivity::None));
    }

    #[test]
    fn exclusive_grants_once_then_keeps() {
        let grant =
            layer_keyboard_on_commit(KeyboardInteractivity::Exclusive, WlrLayer::Top, false);
        assert_eq!(grant, LayerKeyboard::Grant);
        let keep = layer_keyboard_on_commit(KeyboardInteractivity::Exclusive, WlrLayer::Top, true);
        assert_eq!(keep, LayerKeyboard::Keep);
    }

    #[test]
    fn dropping_to_none_releases_only_a_layer_that_holds_focus() {
        assert_eq!(
            layer_keyboard_on_commit(KeyboardInteractivity::None, WlrLayer::Top, true),
            LayerKeyboard::Release
        );
        assert_eq!(
            layer_keyboard_on_commit(KeyboardInteractivity::None, WlrLayer::Top, false),
            LayerKeyboard::Keep
        );
    }

    #[test]
    fn unmapped_exclusive_layer_never_pins_the_keyboard() {
        // A launcher that detached its buffer still holds an exclusive role: it must not pin.
        assert!(!pins_keyboard(
            KeyboardInteractivity::Exclusive,
            WlrLayer::Overlay,
            false
        ));
        assert!(pins_keyboard(
            KeyboardInteractivity::Exclusive,
            WlrLayer::Overlay,
            true
        ));
        assert!(!pins_keyboard(
            KeyboardInteractivity::OnDemand,
            WlrLayer::Overlay,
            true
        ));
    }

    #[test]
    fn on_demand_keeps_focus_it_was_given_by_a_click() {
        assert_eq!(
            layer_keyboard_on_commit(KeyboardInteractivity::OnDemand, WlrLayer::Top, true),
            LayerKeyboard::Keep
        );
        assert_eq!(
            layer_keyboard_on_commit(KeyboardInteractivity::OnDemand, WlrLayer::Top, false),
            LayerKeyboard::Keep
        );
    }
}
