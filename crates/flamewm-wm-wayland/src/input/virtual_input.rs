//! Server side of the private virtual-input protocols: `zwlr_virtual_pointer_manager_v1` and
//! `zwp_virtual_keyboard_manager_v1`. `tools/flamewm-proof` uses both against a nested compositor, and
//! `flamewm-osk` (the on-screen keyboard) uses the keyboard.
//!
//! The policy (enable switch, on-screen keyboard identity, sandbox and lock gates) lives in
//! `flamewm_wm_wayland::protocols::virtual_input`. The pointer global exists only when
//! `FLAMEWM_ENABLE_VIRTUAL_INPUT=1` was set at startup. The keyboard global is always advertised, but
//! `create_virtual_keyboard` grants a keyboard only to the on-screen keyboard, or to any unsandboxed
//! client when that switch is set. Events enter the same cores as libinput: `on_motion`,
//! `on_button_raw` and `on_key_raw`.
//!
//! Keycodes: the virtual keyboard sends evdev codes, as the protocol requires, and they become xkb
//! keycodes by adding 8. The keymap fd is accepted and dropped: the compositor keeps its own xkb keymap.
//! Modifier requests are accepted and ignored: modifier state follows from the keys sent through
//! `on_key_raw`. Frame requests are no-ops: every motion and button applies as soon as it arrives.

