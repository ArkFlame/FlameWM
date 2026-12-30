//! Keyboard input: key dispatch, media keys, and XKB layout settings.

use super::*;
use flamewm_platform::shortcuts::ACTION_WINDOW_TRUE_FULLSCREEN;
use smithay::backend::input::{GestureBeginEvent, GestureEndEvent, GestureSwipeUpdateEvent};
use smithay::input::Seat;
use smithay::input::keyboard::ModifiersState;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat,
};
use std::path::Path;

/// Keymap for the seat's one keyboard, from the saved `keyboardLayout`.
///
/// The layout is resolved by the caller and checked against [`KEYBOARD_LAYOUTS`], so this stays
/// pure: a value outside the list falls back to [`DEFAULT_KEYBOARD_LAYOUT`] instead of leaving the
/// field empty, which would make `xkbcommon` read `XKB_DEFAULT_LAYOUT` from the environment and
/// ignore the setting. Everything else keeps smithay's defaults (system rules/model/variant).
pub(super) fn xkb_config(layout: &str) -> XkbConfig<'static> {
    XkbConfig {
        layout: resolved_layout(layout),
        ..XkbConfig::default()
    }
}

/// The `'static` entry of [`KEYBOARD_LAYOUTS`] that `layout` names, or the default for anything
/// else. Resolving to the list entry lets a config outlive the settings string it was parsed from.
#[must_use]
pub fn resolved_layout(layout: &str) -> &'static str {
    KEYBOARD_LAYOUTS
        .iter()
        .copied()
        .find(|candidate| *candidate == layout)
        .unwrap_or(DEFAULT_KEYBOARD_LAYOUT)
}

/// Pushes `layout` to the live seat keyboard, so a `keyboardLayout` edit types in the new layout
/// with no restart. smithay recompiles the keymap and keeps the modifier state; a keymap xkbcommon
/// refuses leaves the current one in place and is reported to the caller.
pub fn apply_keyboard_layout(
    state: &mut State,
    layout: &str,
) -> Result<(), smithay::input::keyboard::Error> {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return Ok(());
    };
    let result = keyboard.set_xkb_config(state, xkb_config(layout));
    // A new keymap can change what a keycode means, so the media-key answers are stale. A refused
    // keymap leaves the old one live, and its cached answers stay valid.
    if result.is_ok() {
        MEDIA_KEY_CACHE.with(|cache| cache.set([None; MEDIA_KEY_CACHE_LEN]));
    }
    result
}

/// The `keyboardLayout` saved in the `FlameWM` settings file, for the seat created at startup.
/// A missing or unreadable file leaves the default layout, exactly as an unset settings file does
/// elsewhere in the compositor.
pub fn saved_keyboard_layout() -> String {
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

/// The login screen's export, written by the root helper. Greeter mode reads its `keyboardLayout`
/// from here: the greeter reads no user settings, so the seat must not take the layout from them.
const GREETER_EXPORT_FILE: &str = "/var/lib/flamedm/export/lock.toml";
/// The same cap the greeter puts on its export.
const GREETER_EXPORT_MAX_BYTES: u64 = 1 << 20;

/// The layout the seat starts with: the login screen's export in greeter mode, the saved setting
/// otherwise.
pub fn startup_keyboard_layout(greeter: bool) -> String {
    if greeter {
        greeter_keyboard_layout_at(Path::new(GREETER_EXPORT_FILE))
    } else {
        saved_keyboard_layout()
    }
}

/// `keyboardLayout` from the login screen's export, resolved against [`KEYBOARD_LAYOUTS`]. A missing,
/// untrusted or oversized export, or a value outside the list, gives the default layout.
pub(super) fn greeter_keyboard_layout_at(path: &Path) -> String {
    let text = read_trusted_export(path);
    let layout = text
        .as_deref()
        .and_then(export_keyboard_layout)
        .unwrap_or(DEFAULT_KEYBOARD_LAYOUT);
    resolved_layout(layout).to_owned()
}

/// The last `keyboardLayout=` line of an export, with surrounding whitespace and quotes removed.
pub(super) fn export_keyboard_layout(text: &str) -> Option<&str> {
    text.lines().rev().find_map(|line| {
        let (key, raw) = line.split_once('=')?;
        (key.trim() == "keyboardLayout").then(|| raw.trim().trim_matches('"'))
    })
}

/// Reads an export file only when it and its directory are root-owned and not writable by group or
/// others, and never through a symlink. The greeter applies the same rule to its own export.
fn read_trusted_export(path: &Path) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let trusted = |meta: &std::fs::Metadata| meta.uid() == 0 && meta.mode() & 0o022 == 0;
    let dir = std::fs::symlink_metadata(path.parent()?).ok()?;
    if !dir.is_dir() || !trusted(&dir) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || !trusted(&meta) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(GREETER_EXPORT_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let len = u64::try_from(bytes.len()).ok()?;
    (len <= GREETER_EXPORT_MAX_BYTES).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// Installs the seat's keymap for `layout` and returns the layout the seat now uses. xkbcommon can
/// refuse a keymap (missing xkeyboard-config data, a layout it cannot compile). The default is then
/// installed instead and returned, so the caller records the layout that is actually live.
pub fn install_seat_keyboard(
    seat: &mut Seat<State>,
    layout: &str,
    repeat_delay: i32,
    repeat_rate: i32,
) -> Result<&'static str, Box<dyn std::error::Error>> {
    let requested = resolved_layout(layout);
    match seat.add_keyboard(xkb_config(requested), repeat_delay, repeat_rate) {
        Ok(_) => Ok(requested),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: keymap for layout {requested} failed ({error}); using the default layout"
            );
            seat.add_keyboard(default_xkb_config(), repeat_delay, repeat_rate)?;
            Ok(DEFAULT_KEYBOARD_LAYOUT)
        }
    }
}

