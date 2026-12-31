//! Pointer buttons: titlebar clicks, double-click detection, and window grabs.

use super::pointer::{
    consume_swallowed_button_release, forget_stale_swallowed_button, record_swallowed_button_press,
};
use super::*;

/// A title-bar release that stayed inside the double-click slop, awaiting a possible second click.
///
/// Mirrors the X11 engine: a release that did not move past the double-click distance counts, and
/// a second one from the same window within `pointerDoubleClickMs` at the same spot toggles
/// maximize.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleClick {
    pub id: WindowId,
    pub time_ms: u32,
    pub pointer: (f64, f64),
}

/// Distance between the two title clicks that still counts as a double click.
///
/// Deliberately larger than the 4 px move-activation threshold: a touchpad tap drifts a few
/// pixels, and the second click must still pair with the first one instead of starting a drag.
/// `KWin`'s decoration double click uses only the platform interval, so a small distance slop
/// above the drag threshold keeps real titlebar drags working.
pub(super) const DOUBLE_CLICK_SLOP_PX: f64 = 8.0;

/// Action a titlebar press fires on release: only when the pressed control is still under the
/// pointer. Releasing elsewhere cancels it.
#[must_use]
pub(super) fn titlebar_release_action(
    pressed: Option<Hit>,
    released_on: Option<Hit>,
) -> Option<(WindowId, Button)> {
    match (pressed, released_on) {
        (Some(Hit::Button(id, button)), Some(Hit::Button(on_id, on_button)))
            if id == on_id && button == on_button =>
        {
            Some((id, button))
        }
        _ => None,
    }
}

/// Whether a release stays inside the double-click movement slop from its press point (or the
/// previous click), so it counts as a click rather than a drag.
pub(super) fn within_double_click_slop(previous: (f64, f64), pointer: (f64, f64)) -> bool {
    let dx = pointer.0 - previous.0;
    let dy = pointer.1 - previous.1;
    dx * dx + dy * dy <= DOUBLE_CLICK_SLOP_PX * DOUBLE_CLICK_SLOP_PX
}

/// Classifies a title-bar release: `true` when it completes a double click.
///
/// A press that turned into a drag beyond the double-click slop never records a click, so
/// "press, drag, press" is not a double click even at the same pixel. Elapsed time and distance
/// are compared the way X11 compares them.
pub(super) fn completes_double_click(
    previous: Option<TitleClick>,
    id: WindowId,
    time_ms: u32,
    x: f64,
    y: f64,
    timeout_ms: u32,
) -> bool {
    previous.is_some_and(|prev| {
        prev.id == id
            && time_ms.wrapping_sub(prev.time_ms) <= timeout_ms
            && within_double_click_slop(prev.pointer, (x, y))
    })
}

impl State {
    pub(super) fn on_button<I: InputBackend>(&mut self, event: &impl PointerButtonEvent<I>) {
        let pressed = event.state() == ButtonState::Pressed;
        let button = event.button_code();
        if pressed {
            // A press that reaches here was not wake-swallowed, so a leftover swallow for this button is stale.
            forget_stale_swallowed_button(button);
        } else if consume_swallowed_button_release(button) {
            // The press that woke the output never reached the client, so neither does its release.
            // Returning before on_button_raw leaves the held-button mirror and grab state untouched.
            return;
        }
        self.on_button_raw(button, pressed, event.time_msec());
    }

    /// Bounded diagnostic for a press that reaches a surface the user may not be looking at: a pointer
    /// lock that takes the press while the cursor is outside its window, a released capture owner whose
    /// hit is suppressed, or a window that is minimised or on another workspace. At most one line per
    /// second (`DebugSlot`); the line is built only when the slot is due.
    fn diagnose_press_target(
        &self,
        location: Point<f64, Logical>,
        press_focus: Option<&WlSurface>,
        managed_hit: Option<Hit>,
    ) {
        static PRESS_SWALLOW: crate::cursor::DebugSlot = crate::cursor::DebugSlot::new();
        if !PRESS_SWALLOW.wants() {
            return;
        }
        // A suppressed capture owner takes no pointer focus, so its window comes from the managed hit.
        let hit_window = managed_hit.map(|hit| match hit {
            Hit::Button(id, _) | Hit::Titlebar(id) | Hit::Resize(id) | Hit::Client(id) => id,
        });
        let (surface, locked) = match self.locked_focus() {
            Some(surface) => (Some(surface), true),
            None => (
                press_focus
                    .cloned()
                    .or_else(|| hit_window.and_then(|id| self.window_wl_surface(id))),
                false,
            ),
        };
        let Some(surface) = surface else {
            return;
        };
        let window = self.window_for_surface(&surface).or(hit_window);
        let managed = window.and_then(|id| self.model.get(id));
        let current = self.model.current_workspace();
        let inside = managed.is_some_and(|w| {
            location.x >= f64::from(w.rect.x)
                && location.x < f64::from(w.rect.x + w.rect.w)
                && location.y >= f64::from(w.rect.y)
                && location.y < f64::from(w.rect.y + w.rect.h)
        });
        let suppressed = self.pointer_hit_suppressed(&surface);
        let off_screen = managed.is_some_and(|w| w.workspace != current || w.minimized);
        if !((locked && !inside) || suppressed || off_screen) {
            return;
        }
        PRESS_SWALLOW.emit(format!(
            "press swallowed-or-hidden window={window:?} locked={locked} cursor_inside={inside} \
             suppressed={suppressed} off_screen={off_screen} workspace={:?} current={current} \
             minimized={:?} cursor=({:.1},{:.1}) switcher={} grab={}",
            managed.map(|w| w.workspace),
            managed.map(|w| w.minimized),
            location.x,
            location.y,
            self.switcher_active,
            self.grab.is_some(),
        ));
    }

