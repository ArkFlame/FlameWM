//! Keyboard input: key dispatch, media keys, and XKB layout settings.

use super::*;
use smithay::backend::input::{GestureBeginEvent, GestureEndEvent, GestureSwipeUpdateEvent};

/// Keymap for the seat's one keyboard, from the saved `keyboardLayout`.
///
/// The layout is resolved by the caller and checked against [`KEYBOARD_LAYOUTS`], so this stays
/// pure: a value outside the list falls back to [`DEFAULT_KEYBOARD_LAYOUT`] instead of leaving the
/// field empty, which would make `xkbcommon` read `XKB_DEFAULT_LAYOUT` from the environment and
/// ignore the setting. Everything else keeps smithay's defaults (system rules/model/variant).
pub(super) fn xkb_config(layout: &str) -> XkbConfig<'static> {
    // Resolve to the `'static` entry from the list rather than the caller's borrow, so the config
    // can outlive the settings string it was parsed from.
    let resolved = KEYBOARD_LAYOUTS
        .iter()
        .copied()
        .find(|candidate| *candidate == layout)
        .unwrap_or(DEFAULT_KEYBOARD_LAYOUT);
    XkbConfig {
        layout: resolved,
        ..XkbConfig::default()
    }
}

/// The `keyboardLayout` saved in the `FlameWM` settings file, for the seat created at startup.
/// A missing or unreadable file leaves the default layout, exactly as an unset settings file does
/// elsewhere in the compositor.
pub(super) fn saved_keyboard_layout() -> String {
    crate::control::startup_settings().map_or_else(
        || DEFAULT_KEYBOARD_LAYOUT.to_owned(),
        |settings| settings.effective().keyboard_layout,
    )
}

/// Reads `keyboardLayout` from `path`, falling back to the default layout. Test-only: startup reads
/// go through `startup_settings`.
#[cfg(test)]
pub fn keyboard_layout_at(path: &std::path::Path) -> String {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| {
            flamewm_platform::settings::ConfigStore::default()
                .parse_snapshot(&text)
                .ok()
        })
        .map_or_else(
            || DEFAULT_KEYBOARD_LAYOUT.to_owned(),
            |settings| settings.effective().keyboard_layout,
        )
}

/// The keymap the seat installs at startup, read from the saved settings file.
pub fn saved_xkb_config() -> XkbConfig<'static> {
    xkb_config(&saved_keyboard_layout())
}

/// The keymap for [`DEFAULT_KEYBOARD_LAYOUT`]. Startup falls back to it when xkbcommon refuses the
/// saved layout, so a bad keymap costs the custom layout and never the whole compositor.
pub fn default_xkb_config() -> XkbConfig<'static> {
    xkb_config(DEFAULT_KEYBOARD_LAYOUT)
}

/// X11 keysym codes of the left and right Super keys (`XK_Super_L`, `XK_Super_R`). Matching on
/// the code is the same test as the keysym names `super_l` / `super_r` without building a `String`.
const KEYSYM_SUPER_L: u32 = 0xffeb;
const KEYSYM_SUPER_R: u32 = 0xffec;
/// X11 keysym code of `XK_Escape`.
const KEYSYM_ESCAPE: u32 = 0xff1b;

/// Whether a keysym code is a modifier Super key.
fn is_super_keysym(code: u32) -> bool {
    code == KEYSYM_SUPER_L || code == KEYSYM_SUPER_R
}

/// Whether the modified keysym needs its own name lookup. Equal keysym codes name the same key, so a
/// second lookup would repeat the first one and only allocate.
fn modified_name_needed(raw_code: Option<u32>, modified_code: u32) -> bool {
    raw_code != Some(modified_code)
}

/// Remembers a keycode whose press a shortcut or grab consumed, so its release is consumed too.
fn record_swallowed(swallowed: &mut Vec<u32>, keycode: u32) {
    swallowed.push(keycode);
}