/// The keymap for [`DEFAULT_KEYBOARD_LAYOUT`]. Startup falls back to it when xkbcommon refuses the
/// saved layout, so a bad keymap costs the custom layout and never the whole compositor.
pub fn default_xkb_config() -> XkbConfig<'static> {
    xkb_config(DEFAULT_KEYBOARD_LAYOUT)
}

/// X11 keysym codes of the left and right Super keys (`XK_Super_L`, `XK_Super_R`). Matching on
/// the code is the same test as the keysym names `super_l` / `super_r` without building a `String`.
pub(super) const KEYSYM_SUPER_L: u32 = 0xffeb;
pub(super) const KEYSYM_SUPER_R: u32 = 0xffec;
/// X11 keysym code of `XK_Escape`.
const KEYSYM_ESCAPE: u32 = 0xff1b;
/// `XK_Return` and `XK_KP_Enter`: the Alt+Enter chord of the true fullscreen toggle.
const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_KP_ENTER: u32 = 0xff8d;

/// Bare Alt+Return (no Ctrl, Shift or Super): true fullscreen toggle, not a registry grab.
/// Takes plain flags so the chord rule stays testable without a smithay modifier state.
fn is_alt_return(raw_code: Option<u32>, modified_code: u32, held: AltChordMods) -> bool {
    let return_key = |code: u32| code == KEYSYM_RETURN || code == KEYSYM_KP_ENTER;
    held.alt
        && !held.ctrl
        && !held.shift
        && !held.logo
        && (raw_code.is_some_and(return_key) || return_key(modified_code))
}

/// The modifier flags the Alt+Return chord reads from the seat.
#[derive(Clone, Copy)]
struct AltChordMods {
    alt: bool,
    ctrl: bool,
    shift: bool,
    logo: bool,
}

impl AltChordMods {
    fn of(mods: &ModifiersState) -> Self {
        Self {
            alt: mods.alt,
            ctrl: mods.ctrl,
            shift: mods.shift,
            logo: mods.logo,
        }
    }
}

/// Facts the Alt+Return route reads from the focused window and the seat. Plain flags keep the rule
/// testable without a `State`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AltReturnFocus {
    /// The Alt+Tab switcher is open: it owns the chord, so Alt+Return passes through untouched.
    switcher_open: bool,
    /// The focused Wayland surface holds an active keyboard-shortcuts-inhibitor (see
    /// [`State::keyboard_shortcuts_inhibited_for_focus`]).
    shortcuts_inhibited: bool,
    /// The focused window is fullscreen now, so Alt+Return may leave fullscreen.
    fullscreen_now: bool,
    /// The focused client has asked for fullscreen at some point (`Managed::fullscreen_requested`),
    /// so Alt+Return may enter it from a windowed state.
    asked_fullscreen: bool,
    /// The focused window is borderless: a detached borderless placement, including an inferred
    /// output cover (`Managed::borderless_detached`). A large windowed window is not borderless. It
    /// may enter true fullscreen without asking for it.
    borderless: bool,
    /// The focused window holds pointer capture (its own hidden cursor or an active lock or confine),
    /// read from the capture owner (`State::refresh_capture`). A captured windowed game may enter
    /// fullscreen the same way.
    captured: bool,
}