    /// Pointer button core shared by libinput and the virtual pointer. `button` is an evdev code,
    /// `time` is in milliseconds.
    pub(crate) fn on_button_raw(&mut self, button: u32, pressed: bool, time: u32) {
        let had_pointer_grab = self.grab.is_some();
        self.end_keyboard_move();
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let mods = self
            .seat
            .get_keyboard()
            .map(|keyboard| mods_of(&keyboard.modifier_state()))
            .unwrap_or_default();
        let location = self.pointer;
        let pointer_pos = (location.x, location.y);
        // An open Present Windows overview owns the pointer: a press picks the thumbnail under it, or closes
        // the overview. The press is recorded as swallowed, so its release (`on_button`) never reaches a client.
        if pressed && self.overview_visible() {
            record_swallowed_button_press(button);
            let point =
                flamewm_api::Point::new(location.x.floor() as i32, location.y.floor() as i32);
            self.overview_click(point);
            return;
        }
        // A new press first ends a held press whose client lost the keyboard, so the press below is
        // routed by the walk instead of into that client's implicit grab.
        if pressed {
            self.release_implicit_grab_for_press();
        }
        // A locked pointer keeps its focus: the press goes to the locked game even though the
        // cursor (frozen where the lock began) may sit over another window or the dock.
        // While locked the hit test is skipped entirely: `scene_hit` keeps the press from clearing
        // focus, and no managed decoration can take it.
        // The focus tuple is handed to the seat by value; only the hit classification is kept
        // for the button logic below, so the target is not cloned to keep it alive.
        let (managed_hit, scene_hit, press_focus) = if self.locked_focus().is_some() {
            (None, true, None)
        } else {
            // While the client holds a button the target is its implicit grab, so a release outside
            // the window still reaches the window that received the press.
            let target = self.target_for(location);
            let press_focus = target.focus.as_ref().map(|(surface, _)| surface.clone());
            let (managed_hit, scene_hit) = (target.managed_hit, target.scene_hit);
            self.update_pointer_target(location, target, time);
            (managed_hit, scene_hit, press_focus)
        };
        if pressed {
            self.diagnose_press_target(location, press_focus.as_ref(), managed_hit);
        }
        // A release ends the client's hold whether or not it is forwarded (a consumed release or one
        // with no focus). It is cleared only after the target above was chosen, so that target still
        // saw the button held.
        if !pressed {
            Self::note_forwarded_button(false, button);
        }
        let serial = SERIAL_COUNTER.next_serial();
        if pressed {
            // Any button press cancels a bare-Super tap, as X11 `press_other` does.
            self.super_tap = false;
        }
        // An outside press closes an open popup chain. The press is not consumed: it still runs the
        // normal titlebar, resize and client handling below.
        self.popup_grab_on_button(pressed, press_focus.as_ref());
        self.note_shell_dismiss_press(pressed, press_focus.as_ref());
        if pressed {
            self.focus_layer_on_press(press_focus.as_ref());
        }
        // A release that ends a compositor grab is not forwarded: the client never saw the press.
        // A client-initiated grab forwarded the press, so its release is delivered below.
        let ends_grab = !pressed && self.grab.is_some_and(|grab| !grab.client_owned());
        let mut consumed = ends_grab;
        // Titlebar buttons act on release of the primary button that pressed them, and only
        // over the same control; a release elsewhere cancels. Other buttons leave it held.
        let released_button = if !pressed && button == BTN_LEFT {
            self.pressed_hit.take()
        } else {
            None
        };
        if matches!(released_button, Some(Hit::Button(..))) {
            consumed = true;
        }
        if let Some((id, action)) = titlebar_release_action(released_button, managed_hit) {
            self.run_titlebar_button(id, action);
        }

        if !pressed {
            // A Super grab of a fullscreen window that never passed the drag threshold moves nothing:
            // drop it here. A grab past the threshold detaches and is rebased before the commit below.
            if let Some(grab) = self.grab {
                let location = self.pointer;
                if self.settle_fullscreen_grab(grab, location).is_none() {
                    self.grab = None;
                    self.last_title_click = None;
                }
            }
            if let Some(Grab::Move {
                id,
                pointer,
                start,
                start_mode,
                restore,
                anchor_num,
                anchor_den,
                anchor_y,
                titlebar,
                placement,
                activated,
                ..
            }) = self.grab
            {
                // Explicit desktop switches leave the window on its source until release.
                // The same holds for an edge crossing: this is the only place the window moves.
                let mut switched = false;
                if let Some(target) = self.model.get(id).and_then(|window| {
                    flamewm_window_core::desktop_edge::release_workspace(
                        window.workspace,
                        self.model.current_workspace(),
                        activated,
                    )
                }) {
                    switched = true;
                    self.model.move_to_workspace(id, target);
                    self.set_focus(Some(id));
                }
                let time_ms = time;
                let location = self.pointer;
                let release = (location.x, location.y);
                let (dx, dy) = grab_delta(pointer, release);
                let moved = move_activated(dx, dy);
                let ring_hidden = self.snap_preview.hide();
                let mut reverted = false;
                // A touchpad tap drifts: a release inside the double-click slop is a click, and
                // a release that completes a double click wins over an activated move. Only a
                // release beyond the slop moves the window.
                let dragged = switched || !within_double_click_slop(pointer, release);
                let completes = titlebar
                    && completes_double_click(
                        self.last_title_click,
                        id,
                        time_ms,
                        release.0,
                        release.1,
                        u32::from(self.pointer_controls.double_click_ms),
                    );
                if dragged && !completes {
                    let titlebars = self
                        .model
                        .get(id)
                        .map_or_else(|| self.model.titlebars(), crate::model::Managed::band_drawn);
                    let candidate = clamp_move_candidate(
                        move_candidate_framed(
                            start, start_mode, restore, pointer, location, anchor_num, anchor_den,
                            anchor_y, true, titlebars,
                        ),
                        self.move_bounds(),
                        titlebars,
                    );
                    // A Dock may have changed its strut while this drag was active. Refresh only
                    // at commit, after the motion hot path has kept its cached work area.
                    self.refresh_dock_struts();
                    let (target, work) = snap_target_and_work(self, location, true);
                    if target == SnapTarget::None {
                        self.model.commit_move(id, candidate);
                    } else {
                        let client_min = self.client_size_limits(id).0;
                        commit_move_snap(&mut self.model, id, target, work, candidate, client_min);
                    }
                    self.apply_geometry(id);
                    // The release configure carries the final rect; the paint flush must not repeat it.
                    if self.pending_configure == Some(id) {
                        self.pending_configure = None;
                    }
                    self.refresh_window_outputs();
                    // A real drag never counts as either half of a double click.
                    self.last_title_click = None;
                } else {
                    // Not a drag: an activated move is undone first, so the window is back where
                    // the press found it before a click is recorded or a double click toggles.
                    if activated && self.model.revert_move(id, placement) {
                        self.pending_configure = Some(id);
                        reverted = true;
                    }
                    if completes {
                        self.last_title_click = None;
                        self.toggle_maximize_id(id);
                    } else if titlebar {
                        self.last_title_click = Some(TitleClick {
                            id,
                            time_ms,
                            pointer: release,
                        });
                    } else {
                        self.last_title_click = None;
                    }
                }
                // Hiding the ring drops its buffers; the commit above also has no paint of its own.
                if release_needs_paint(ring_hidden, moved || reverted) {
                    self.request_paint();
                }
            } else if let Some(Grab::Resize {
                id,
                pointer,
                start,
                edge,
                ..
            }) = self.grab
            {
                // Resize grabs are not title clicks. Outline mode commits the final rectangle now,
                // in one configure, so the content updates the instant the button is released.
                self.last_title_click = None;
                if !self.show_content_while_dragging {
                    let (dx, dy) = grab_delta(pointer, (self.pointer.x, self.pointer.y));
                    let rect = self.limit_resize(id, edge, start, edge.resized(start, dx, dy));
                    self.model.set_rect(id, rect);
                    self.apply_geometry(id);
                    // The configure went out now; the paint-side flush must not repeat it.
                    if self.pending_configure == Some(id) {
                        self.pending_configure = None;
                    }
                }
                self.snap_preview.hide();
                self.request_paint();
            } else if self.grab.is_some() {
                self.last_title_click = None;
            }
            // A client-driven grab kept the client's focus empty (see `begin_pointer_grab`): hover goes
            // back to whatever is under the cursor now, so that window gets its enter.
            let ended_client_grab = self
                .grab
                .is_some_and(super::super::state::Grab::client_owned);
            self.grab = None;
            if ended_client_grab {
                self.resolve_pointer_hover();
            }
            self.refresh_cursor_status();
        }
        // Super+left moves and Ctrl+Super+right resizes from anywhere on the frame or client, the
        // X11 pointer.rs rules. The press is consumed so the client does not see the drag.
        if pressed && mods.logo && (button == BTN_LEFT || (button == BTN_RIGHT && mods.ctrl)) {
            let target_window = match managed_hit {
                Some(Hit::Client(id) | Hit::Titlebar(id) | Hit::Resize(id)) => Some(id),
                _ => None,
            };
            if let Some(id) = target_window {
                self.set_focus(Some(id));
                if button == BTN_LEFT {
                    self.refresh_dock_struts();
                }
                // A fullscreen window grabbed by Super is detached lazily, on the first motion past the
                // drag threshold (`settle_fullscreen_grab`); a bare click leaves it fullscreen.
                // A maximized window resized from here first returns to its restore rect.
                if button != BTN_LEFT {
                    self.detach_maximized_for_resize(id);
                }
                if let Some(managed) = self.model.get(id).cloned() {
                    consumed = true;
                    self.begin_pointer_grab(if button == BTN_LEFT {
                        Grab::move_window(id, pointer_pos, &managed, false, false)
                    } else {
                        Grab::Resize {
                            id,
                            pointer: pointer_pos,
                            start: managed.rect,
                            edge: ResizeEdge::quadrant(managed.rect, location.x, location.y),
                            client_owned: false,
                        }
                    });
                }
            }
        }

        if pressed && !consumed && button == BTN_LEFT {
            match managed_hit {
                Some(Hit::Button(id, action)) => {
                    self.pressed_hit = Some(Hit::Button(id, action));
                    self.set_focus(Some(id));
                    consumed = true;
                }
                Some(Hit::Titlebar(id)) => {
                    self.set_focus(Some(id));
                    self.refresh_dock_struts();
                    if let Some(managed) = self.model.get(id).cloned() {
                        consumed = true;
                        self.begin_pointer_grab(Grab::move_window(
                            id,
                            pointer_pos,
                            &managed,
                            true,
                            false,
                        ));
                    }
                }
                Some(Hit::Resize(id)) => {
                    self.set_focus(Some(id));
                    if let Some(window) = self.model.get(id) {
                        let rect = window.rect;
                        consumed = true;
                        let grab = Grab::Resize {
                            id,
                            pointer: pointer_pos,
                            // The client rect is the origin even for a top corner grabbed in the
                            // titlebar band: `resized` applies the pointer delta to the dragged
                            // edge, so the frame keeps its grab offset and its top tracks the
                            // pointer because the titlebar shift is constant.
                            start: rect,
                            edge: resize_edge_at(
                                window.frame(),
                                rect,
                                self.model.grips_for_rect(rect),
                                location.x,
                                location.y,
                            ),
                            client_owned: false,
                        };
                        self.begin_pointer_grab(grab);
                    }
                }
                Some(Hit::Client(id)) => self.set_focus(Some(id)),
                None if !scene_hit => self.set_focus(None),
                None => {}
            }
        }

        // Right and middle presses on client content activate and raise too (X11 grabs 1-3).
        // They are not consumed, so the client still receives them.
        if pressed
            && !consumed
            && matches!(button, BTN_RIGHT | BTN_MIDDLE)
            && let Some(Hit::Client(id)) = managed_hit
        {
            self.set_focus(Some(id));
        }

        // Clicks on decorations are consumed by the compositor; only client areas see them.
        if !consumed && pointer.current_focus().is_some() {
            if pressed {
                Self::note_forwarded_button(true, button);
                // The xdg move/resize requests may cite only this serial: a client whose press is
                // still held can start the drag, and a stale or invented serial cannot.
                if let Some(focus) = pointer.current_focus() {
                    super::pointer::note_forwarded_press(serial, &focus);
                }
            }
            pointer.button(
                self,
                &ButtonEvent {
                    serial,
                    time,
                    button,
                    state: if pressed {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    },
                },
            );
            pointer.frame(self);
        }
        if had_pointer_grab && !pressed && self.grab.is_none() {
            // The client may still have a persistent constraint. Re-evaluate it after
            // delivering the release, even if the pointer has not moved again.
            self.resolve_pointer_hover();
        }
    }

    pub(super) fn run_titlebar_button(&mut self, id: WindowId, button: Button) {
        match button {
            Button::Close => self.close_window(id),
            Button::Minimize => self.minimize_window(id),
            Button::Maximize => self.toggle_maximize_id(id),
        }
    }
}
