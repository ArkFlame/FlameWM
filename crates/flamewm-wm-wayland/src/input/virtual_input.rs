//! Server side of the private virtual-input protocols: `zwlr_virtual_pointer_manager_v1` and
//! `zwp_virtual_keyboard_manager_v1`. Only `tools/flamewm-proof` uses them, against a nested compositor.
//!
//! The policy (enable switch, sandbox and lock gates) lives in
//! `flamewm_wm_wayland::protocols::virtual_input`. The globals exist only when
//! `FLAMEWM_ENABLE_VIRTUAL_INPUT=1` was set at startup. Events enter the same cores as libinput:
//! `on_motion`, `on_button_raw` and `on_key_raw`.
//!
//! Keycodes: the virtual keyboard sends evdev codes, as the protocol requires, and they become xkb
//! keycodes by adding 8. The keymap fd is accepted and dropped: the compositor keeps its own xkb keymap.
//! Modifier requests are accepted and ignored: modifier state follows from the keys sent through
//! `on_key_raw`. Frame requests are no-ops: every motion and button applies as soon as it arrives.

use flamewm_wm_wayland::protocols::security_context::ClientKind;
use flamewm_wm_wayland::protocols::virtual_input::{
    self as policy, ENABLE_ENV, enabled_from_env, may_bind,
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

use crate::state::State;

/// Advertised version of `zwlr_virtual_pointer_manager_v1` (version 2 adds `with_output`).
pub const POINTER_MANAGER_VERSION: u32 = 2;
/// Advertised version of `zwp_virtual_keyboard_manager_v1`.
pub const KEYBOARD_MANAGER_VERSION: u32 = 1;

/// Largest evdev code a virtual keyboard may send: its xkb code (`+ 8`) must stay within 255.
const MAX_EVDEV_KEY: u32 = 247;

impl State {
    /// Creates both virtual-input globals when `FLAMEWM_ENABLE_VIRTUAL_INPUT=1` is set. Without it
    /// nothing is advertised, so no client can bind them. Call once at startup.
    pub fn init_virtual_input(&mut self) {
        if !enabled_from_env(std::env::var(ENABLE_ENV).ok().as_deref()) {
            return;
        }
        let _ = self
            .display
            .create_global::<State, ZwlrVirtualPointerManagerV1, ()>(POINTER_MANAGER_VERSION, ());
        let _ = self
            .display
            .create_global::<State, ZwpVirtualKeyboardManagerV1, ()>(KEYBOARD_MANAGER_VERSION, ());
    }
}

/// Whether the client arrived through a security context.
fn sandboxed(client: &Client) -> bool {
    matches!(crate::compat::client_kind(client), ClientKind::Sandboxed(_))
}

/// Whether requests from `client` may act now. Globals exist only when enabled, so `enabled` is true.
fn allowed(state: &State, client: &Client) -> bool {
    may_bind(true, sandboxed(client), state.session_locked)
}

/// Maps a relative motion onto the output, clamped to `0..=size-1` on each axis.
#[must_use]
pub fn relative_target(current: (f64, f64), dx: f64, dy: f64, size: (u32, u32)) -> (f64, f64) {
    let max_x = f64::from(size.0.saturating_sub(1));
    let max_y = f64::from(size.1.saturating_sub(1));
    (
        (current.0 + dx).clamp(0.0, max_x),
        (current.1 + dy).clamp(0.0, max_y),
    )
}

/// Maps an absolute position in `0..=extent` onto the output. `None` for an invalid extent or position.
#[must_use]
pub fn absolute_target(
    x: u32,
    y: u32,
    x_extent: u32,
    y_extent: u32,
    size: (u32, u32),
) -> Option<(f64, f64)> {
    if !policy::absolute_is_valid(x, y, x_extent, y_extent) {
        return None;
    }
    let max_x = f64::from(size.0.saturating_sub(1));
    let max_y = f64::from(size.1.saturating_sub(1));
    Some((
        f64::from(x) / f64::from(x_extent) * max_x,
        f64::from(y) / f64::from(y_extent) * max_y,
    ))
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

fn apply_relative(state: &mut State, dx: f64, dy: f64, time: u32) {
    let size = state.screencopy_output_size();
    let current = (state.pointer.x, state.pointer.y);
    let (x, y) = relative_target(current, dx, dy, size);
    let _ = state.on_motion(Point::<f64, Logical>::from((x, y)), time);
}

fn apply_absolute(state: &mut State, x: u32, y: u32, x_extent: u32, y_extent: u32, time: u32) {
    let size = state.screencopy_output_size();
    if let Some((x, y)) = absolute_target(x, y, x_extent, y_extent, size) {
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
        _state: &mut Self,
        _client: &Client,
        _manager: &ZwpVirtualKeyboardManagerV1,
        request: zwp_virtual_keyboard_manager_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard { id, .. } = request
        {
            let _ = data_init.init(id, ());
        }
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        _keyboard: &ZwpVirtualKeyboardV1,
        request: zwp_virtual_keyboard_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, zwp_virtual_keyboard_v1::Request::Destroy) {
            return;
        }
        if !allowed(state, client) {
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

    #[test]
    fn relative_motion_clamps_to_the_output() {
        assert_eq!(
            relative_target((10.0, 10.0), 5.0, -3.0, (100, 50)),
            (15.0, 7.0)
        );
        assert_eq!(
            relative_target((99.0, 49.0), 500.0, 500.0, (100, 50)),
            (99.0, 49.0)
        );
        assert_eq!(
            relative_target((0.0, 0.0), -9.0, -9.0, (100, 50)),
            (0.0, 0.0)
        );
        assert_eq!(relative_target((0.0, 0.0), 1.0, 1.0, (0, 0)), (0.0, 0.0));
    }

    #[test]
    fn absolute_motion_scales_extents_and_rejects_bad_input() {
        assert_eq!(absolute_target(0, 0, 100, 100, (101, 51)), Some((0.0, 0.0)));
        assert_eq!(
            absolute_target(100, 100, 100, 100, (101, 51)),
            Some((100.0, 50.0))
        );
        assert_eq!(
            absolute_target(50, 50, 100, 100, (101, 51)),
            Some((50.0, 25.0))
        );
        assert_eq!(absolute_target(101, 0, 100, 100, (101, 51)), None);
        assert_eq!(absolute_target(0, 0, 0, 100, (101, 51)), None);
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