/// Outcome of a bare Alt+Return press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AltReturnRoute {
    /// Forward to the client untouched: an open switcher owns the chord. No action, no swallow.
    Forward,
    /// Not a fullscreen case: fall through to the shortcut-registry lookup, so a user binding on
    /// Alt+Return still runs. Unbound, the lookup forwards the press as usual.
    Registry,
    /// Consume the press and toggle true fullscreen.
    Toggle,
}

/// Two-way Alt+Return toggle. A window that is fullscreen now (game or X11 client included, so it
/// toggles back out), borderless, captured, or asked for fullscreen toggles. An open switcher or an
/// active shortcut inhibitor keeps the key. Terminals, dialogs and other windowed windows that hold
/// no capture receive Alt+Return.
fn alt_return_route(focus: AltReturnFocus) -> AltReturnRoute {
    if focus.switcher_open || focus.shortcuts_inhibited {
        return AltReturnRoute::Forward;
    }
    if focus.fullscreen_now || focus.asked_fullscreen || focus.borderless || focus.captured {
        AltReturnRoute::Toggle
    } else {
        AltReturnRoute::Registry
    }
}

/// Reads the Alt+Return facts from the live compositor state.
fn alt_return_focus(state: &State) -> AltReturnFocus {
    let focused_window = state.focused.and_then(|id| state.model.get(id));
    let fullscreen_now = focused_window.is_some_and(|window| window.mode == Mode::Fullscreen);
    let asked_fullscreen = focused_window.is_some_and(crate::model::Managed::asked_fullscreen);
    let borderless = focused_window.is_some_and(crate::model::Managed::borderless_detached);
    AltReturnFocus {
        borderless,
        // Capture owner of the focused window: true only for the focused window that holds a constraint
        // or hidden cursor while it owns the keyboard. Read-only (no `CAPTURED` thread-local write).
        captured: state.is_capturing(),
        switcher_open: state
            .control
            .as_ref()
            .is_some_and(|service| service.switcher_open()),
        shortcuts_inhibited: state.keyboard_shortcuts_inhibited_for_focus(),
        fullscreen_now,
        asked_fullscreen,
    }
}

/// Whether a key press goes straight to the focused client. While its shortcut inhibitor is active,
/// every compositor chord (Alt+Return, Super tap, the shortcut registry) passes through, except the
/// escape key: Escape keeps closing an open Alt+Tab switcher or Alt+F7/F8 grab, as before.
fn inhibited_press_forwards(inhibited: bool, escape_key: bool) -> bool {
    inhibited && !escape_key
}

impl State {
    /// Whether the keyboard focus holds an active shortcuts-inhibitor. Activation is kept in step
    /// with focus by [`State::sync_shortcuts_inhibitor`] (run on every `focus_changed`, on
    /// `new_inhibitor`, and cleared by `inhibitor_destroyed`), so the cached handle is the focused
    /// surface's active inhibitor and no per-key surface lookup is needed.
    pub(crate) fn keyboard_shortcuts_inhibited_for_focus(&self) -> bool {
        self.active_shortcuts_inhibitor.as_ref().is_some_and(
            smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitor::is_active,
        )
    }

    /// Activates the inhibitor of `focus` (if it has one) and releases the previously activated one.
    /// An inhibitor is active only while its surface holds keyboard focus.
    pub(crate) fn sync_shortcuts_inhibitor(
        &mut self,
        focus: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    ) {
        let next: Option<KeyboardShortcutsInhibitor> = focus
            .as_ref()
            .filter(|surface| {
                surface.client().is_some_and(|client| {
                    crate::compat::global_visible(
                        &client,
                        "zwp_keyboard_shortcuts_inhibit_manager_v1",
                    )
                })
            })
            .and_then(|surface| self.seat.keyboard_shortcuts_inhibitor_for_surface(surface));
        if self.active_shortcuts_inhibitor == next {
            return;
        }
        if let Some(previous) = self.active_shortcuts_inhibitor.take() {
            previous.inactivate();
        }
        if let Some(inhibitor) = next {
            inhibitor.activate();
            self.active_shortcuts_inhibitor = Some(inhibitor);
        }
    }
}

