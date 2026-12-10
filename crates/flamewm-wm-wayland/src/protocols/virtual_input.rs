//! Policy for the private virtual-input protocols (`zwlr_virtual_pointer_manager_v1`,
//! `zwp_virtual_keyboard_manager_v1`) used by the runtime proof tool against a nested compositor.
//!
//! Off by default. The compositor only advertises these globals when `FLAMEWM_ENABLE_VIRTUAL_INPUT=1`
//! is set in its environment, and never to a sandboxed client or while the session is locked. Both
//! interface names are also in `security_context::PRIVILEGED_INTERFACES`, so a security-context
//! client never sees them.
//!
//! The protocol wiring (global creation, `Dispatch` impls against the compositor state, and the
//! injection into `input::pointer` / `input::keyboard`) lives in the compositor binary. These units
//! decide, so they can be tested without a display.

use super::security_context::is_privileged_interface;

/// Environment switch that creates the virtual-input globals. Never set by default.
pub const ENABLE_ENV: &str = "FLAMEWM_ENABLE_VIRTUAL_INPUT";

/// Interface name of the virtual pointer manager global.
pub const VIRTUAL_POINTER_MANAGER_INTERFACE: &str = "zwlr_virtual_pointer_manager_v1";

/// Interface name of the virtual keyboard manager global.
pub const VIRTUAL_KEYBOARD_MANAGER_INTERFACE: &str = "zwp_virtual_keyboard_manager_v1";

/// Parses the value of [`ENABLE_ENV`]. Only the exact value `1` (after trimming) enables it.
#[must_use]
pub fn enabled_from_env(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1"))
}

/// Whether the virtual-input globals may be offered to a client.
///
/// `enabled` is the result of [`enabled_from_env`] evaluated once at startup. A sandboxed client
/// (one that arrived through a security context) and any client while the session is locked are
/// refused, whatever the environment says.
#[must_use]
pub const fn may_bind(enabled: bool, client_is_sandboxed: bool, session_locked: bool) -> bool {
    enabled && !client_is_sandboxed && !session_locked
}

/// Whether `interface` is one of the two virtual-input manager globals.
#[must_use]
pub fn is_virtual_input_interface(interface: &str) -> bool {
    interface == VIRTUAL_POINTER_MANAGER_INTERFACE
        || interface == VIRTUAL_KEYBOARD_MANAGER_INTERFACE
}

/// Guards the denylist itself: both virtual-input interfaces must stay privileged.
#[must_use]
pub fn denylist_covers_virtual_input() -> bool {
    is_privileged_interface(VIRTUAL_POINTER_MANAGER_INTERFACE)
        && is_privileged_interface(VIRTUAL_KEYBOARD_MANAGER_INTERFACE)
}

/// One pointer action from a virtual pointer frame, in the units the protocol carries.
///
/// The compositor maps these onto the same entry points as libinput events: `Motion*` goes through
/// `on_motion` (the `PointerMotionAbsolute` arm of `process_input`), `Button` through `on_button`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VirtualPointerAction {
    /// Relative motion in logical pixels.
    MoveRelative { dx: f64, dy: f64 },
    /// Absolute motion; `x` in `0..=x_extent`, `y` in `0..=y_extent`.
    MoveAbsolute {
        x: u32,
        y: u32,
        x_extent: u32,
        y_extent: u32,
    },
    /// Button transition. `button` is an evdev code (`BTN_LEFT` = 0x110).
    Button { button: u32, pressed: bool },
}

/// Validates one absolute motion before it reaches the compositor.
#[must_use]
pub const fn absolute_is_valid(x: u32, y: u32, x_extent: u32, y_extent: u32) -> bool {
    x_extent > 0 && y_extent > 0 && x <= x_extent && y <= y_extent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_one_enables_the_switch() {
        assert!(enabled_from_env(Some("1")));
        assert!(enabled_from_env(Some(" 1 ")));
        assert!(!enabled_from_env(None));
        assert!(!enabled_from_env(Some("")));
        assert!(!enabled_from_env(Some("0")));
        assert!(!enabled_from_env(Some("true")));
        assert!(!enabled_from_env(Some("11")));
    }

    #[test]
    fn disabled_by_default_offers_nothing() {
        assert!(!may_bind(enabled_from_env(None), false, false));
    }

    #[test]
    fn sandboxed_or_locked_clients_never_bind() {
        assert!(may_bind(true, false, false));
        assert!(!may_bind(true, true, false));
        assert!(!may_bind(true, false, true));
        assert!(!may_bind(true, true, true));
        assert!(!may_bind(false, false, false));
    }

    #[test]
    fn both_interfaces_are_denylisted_and_recognised() {
        assert!(denylist_covers_virtual_input());
        assert!(is_virtual_input_interface(
            "zwlr_virtual_pointer_manager_v1"
        ));
        assert!(is_virtual_input_interface(
            "zwp_virtual_keyboard_manager_v1"
        ));
        assert!(!is_virtual_input_interface("wl_seat"));
    }

    #[test]
    fn absolute_bounds_are_inclusive_and_reject_zero_extent() {
        assert!(absolute_is_valid(0, 0, 1920, 1080));
        assert!(absolute_is_valid(1920, 1080, 1920, 1080));
        assert!(!absolute_is_valid(1921, 0, 1920, 1080));
        assert!(!absolute_is_valid(0, 0, 0, 1080));
    }
}