/// Consumes the pending swallow for `keycode`. Returns true when its release must be dropped.
fn take_swallowed(swallowed: &mut Vec<u32>, keycode: u32) -> bool {
    match swallowed.iter().position(|code| *code == keycode) {
        Some(index) => {
            swallowed.remove(index);
            true
        }
        None => false,
    }
}

/// Drops every pending swallow. A release lost to a VT switch or session pause never arrives,
/// so the entry would otherwise swallow the next press-and-release of that key.
fn forget_swallowed(swallowed: &mut Vec<u32>) {
    swallowed.clear();
}

impl State {
    /// Clears pending swallows when the session pauses or deactivates (VT switch).
    pub(crate) fn forget_swallowed_keys(&mut self) {
        forget_swallowed(&mut self.swallowed_keys);
    }

    /// Sink for a recognised touchpad swipe. The direction-to-action map belongs to the shortcut
    /// owner (see `docs/fusion/hunks/input-swipe-wire.md`); until it lands, a swipe only logs.
    fn on_swipe(&mut self, direction: crate::input::swipe::SwipeDirection) {
        tracing::debug!(?direction, "swipe recognised; no WM action bound");
    }

    pub fn process_input<I: InputBackend>(&mut self, event: InputEvent<I>) {
        // Every input event, forwarded or not, is user activity for ext-idle-notify.
        crate::idle_notify::note_activity(self);
        #[cfg(feature = "drm")]
        self.on_input_for_power();
        // Observation only: the clock is read and the boundary stored while profiling is enabled;
        // otherwise `phase_start` is `None` and no phase code below runs.
        let input_at = crate::profile::phase_start();
        // A forwarded key or an unknown event takes no WM action, so it owes no latency sample.
        let mut dispatched = false;
        // Plain motion (no grab, no focus-follows-mouse) only moves the cursor: it needs a paint but
        // not a shell-mirror rebuild, so it takes the cheaper request.
        let mut plain_motion = false;
        // Motion that changed only titlebar hover (or cancelled a pressed look): the scene paint
        // was already requested and the control mirror did not move.
        let mut hover_only = false;
        match event {
            InputEvent::Keyboard { event } => {
                // A forwarded key changes no pixel by itself: the client repaints on its commit. Only a
                // shortcut action (which may change the scene) asks the compositor for a frame.
                if !self.on_key::<I>(&event) {
                    return;
                }
                dispatched = true;
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let location = event.position_transformed(self.output_size);
                // The previous motion resolved this point's owner; reuse it instead of walking
                // the window stack again before and after the motion.
                let hit_before = self.pointer_hit;
                let hit_after = self.on_motion(location, event.time_msec());
                // Leaving the held control cancels its pressed look; re-entering does not restore it.
                let pressed_cancelled = self.pressed_hit.is_some() && hit_after != self.pressed_hit;
                if pressed_cancelled {
                    self.pressed_hit = None;
                }
                // Only a titlebar button's hover change alters the scene; other hit changes move
                // the cursor image and reuse the cached scene.
                plain_motion = self.grab.is_none()
                    && !self.focus_follows_mouse
                    && !pressed_cancelled
                    && !super::pointer::motion_needs_scene(hit_before, hit_after);
                hover_only = !plain_motion && self.grab.is_none() && !self.focus_follows_mouse;
            }
            InputEvent::PointerButton { event } => {
                self.on_button::<I>(&event);
                dispatched = true;
            }
            InputEvent::PointerAxis { event } => {
                self.on_axis::<I>(&event);
                dispatched = true;
            }
            // Touch, gesture and tablet events are forwarded to clients; none changes WM state by
            // itself, so none sets `dispatched`. The swipe classifier feeds `on_swipe` once per gesture.
            InputEvent::DeviceAdded { device } => {
                self.on_device_added(&device);
                self.on_tablet_device_added(&device);
            }
            InputEvent::DeviceRemoved { device } => self.on_tablet_device_removed(&device),
            InputEvent::TouchDown { event } => self.on_touch_down::<I>(&event),
            InputEvent::TouchMotion { event } => self.on_touch_motion::<I>(&event),
            InputEvent::TouchUp { event } => self.on_touch_up::<I>(&event),
            InputEvent::TouchFrame { event } => self.on_touch_frame::<I>(&event),
            InputEvent::TouchCancel { event } => self.on_touch_cancel::<I>(&event),
            InputEvent::GestureSwipeBegin { event } => {
                self.swipe.begin(event.fingers());
                self.on_swipe_begin::<I>(&event);
            }
            InputEvent::GestureSwipeUpdate { event } => {
                self.swipe.update(event.delta_x(), event.delta_y());
                self.on_swipe_update::<I>(&event);
            }
            InputEvent::GestureSwipeEnd { event } => {
                let direction = self.swipe.end(event.cancelled());
                self.on_swipe_end::<I>(&event);
                if let Some(direction) = direction {
                    self.on_swipe(direction);
                }
            }
            InputEvent::GesturePinchBegin { event } => self.on_pinch_begin::<I>(&event),
            InputEvent::GesturePinchUpdate { event } => self.on_pinch_update::<I>(&event),
            InputEvent::GesturePinchEnd { event } => self.on_pinch_end::<I>(&event),
            InputEvent::GestureHoldBegin { event } => self.on_hold_begin::<I>(&event),
            InputEvent::GestureHoldEnd { event } => self.on_hold_end::<I>(&event),
            InputEvent::TabletToolAxis { event } => self.on_tablet_axis::<I>(&event),
            InputEvent::TabletToolProximity { event } => self.on_tablet_proximity::<I>(&event),
            InputEvent::TabletToolTip { event } => self.on_tablet_tip::<I>(&event),
            InputEvent::TabletToolButton { event } => self.on_tablet_button::<I>(&event),
            _ => {}
        }
        // One boundary: the end of input_dispatch is the start of dispatch_scene. Both phases
        // reuse this single gated timestamp instead of reading the clock twice per event.
        let dispatched_at = crate::profile::phase_start();
        let owed = crate::profile::phase_owed(input_at.is_some(), dispatched);
        crate::profile::phase_between(
            "input_dispatch",
            input_at,
            if owed { dispatched_at } else { None },
        );
        if plain_motion {
            // Nested winit with a host-drawn pointer: the host moves its own cursor, so no frame.
            if self.backend.is_none() || !Self::host_draws_pointer_status(&self.cursor_status) {
                self.request_cursor_paint();
            }
        } else if hover_only {
            // `on_motion` already requested the hover paint; a second request at the same
            // instant would only arm a redundant trailing frame. Request one only when no
            // frame is pending (a pressed-look cancel with no hover change, or a stale hit).
            if !self.redraw_pending() {
                self.request_paint();
                // Armed after the request: the boundary belongs to the scene flag this request raised,
                // and `take_scene_dirty` ends the `dispatch_scene` sample at the paint that takes it.
                if dispatched {
                    self.phase_action_at.set(dispatched_at);
                }
            }
        } else {
            // Unknown events still repaint, but they took no WM action: no scene sample.
            self.request_redraw();
            if dispatched {
                self.phase_action_at.set(dispatched_at);
            }
        }
    }