/// Whether a keysym code is a modifier Super key.
fn is_super_keysym(code: u32) -> bool {
    code == KEYSYM_SUPER_L || code == KEYSYM_SUPER_R
}

/// Whether a Super press can become a tap. With Ctrl, Alt or Shift already held it is part of a
/// chord, as on X11 (`is_bare_state`).
fn super_press_arms(ctrl: bool, alt: bool, shift: bool) -> bool {
    !(ctrl || alt || shift)
}

/// Whether the modified keysym needs its own name lookup. Equal keysym codes name the same key, so a
/// second lookup would repeat the first one and only allocate.
fn modified_name_needed(raw_code: Option<u32>, modified_code: u32) -> bool {
    raw_code != Some(modified_code)
}

/// XF86 keysyms (keysymdef.h) of the brightness and volume keys. They belong to the platform service,
/// so they never wake dark outputs or get swallowed.
const MEDIA_KEYSYMS: [u32; 5] = [
    0x1008_ff02,
    0x1008_ff03,
    0x1008_ff11,
    0x1008_ff12,
    0x1008_ff13,
];

/// Size of `MEDIA_KEY_CACHE`: xkb keycodes are evdev codes plus 8 and fit below 256.
const MEDIA_KEY_CACHE_LEN: usize = 256;