use flamewm_wm_wayland::protocols::security_context::ClientKind;
use flamewm_wm_wayland::protocols::virtual_input::{
    self as policy, ENABLE_ENV, enabled_from_env, is_osk_executable, may_bind, may_create_keyboard,
};
use smithay::backend::input::{AxisSource, KeyState};
use smithay::input::keyboard::Keycode;
use smithay::reexports::wayland_server::protocol::wl_pointer;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, WEnum,
};
use smithay::utils::{Logical, Point};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_manager_v1::{
    self, ZwpVirtualKeyboardManagerV1,
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::{
    self, ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::server::zwlr_virtual_pointer_manager_v1::{
    self, ZwlrVirtualPointerManagerV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::server::zwlr_virtual_pointer_v1::{
    self, ZwlrVirtualPointerV1,
};

use crate::model::Rect;
use crate::output_layout::{clamp_point_to_layout, layout_bounds, pointer_layout};
use crate::state::State;

/// Advertised version of `zwlr_virtual_pointer_manager_v1` (version 2 adds `with_output`).
pub const POINTER_MANAGER_VERSION: u32 = 2;
/// Advertised version of `zwp_virtual_keyboard_manager_v1`.
pub const KEYBOARD_MANAGER_VERSION: u32 = 1;

/// Largest evdev code a virtual keyboard may send: its xkb code (`+ 8`) must stay within 255.
const MAX_EVDEV_KEY: u32 = 247;

impl State {
    /// Creates the virtual-input globals. The pointer global is created only when
    /// `FLAMEWM_ENABLE_VIRTUAL_INPUT=1` is set, so without it no client can bind it. The keyboard
    /// global is always created (the on-screen keyboard needs it), and `create_virtual_keyboard`
    /// refuses everyone but that keyboard. Call once at startup.
    pub fn init_virtual_input(&mut self) {
        if env_enabled() {
            let _ = self
                .display
                .create_global::<State, ZwlrVirtualPointerManagerV1, ()>(
                    POINTER_MANAGER_VERSION,
                    (),
                );
        }
        let _ = self
            .display
            .create_global::<State, ZwpVirtualKeyboardManagerV1, ()>(KEYBOARD_MANAGER_VERSION, ());
    }
}

/// Whether the environment switch is set. Read where it is needed: it cannot change while running.
fn env_enabled() -> bool {
    enabled_from_env(std::env::var(ENABLE_ENV).ok().as_deref())
}

/// Whether the client arrived through a security context.
fn sandboxed(client: &Client) -> bool {
    matches!(crate::compat::client_kind(client), ClientKind::Sandboxed(_))
}

/// Whether the client is the on-screen keyboard: its executable is `flamewm-osk` beside this
/// compositor. Any failure to read the peer's pid or executable answers no.
fn is_osk(client: &Client, handle: &DisplayHandle) -> bool {
    let Ok(credentials) = client.get_credentials(handle) else {
        return false;
    };
    let Ok(exe) = std::fs::read_link(format!("/proc/{}/exe", credentials.pid)) else {
        return false;
    };
    std::env::current_exe().is_ok_and(|compositor| is_osk_executable(&exe, &compositor))
}

/// Whether pointer requests from `client` may act now. The pointer global exists only when enabled,
/// so `enabled` is true here.
fn allowed(state: &State, client: &Client) -> bool {
    may_bind(true, sandboxed(client), state.session_locked)
}

/// Moves the pointer by `(dx, dy)` and clamps it onto `layout` the way physical motion does. An empty
/// layout (no output) leaves the pointer where it is.
#[must_use]
pub fn relative_target(current: (f64, f64), dx: f64, dy: f64, layout: &[Rect]) -> (f64, f64) {
    if layout.is_empty() {
        return current;
    }
    clamp_point_to_layout(current.0 + dx, current.1 + dy, layout)
}

/// Maps an absolute position in `0..=extent` onto the whole layout bounds, then clamps it onto the
/// outputs. `None` for an invalid extent or position, or an empty layout.
#[must_use]
pub fn absolute_target(
    x: u32,
    y: u32,
    x_extent: u32,
    y_extent: u32,
    layout: &[Rect],
) -> Option<(f64, f64)> {
    if !policy::absolute_is_valid(x, y, x_extent, y_extent) {
        return None;
    }
    let bounds = layout_bounds(layout)?;
    let max_x = f64::from(bounds.w.saturating_sub(1));
    let max_y = f64::from(bounds.h.saturating_sub(1));
    let target = (
        f64::from(bounds.x) + f64::from(x) / f64::from(x_extent) * max_x,
        f64::from(bounds.y) + f64::from(y) / f64::from(y_extent) * max_y,
    );
    Some(clamp_point_to_layout(target.0, target.1, layout))
}

/// evdev code to xkb keycode. `None` when the code cannot fit an xkb keycode.
#[must_use]
pub fn evdev_to_keycode(key: u32) -> Option<u32> {
    (key <= MAX_EVDEV_KEY).then(|| key + 8)
}

/// Wire value of `wl_keyboard.key_state` (0 released, 1 pressed) to the backend state.
#[must_use]
pub fn key_state_from_wire(state: u32) -> Option<KeyState> {
    match state {
        0 => Some(KeyState::Released),
        1 => Some(KeyState::Pressed),
        _ => None,
    }
}

/// Motion is clamped to the placed row when several outputs are driven, else to the primary output:
/// the same bounds the physical pointer path in `pointer.rs` uses.
fn apply_relative(state: &mut State, dx: f64, dy: f64, time: u32) {
    let (x, y) = {
        let primary = [state.output_rect()];
        let layout = pointer_layout(&state.pointer_layout, &primary);
        relative_target((state.pointer.x, state.pointer.y), dx, dy, layout)
    };
    let _ = state.on_motion(Point::<f64, Logical>::from((x, y)), time);
}

fn apply_absolute(state: &mut State, x: u32, y: u32, x_extent: u32, y_extent: u32, time: u32) {
    let target = {
        let primary = [state.output_rect()];
        let layout = pointer_layout(&state.pointer_layout, &primary);
        absolute_target(x, y, x_extent, y_extent, layout)
    };
    if let Some((x, y)) = target {
        let _ = state.on_motion(Point::<f64, Logical>::from((x, y)), time);
    }
}

impl GlobalDispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrVirtualPointerManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        !sandboxed(&client)
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _manager: &ZwlrVirtualPointerManagerV1,
        request: zwlr_virtual_pointer_manager_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointer { id, .. }
            | zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointerWithOutput {
                id, ..
            } => {
                let _ = data_init.init(id, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        _pointer: &ZwlrVirtualPointerV1,
        request: zwlr_virtual_pointer_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, zwlr_virtual_pointer_v1::Request::Destroy) {
            return;
        }
        if !allowed(state, client) {
            return;
        }
        match request {
            zwlr_virtual_pointer_v1::Request::Motion { time, dx, dy } => {
                apply_relative(state, dx, dy, time);
            }
            zwlr_virtual_pointer_v1::Request::MotionAbsolute {
                time,
                x,
                y,
                x_extent,
                y_extent,
            } => apply_absolute(state, x, y, x_extent, y_extent, time),
            zwlr_virtual_pointer_v1::Request::Button {
                time,
                button,
                state: button_state,
            } => {
                let pressed =
                    matches!(button_state, WEnum::Value(wl_pointer::ButtonState::Pressed));
                state.on_button_raw(button, pressed, time);
            }
            // A continuous axis value, the same core a libinput axis event reaches. Its index is
            // `[horizontal, vertical]`; the other axis stays absent.
            zwlr_virtual_pointer_v1::Request::Axis { time, axis, value } => {
                let mut amounts = [None; 2];
                match axis {
                    WEnum::Value(wl_pointer::Axis::HorizontalScroll) => amounts[0] = Some(value),
                    WEnum::Value(wl_pointer::Axis::VerticalScroll) => amounts[1] = Some(value),
                    _ => return,
                }
                state.on_axis_raw(time, AxisSource::Continuous, amounts, [None; 2]);
            }
            // Frame is a no-op: each event already applied.
            _ => {}
        }
    }
}

impl GlobalDispatch<ZwpVirtualKeyboardManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpVirtualKeyboardManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        !sandboxed(&client)
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        _manager: &ZwpVirtualKeyboardManagerV1,
        request: zwp_virtual_keyboard_manager_v1::Request,
        _data: &(),
        handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard { id, .. } = request
        {
            // Granted at creation, and kept for the keyboard's whole life.
            let granted = may_create_keyboard(
                env_enabled(),
                is_osk(client, handle),
                sandboxed(client),
                state.session_locked,
            );
            let _ = data_init.init(id, granted);
        }
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, bool> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _keyboard: &ZwpVirtualKeyboardV1,
        request: zwp_virtual_keyboard_v1::Request,
        granted: &bool,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, zwp_virtual_keyboard_v1::Request::Destroy) {
            return;
        }
        // Granted at creation (see the manager); a lock that starts later still stops it.
        if !*granted || state.session_locked {
            return;
        }
        // Keymap: the fd is dropped unread, the compositor's own xkb keymap stays in force.
        // Modifiers: ignored, modifier state comes from the keys above.
        if let zwp_virtual_keyboard_v1::Request::Key {
            time,
            key,
            state: key_state,
        } = request
            && let (Some(code), Some(key_state)) =
                (evdev_to_keycode(key), key_state_from_wire(key_state))
        {
            state.on_key_raw(Keycode::new(code), key_state, time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: [Rect; 1] = [Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 50,
    }];

    #[test]
    fn relative_motion_clamps_to_the_output() {
        assert_eq!(relative_target((10.0, 10.0), 5.0, -3.0, &ONE), (15.0, 7.0));
        assert_eq!(
            relative_target((99.0, 49.0), 500.0, 500.0, &ONE),
            (99.0, 49.0)
        );
        assert_eq!(relative_target((0.0, 0.0), -9.0, -9.0, &ONE), (0.0, 0.0));
        assert_eq!(relative_target((5.0, 5.0), 1.0, 1.0, &[]), (5.0, 5.0));
    }

    #[test]
    fn relative_motion_crosses_onto_the_neighbouring_output() {
        // Two outputs side by side: a motion past the primary's right edge lands on the second one,
        // as a physical motion does, instead of being pinned to the primary.
        let row = [Rect::new(0, 0, 100, 50), Rect::new(100, 0, 100, 50)];
        assert_eq!(
            relative_target((95.0, 10.0), 60.0, 0.0, &row),
            (155.0, 10.0)
        );
        assert_eq!(
            relative_target((95.0, 10.0), 900.0, 0.0, &row),
            (199.0, 10.0)
        );
    }

    #[test]
    fn absolute_motion_scales_extents_and_rejects_bad_input() {
        assert_eq!(absolute_target(0, 0, 100, 100, &ONE), Some((0.0, 0.0)));
        assert_eq!(
            absolute_target(100, 100, 100, 100, &ONE),
            Some((99.0, 49.0))
        );
        assert_eq!(absolute_target(50, 50, 100, 100, &ONE), Some((49.5, 24.5)));
        assert_eq!(absolute_target(101, 0, 100, 100, &ONE), None);
        assert_eq!(absolute_target(0, 0, 0, 100, &ONE), None);
        assert_eq!(absolute_target(0, 0, 100, 100, &[]), None);
    }

    #[test]
    fn absolute_motion_spans_the_whole_layout() {
        let row = [Rect::new(0, 0, 100, 50), Rect::new(100, 0, 100, 50)];
        assert_eq!(absolute_target(100, 0, 100, 100, &row), Some((199.0, 0.0)));
        assert_eq!(absolute_target(50, 0, 100, 100, &row), Some((99.5, 0.0)));
    }

    #[test]
    fn evdev_codes_map_to_xkb_codes_within_range() {
        assert_eq!(evdev_to_keycode(30), Some(38));
        assert_eq!(evdev_to_keycode(1), Some(9));
        assert_eq!(evdev_to_keycode(247), Some(255));
        assert_eq!(evdev_to_keycode(248), None);
        assert_eq!(evdev_to_keycode(u32::MAX), None);
    }

    #[test]
    fn wire_key_state_is_strict() {
        assert!(matches!(key_state_from_wire(0), Some(KeyState::Released)));
        assert!(matches!(key_state_from_wire(1), Some(KeyState::Pressed)));
        assert!(key_state_from_wire(2).is_none());
    }
}