    /// Routes one key. Returns true when it ran a shortcut action, the only key outcome that needs a frame.
    pub(super) fn on_key<I: InputBackend>(&mut self, event: &impl KeyboardKeyEvent<I>) -> bool {
        self.on_key_raw(event.key_code(), event.state(), event.time_msec())
    }

    /// Key core shared by libinput and the virtual keyboard. `keycode` is an xkb keycode (evdev + 8),
    /// `time` is in milliseconds. Returns true when a shortcut action ran.
    pub(crate) fn on_key_raw(
        &mut self,
        keycode: smithay::input::keyboard::Keycode,
        key_state: KeyState,
        time: u32,
    ) -> bool {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        let serial = next_serial();
        if !crate::session_lock::shortcuts_active(self.session_locked) {
            // Locked: every key belongs to the lock client. No WM shortcut may act on the windows
            // behind the lock (close, focus cycling, launchers), so none is intercepted. A release
            // whose press a shortcut consumed before the lock is dropped too: the lock client never
            // saw that press, and the pending entry must not outlive its key.
            let _ = self.pin_focus_to_lock();
            keyboard.input::<(), _>(self, keycode, key_state, serial, time, |state, _, _| {
                if key_state == KeyState::Released
                    && take_swallowed(&mut state.swallowed_keys, keycode.raw())
                {
                    FilterResult::Intercept(())
                } else {
                    FilterResult::Forward
                }
            });
            return false;
        }
        let shortcuts = std::mem::take(&mut self.shortcuts);

        let action = keyboard.input::<Option<String>, _>(
            self,
            keycode,
            key_state,
            serial,
            time,
            |state, mods, handle| {
                // Super is recognised by keysym code, so the common release and every forwarded
                // key allocate no keysym name. Names are only built on the press path below.
                let raw_code = handle
                    .raw_latin_sym_or_raw_current_sym()
                    .map(|sym| sym.raw());
                let modified_code = handle.modified_sym().raw();
                let is_super =
                    raw_code.is_some_and(is_super_keysym) || is_super_keysym(modified_code);
                if key_state == KeyState::Pressed {
                    if is_super {
                        // Bare Super: decided on release, so Super+x chords never also toggle the menu.
                        state.super_tap = true;
                        return FilterResult::Intercept(None);
                    }
                    // Escape closes an open Alt+Tab switcher without activating; the press and its
                    // release are consumed so the focused game never sees the key.
                    if (raw_code == Some(KEYSYM_ESCAPE) || modified_code == KEYSYM_ESCAPE)
                        && state
                            .control
                            .as_ref()
                            .is_some_and(|service| service.cancel_open_switcher())
                    {
                        // The overlay is gone: the next frame may return to direct scanout (G28).
                        state.request_redraw();
                        record_swallowed(&mut state.swallowed_keys, keycode.raw());
                        return FilterResult::Intercept(None);
                    }
                    // An open Alt+F7/F8 grab owns its arrow, Return and Escape presses.
                    if state.kbd_grab.is_some() && state.keyboard_grab_key(modified_code) {
                        record_swallowed(&mut state.swallowed_keys, keycode.raw());
                        return FilterResult::Intercept(None);
                    }
                    state.super_tap = false;
                    // Unshifted symbol first: `Ctrl+Alt` is level 3 on several layouts, where
                    // `modified_sym` names a different keysym than the chord (or no single keysym).
                    // Lowercase in place: the lookup needs lowercase names only.
                    let mut raw = handle
                        .raw_latin_sym_or_raw_current_sym()
                        .map_or_else(String::new, xkb::keysym_get_name);
                    raw.make_ascii_lowercase();
                    // The modified name is built only when it can differ from the raw one; on an
                    // unshifted, unmodified key both keysyms are equal and the second String is skipped.
                    let modified_owned: String;
                    let modified: &str = if modified_name_needed(raw_code, modified_code) {
                        let mut name = xkb::keysym_get_name(handle.modified_sym());
                        name.make_ascii_lowercase();
                        modified_owned = name;
                        &modified_owned
                    } else {
                        &raw
                    };
                    let mods = mods_of(mods);
                    let found = name_candidates(&raw, modified)
                        .find_map(|name| shortcuts.action_for(mods, name))
                        .map(str::to_owned);
                    return match found {
                        Some(action) => {
                            record_swallowed(&mut state.swallowed_keys, keycode.raw());
                            FilterResult::Intercept(Some(action))
                        }
                        None => FilterResult::Forward,
                    };
                }
                if is_super {
                    let tapped = std::mem::take(&mut state.super_tap);
                    let action = tapped.then(|| ACTION_TOGGLE_START_MENU.to_owned());
                    return FilterResult::Intercept(action);
                }
                if take_swallowed(&mut state.swallowed_keys, keycode.raw()) {
                    FilterResult::Intercept(None)
                } else {
                    FilterResult::Forward
                }
            },
        );
        self.shortcuts = shortcuts;
        if let Some(Some(action)) = action {
            self.dispatch_action(&action);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod modified_name_tests {
    use super::modified_name_needed;

    #[test]
    fn equal_keysyms_skip_the_second_lookup() {
        assert!(!modified_name_needed(Some(0x61), 0x61));
    }

    #[test]
    fn shifted_keysym_needs_its_own_name() {
        assert!(modified_name_needed(Some(0x61), 0x41));
    }

    #[test]
    fn missing_raw_name_needs_the_modified_one() {
        assert!(modified_name_needed(None, 0x41));
    }
}

#[cfg(test)]
mod swallow_tests {
    use super::{forget_swallowed, record_swallowed, take_swallowed};

    /// A press consumed as a shortcut swallows exactly one release; a second release is forwarded.
    #[test]
    fn normal_swallow_consumes_one_release() {
        let mut swallowed = Vec::new();
        record_swallowed(&mut swallowed, 30);
        assert!(take_swallowed(&mut swallowed, 30));
        assert!(swallowed.is_empty());
        assert!(!take_swallowed(&mut swallowed, 30));
    }

    /// Releases of other keys leave a pending swallow alone.
    #[test]
    fn unrelated_release_keeps_pending_swallow() {
        let mut swallowed = Vec::new();
        record_swallowed(&mut swallowed, 30);
        assert!(!take_swallowed(&mut swallowed, 31));
        assert_eq!(swallowed, vec![30]);
    }

    /// A shortcut press before the lock whose release arrives while locked is consumed then, so the
    /// key's next unlocked press is forwarded and its release is not swallowed as stale.
    #[test]
    fn release_during_lock_clears_entry() {
        let mut swallowed = Vec::new();
        record_swallowed(&mut swallowed, 30);
        assert!(take_swallowed(&mut swallowed, 30));
        assert!(!take_swallowed(&mut swallowed, 30));
    }

    /// A release lost to a pause never arrives; clearing on pause stops the entry from swallowing the
    /// next press-and-release after unlock.
    #[test]
    fn pause_clears_pending_swallows() {
        let mut swallowed = Vec::new();
        record_swallowed(&mut swallowed, 30);
        record_swallowed(&mut swallowed, 46);
        forget_swallowed(&mut swallowed);
        assert!(swallowed.is_empty());
        assert!(!take_swallowed(&mut swallowed, 30));
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::{default_xkb_config, xkb_config};
    use flamewm_api::settings::{DEFAULT_KEYBOARD_LAYOUT, KEYBOARD_LAYOUTS};

    /// The fallback keymap is a layout the list supports, so an unsupported saved value always
    /// resolves to a keymap that exists in the supported set.
    #[test]
    fn default_keymap_is_a_supported_layout() {
        assert!(KEYBOARD_LAYOUTS.contains(&DEFAULT_KEYBOARD_LAYOUT));
        assert_eq!(default_xkb_config().layout, DEFAULT_KEYBOARD_LAYOUT);
    }

    /// A saved value outside the list never reaches xkbcommon as an empty field: it becomes the
    /// default keymap, so the startup fallback has the same layout as a missing setting.
    #[test]
    fn unsupported_saved_layout_resolves_to_the_default_keymap() {
        assert_eq!(
            xkb_config("not-a-layout").layout,
            default_xkb_config().layout
        );
        assert_eq!(xkb_config("").layout, DEFAULT_KEYBOARD_LAYOUT);
    }
}