thread_local! {
    /// Per-keycode result of `State::is_media_keycode`, filled on first sight. The XKB walk takes
    /// the keyboard and xkb mutexes on every key event, so the boolean is remembered instead.
    /// Cleared by `apply_keyboard_layout` on every successful keymap change, because a layout change
    /// can change a keycode's keysyms. Any new keymap or group switch must clear it too.
    static MEDIA_KEY_CACHE: std::cell::Cell<[Option<bool>; MEDIA_KEY_CACHE_LEN]> =
        const { std::cell::Cell::new([None; MEDIA_KEY_CACHE_LEN]) };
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

/// On a fresh press (`held_before` false) drops a stale swallow for `keycode`, so its press is not eaten
/// and its later release is forwarded. A repeat of a still-held key keeps its entry. Returns true when
/// a stale entry was dropped.
fn clear_stale_swallow(swallowed: &mut Vec<u32>, keycode: u32, held_before: bool) -> bool {
    if held_before {
        return false;
    }
    let before = swallowed.len();
    swallowed.retain(|code| *code != keycode);
    swallowed.len() != before
}

/// Drops every pending swallow. A release lost to a VT switch or session pause never arrives,
/// so the entry would otherwise swallow the next press-and-release of that key.
fn forget_swallowed(swallowed: &mut Vec<u32>) {
    swallowed.clear();
}

impl State {
    /// Clears pending swallows when the session pauses or deactivates (VT switch) and when the
    /// focus moves. A bare Super press is armed as a tap and decided on release, so a release lost
    /// to a pause or landing on a window focused after the press must not still open the launcher.
    pub(crate) fn forget_swallowed_keys(&mut self) {
        forget_swallowed(&mut self.swallowed_keys);
        self.super_tap = false;
        // A forwarded Super press went to the old client; its release must not reach the new one.
        self.super_forwarded = false;
    }

    /// Releases every key the seat still believes held, after the last keyboard goes away.
    ///
    /// An unplugged keyboard never delivers its releases, so a modifier would stay latched and a
    /// pending swallow would eat an unrelated release later. Every release goes through the same
    /// `input` path as a real key; the filter always forwards, so no shortcut runs and only the
    /// client's key and modifier state change.
    pub(crate) fn release_all_pressed_keys(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            self.forget_swallowed_keys();
            return;
        };
        // A release is still a key: while locked, it must not reach an input method's grab.
        crate::handlers::release_keyboard_grab_for_lock(self);
        // No backend timestamp here: use the monotonic clock such events follow.
        let time = monotonic_msec();
        for keycode in keyboard.pressed_keys() {
            let serial = next_serial();
            let _ = keyboard.input::<(), _>(
                self,
                keycode,
                KeyState::Released,
                serial,
                time,
                |_, _, _| FilterResult::Forward,
            );
        }
        self.forget_swallowed_keys();
    }

    /// Whether the key's active-layout keysyms include an XF86 media or backlight key. Read before the
    /// key reaches smithay, so the wake rule can exempt it.
    fn is_media_keycode(&mut self, keycode: smithay::input::keyboard::Keycode) -> bool {
        let raw = keycode.raw();
        let slot = ((raw as usize) < MEDIA_KEY_CACHE_LEN).then_some(raw as usize);
        if let Some(slot) = slot
            && let Some(cached) = MEDIA_KEY_CACHE.with(|cache| cache.get()[slot])
        {
            return cached;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        let is_media = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            let layout = xkb.active_layout();
            xkb.raw_syms_for_key_in_layout(keycode, layout)
                .iter()
                .any(|sym| MEDIA_KEYSYMS.contains(&sym.raw()))
        });
        if let Some(slot) = slot {
            MEDIA_KEY_CACHE.with(|cache| {
                let mut table = cache.get();
                table[slot] = Some(is_media);
                cache.set(table);
            });
        }
        is_media
    }

    /// Sink for a recognised touchpad swipe. The action for each finger count and direction lives
    /// in `swipe_actions`.
    fn on_swipe(&mut self, direction: crate::input::swipe::SwipeDirection) {
        self.dispatch_swipe(direction);
    }

    pub fn process_input<I: InputBackend>(&mut self, event: InputEvent<I>) {
        // Keys are classified before the wake. A media key neither wakes nor is swallowed. A key press
        // that wakes dark outputs is dropped below; `power_off` is sampled before `note_input_activity`.
        let mut is_media_key = false;
        let mut swallowed_press = None;
        if let InputEvent::Keyboard { event: key } = &event {
            let keycode = key.key_code();
            is_media_key = self.is_media_keycode(keycode);
            let power_off = self.output_power.wakes_on_input();
            let pressed = key.state() == KeyState::Pressed;
            if pressed
                && super::activity::should_swallow_wake(
                    power_off,
                    super::activity::ActivityClass::Key,
                    is_media_key,
                )
            {
                swallowed_press = Some(keycode.raw());
            }
        }
        let mut swallowed_button = None;
        if let InputEvent::PointerButton { event: button } = &event
            && super::pointer::wake_swallows_button_press(
                super::pointer::swallow_wake_button_enabled(),
                self.output_power.wakes_on_input(),
                button.state() == ButtonState::Pressed,
            )
        {
            swallowed_button = Some(button.button_code());
        }
        // One shared activity call for every physical class that reaches here (keys, pointer
        // button/axis/absolute motion, touch, gesture, tablet). Relative motion enters through
        // drm/input.rs `handle_input` and calls `note_input_activity` there, so it is never counted twice.
        if !is_media_key
            && let Some(class) = super::activity::activity_class(&event)
            && super::activity::counts_as_activity(class)
        {
            self.note_class_activity(class);
        }
        if let Some(code) = swallowed_button {
            super::pointer::record_swallowed_button_press(code);
            return;
        }
        // The swallowed press never reaches smithay, so its pressed state stays clear. Its release is
        // recorded here and consumed by `on_key_raw`, so no release reaches the client without its press.
        if let Some(keycode) = swallowed_press {
            record_swallowed(&mut self.swallowed_keys, keycode);
            return;
        }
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
                // As KWin: an absolute device spans the whole desktop, not the primary output.
                let location = match crate::output_layout::layout_bounds(&self.pointer_layout) {
                    Some(all) => {
                        event.position_transformed((all.w, all.h).into())
                            + smithay::utils::Point::from((f64::from(all.x), f64::from(all.y)))
                    }
                    None => event.position_transformed(self.output_size),
                };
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
                super::swipe_actions::begin_gesture(event.fingers());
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
        // While locked, an input method's keyboard grab would take this key before the lock client.
        crate::handlers::release_keyboard_grab_for_lock(self);
        // The surface can die after its X window was removed; never send a key into a dead one.
        self.rehome_keyboard_focus(None);
        let serial = next_serial();
        if !crate::session_lock::shortcuts_active(self.session_locked) {
            // Locked: every key belongs to the lock client. No WM shortcut may act on the windows
            // behind the lock (close, focus cycling, launchers), so none is intercepted. A release
            // whose press a shortcut consumed before the lock is dropped too: the lock client never
            // saw that press, and the pending entry must not outlive its key.
            // A latch armed before the lock must not reach the first shortcut after unlock.
            self.sticky.clear();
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
        let mut shortcuts = std::mem::take(&mut self.shortcuts);
        // Read before the input call: `pressed_keys` locks smithay's keyboard mutex, which the filter
        // closure already holds. Only needed while a swallow is pending.
        let held_before = key_state == KeyState::Pressed
            && !self.swallowed_keys.is_empty()
            && keyboard.pressed_keys().contains(&keycode);

        let action = keyboard.input::<Option<String>, _>(
            self,
            keycode,
            key_state,
            serial,
            time,
            |state, mods, handle| {
                // Super is recognised by keysym code, so the common release and every forwarded
                // key allocate no keysym name. Names are only built on the press path below.
                let raw_sym = handle.raw_latin_sym_or_raw_current_sym();
                let raw_code = raw_sym.as_ref().map(|sym| sym.raw());
                let modified_code = handle.modified_sym().raw();
                let is_super =
                    raw_code.is_some_and(is_super_keysym) || is_super_keysym(modified_code);
                let sticky_role = sticky_keys::role(raw_code);
                // Read before any early return below, as on X11: a modifier press arms or locks its
                // latch, and every other press takes an armed latch even when no shortcut runs.
                let latched = match (key_state, sticky_role) {
                    (KeyState::Pressed, sticky_keys::StickyRole::Other) => {
                        state.sticky_press(sticky_role, mods)
                    }
                    (KeyState::Pressed, sticky_keys::StickyRole::Modifier(_)) => {
                        state.sticky_press(sticky_role, mods);
                        0
                    }
                    _ => 0,
                };
                if key_state == KeyState::Pressed {
                    // A fresh press (not a repeat of a held key) means the earlier release was lost:
                    // drop the stale swallow so this press and its release run normally.
                    clear_stale_swallow(&mut state.swallowed_keys, keycode.raw(), held_before);
                    // An open Present Windows overview owns its arrow, Return and Escape presses, ahead of
                    // any inhibitor or grab. The press and its release are consumed, so no client sees them.
                    if state.overview_keysym(modified_code) {
                        record_swallowed(&mut state.swallowed_keys, keycode.raw());
                        return FilterResult::Intercept(None);
                    }
                    // A focused client with an active shortcuts-inhibitor owns every chord but Escape.
                    let escape_key =
                        raw_code == Some(KEYSYM_ESCAPE) || modified_code == KEYSYM_ESCAPE;
                    if inhibited_press_forwards(
                        state.keyboard_shortcuts_inhibited_for_focus(),
                        escape_key,
                    ) {
                        // A bare Super press before the inhibitor must not open the menu on release.
                        state.super_tap = false;
                        // The client got this press, so it gets the release, even if the inhibitor
                        // ends first.
                        if is_super {
                            state.super_forwarded = true;
                        }
                        return FilterResult::Forward;
                    }
                    if is_super {
                        // Bare Super: decided on release, so Super+x chords never also toggle the menu.
                        state.super_tap = super_press_arms(mods.ctrl, mods.alt, mods.shift);
                        state.super_forwarded = false;
                        return FilterResult::Intercept(None);
                    }
                    // Any other press makes Super a chord, not a tap. Cleared before the early returns
                    // below (Escape, Alt+Return, grabs), which would otherwise leave the tap armed.
                    state.super_tap = false;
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
                    // Escape during a pointer move or resize puts the window back and ends the grab.
                    if (raw_code == Some(KEYSYM_ESCAPE) || modified_code == KEYSYM_ESCAPE)
                        && state.cancel_pointer_grab()
                    {
                        record_swallowed(&mut state.swallowed_keys, keycode.raw());
                        return FilterResult::Intercept(None);
                    }
                    // An open Alt+F7/F8 grab owns its arrow, Return and Escape presses.
                    if state.kbd_grab.is_some() && state.keyboard_grab_key(modified_code) {
                        record_swallowed(&mut state.swallowed_keys, keycode.raw());
                        return FilterResult::Intercept(None);
                    }
                    if is_alt_return(raw_code, modified_code, AltChordMods::of(mods)) {
                        match alt_return_route(alt_return_focus(state)) {
                            AltReturnRoute::Forward => return FilterResult::Forward,
                            // Not a fullscreen case: the registry lookup below decides (user bindings only).
                            AltReturnRoute::Registry => {}
                            AltReturnRoute::Toggle => {
                                // A held key re-arrives with its keycode still swallowed: only the first press toggles.
                                if state.swallowed_keys.contains(&keycode.raw()) {
                                    return FilterResult::Intercept(None);
                                }
                                record_swallowed(&mut state.swallowed_keys, keycode.raw());
                                let action = ACTION_WINDOW_TRUE_FULLSCREEN.to_owned();
                                return FilterResult::Intercept(Some(action));
                            }
                        }
                    }
                    // Unshifted symbol first: `Ctrl+Alt` is level 3 on several layouts, where
                    // `modified_sym` names a different keysym than the chord (or no single keysym).
                    // Lowercase in place: the lookup needs lowercase names only.
                    // Names come from the keysym-name cache in `shortcuts`: a keysym's name never
                    // changes, so it is formatted once, not on every press (no String per key).
                    if let Some(sym) = raw_sym {
                        shortcuts.intern_name(sym.raw(), move || xkb::keysym_get_name(sym));
                    }
                    // The modified name is looked up only when it can differ from the raw one; on an
                    // unshifted, unmodified key both keysyms are equal and the lookup is skipped.
                    let need_modified = modified_name_needed(raw_code, modified_code);
                    if need_modified {
                        shortcuts.intern_name(modified_code, || {
                            xkb::keysym_get_name(handle.modified_sym())
                        });
                    }
                    let raw_name = raw_code.map_or("", |code| shortcuts.name(code));
                    let modified = if need_modified {
                        shortcuts.name(modified_code)
                    } else {
                        raw_name
                    };
                    // A latched modifier steers this shortcut lookup only; clients get the key as typed.
                    let mods = sticky_keys::with_latched(mods_of(mods), latched);
                    let found = name_candidates(raw_name, modified)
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
                    // A forwarded Super press is released to the same client, whatever the
                    // inhibitor state is now. Only an intercepted press has its release consumed.
                    if std::mem::take(&mut state.super_forwarded) {
                        return FilterResult::Forward;
                    }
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
            // The press was consumed and its swallow recorded before dispatch. A focus change in the
            // action clears every swallow (`set_focus`), which would forward this key's release to the
            // new client that never saw the press. Re-insert the entry so that release stays consumed.
            let swallowed_before = self.swallowed_keys.contains(&keycode.raw());
            self.dispatch_action(&action);
            if swallowed_before && !self.swallowed_keys.contains(&keycode.raw()) {
                record_swallowed(&mut self.swallowed_keys, keycode.raw());
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
mod alt_return_tests {
    use super::{
        AltChordMods, AltReturnFocus, AltReturnRoute, KEYSYM_KP_ENTER, KEYSYM_RETURN,
        alt_return_route, inhibited_press_forwards, is_alt_return,
    };

    const ALT: AltChordMods = AltChordMods {
        alt: true,
        ctrl: false,
        shift: false,
        logo: false,
    };

    const IDLE: AltReturnFocus = AltReturnFocus {
        switcher_open: false,
        shortcuts_inhibited: false,
        fullscreen_now: false,
        asked_fullscreen: false,
        borderless: false,
        captured: false,
    };

    #[test]
    fn windowed_focus_forwards_alt_return() {
        assert_eq!(alt_return_route(IDLE), AltReturnRoute::Registry);
    }

    #[test]
    fn borderless_window_enters_fullscreen_without_asking() {
        let focus = AltReturnFocus {
            borderless: true,
            ..IDLE
        };
        assert!(!focus.asked_fullscreen && !focus.fullscreen_now);
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn borderless_without_pointer_capture_still_toggles() {
        // A borderless window that holds no lock, confine or hidden-cursor capture is routed the same way.
        let focus = AltReturnFocus {
            borderless: true,
            captured: false,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn captured_windowed_window_toggles_in() {
        // A windowed game that owns a hidden cursor or a constraint (captured) toggles like a borderless one.
        let focus = AltReturnFocus {
            captured: true,
            ..IDLE
        };
        assert!(!focus.fullscreen_now && !focus.asked_fullscreen && !focus.borderless);
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn captured_window_behind_open_switcher_forwards() {
        let focus = AltReturnFocus {
            captured: true,
            switcher_open: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Forward);
    }

    #[test]
    fn inhibited_borderless_window_forwards_alt_return() {
        let focus = AltReturnFocus {
            borderless: true,
            shortcuts_inhibited: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Forward);
    }

    #[test]
    fn open_switcher_over_borderless_window_forwards_alt_return() {
        let focus = AltReturnFocus {
            borderless: true,
            switcher_open: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Forward);
    }

    #[test]
    fn large_windowed_window_without_cover_forwards_to_registry() {
        // Covering most of the output is not enough: only a detached borderless placement is borderless.
        let focus = AltReturnFocus {
            borderless: false,
            captured: false,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Registry);
    }

    #[test]
    fn fullscreen_window_toggles_back_out() {
        let focus = AltReturnFocus {
            fullscreen_now: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn asked_fullscreen_toggles_in() {
        let focus = AltReturnFocus {
            asked_fullscreen: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn x11_fullscreen_game_toggles_back_out() {
        // An XWayland game that ignores Alt+Enter is toggled by the compositor, not forwarded.
        let focus = AltReturnFocus {
            fullscreen_now: true,
            asked_fullscreen: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn fullscreen_game_toggles_out_without_asking_or_capture() {
        let focus = AltReturnFocus {
            fullscreen_now: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn windowed_asked_fullscreen_toggles_in_without_capture() {
        let focus = AltReturnFocus {
            asked_fullscreen: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Toggle);
    }

    #[test]
    fn open_switcher_passes_alt_return_through() {
        let focus = AltReturnFocus {
            switcher_open: true,
            fullscreen_now: true,
            asked_fullscreen: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Forward);
    }

    #[test]
    fn inhibited_press_forwards_everything_except_escape() {
        assert!(inhibited_press_forwards(true, false));
        assert!(!inhibited_press_forwards(true, true));
        assert!(!inhibited_press_forwards(false, false));
        assert!(!inhibited_press_forwards(false, true));
    }

    #[test]
    fn active_shortcut_inhibitor_always_receives_the_key() {
        let focus = AltReturnFocus {
            shortcuts_inhibited: true,
            fullscreen_now: true,
            asked_fullscreen: true,
            ..IDLE
        };
        assert_eq!(alt_return_route(focus), AltReturnRoute::Forward);
    }

    #[test]
    fn bare_alt_return_and_keypad_enter_match_the_chord() {
        assert!(is_alt_return(Some(KEYSYM_RETURN), KEYSYM_RETURN, ALT));
        assert!(is_alt_return(None, KEYSYM_KP_ENTER, ALT));
    }

    #[test]
    fn extra_modifiers_or_no_alt_do_not_match() {
        let with_ctrl = AltChordMods { ctrl: true, ..ALT };
        let with_shift = AltChordMods { shift: true, ..ALT };
        let with_super = AltChordMods { logo: true, ..ALT };
        let no_alt = AltChordMods { alt: false, ..ALT };
        assert!(!is_alt_return(
            Some(KEYSYM_RETURN),
            KEYSYM_RETURN,
            with_ctrl
        ));
        assert!(!is_alt_return(
            Some(KEYSYM_RETURN),
            KEYSYM_RETURN,
            with_shift
        ));
        assert!(!is_alt_return(
            Some(KEYSYM_RETURN),
            KEYSYM_RETURN,
            with_super
        ));
        assert!(!is_alt_return(Some(KEYSYM_RETURN), KEYSYM_RETURN, no_alt));
        assert!(
            !is_alt_return(Some(0x61), 0x61, ALT),
            "Alt+a is not the chord"
        );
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
        assert_eq!(swallowed, [] as [u32; 0]);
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
        assert_eq!(swallowed, [] as [u32; 0]);
        assert!(!take_swallowed(&mut swallowed, 30));
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::{clear_stale_swallow, default_xkb_config, super_press_arms, xkb_config};

    #[test]
    fn super_pressed_over_another_modifier_is_not_a_tap() {
        assert!(super_press_arms(false, false, false));
        assert!(!super_press_arms(true, false, false));
        assert!(!super_press_arms(false, true, false));
        assert!(!super_press_arms(false, false, true));
    }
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

    #[test]
    fn fresh_press_clears_stale_swallow() {
        // Release lost, key no longer held: the stale entry goes and the press is processed.
        let mut swallowed = vec![36, 50];
        assert!(clear_stale_swallow(&mut swallowed, 36, false));
        assert_eq!(swallowed, vec![50]);
    }

    #[test]
    fn repeat_of_held_swallowed_key_keeps_entry() {
        // Auto-repeat of a held key re-arrives while still pressed: the swallow stays and is eaten.
        let mut swallowed = vec![36];
        assert!(!clear_stale_swallow(&mut swallowed, 36, true));
        assert_eq!(swallowed, vec![36]);
    }

    #[test]
    fn fresh_press_without_swallow_is_noop() {
        let mut swallowed = vec![50];
        assert!(!clear_stale_swallow(&mut swallowed, 36, false));
        assert_eq!(swallowed, vec![50]);
    }
}
