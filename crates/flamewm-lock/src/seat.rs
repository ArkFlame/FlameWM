//! `wl_seat` keyboard input for the Wayland lock presenter.
//!
//! The lock has to accept a password to be unlockable, and on Wayland that means taking keyboard
//! events from the seat. `wayland.rs` binds `wl_seat` and acquires the keyboard. The keymap compile,
//! the modifier tracking and the capability rules are shared with the UI window in
//! `flamewm_ui_wayland::keyboard`; this module only names the lock's keys. Pointer events are not
//! decoded here: the lock only uses them to wake the screensaver, and a lock screen has nothing to
//! click before it is unlocked.

use flamewm_ui_wayland::keyboard::{KeyMapper, KeyTranslate, Keyboard};

use crate::keys::to_key;
use crate::state::Key;

pub use flamewm_ui_wayland::keyboard::{CapabilityChange, advertises_keyboard, capability_change};

/// The lock's key names: the keysym table of [`to_key`].
pub struct LockKeys;

impl KeyTranslate for LockKeys {
    type Key = Key;

    fn translate(mapper: &KeyMapper, keycode: u32) -> Option<Key> {
        to_key(mapper, keycode)
    }
}

/// Keys decoded from the seat, named as the lock names them.
///
/// Presses only: the lock has no use for a release, and treating both would double every character.
pub type SeatInput = Keyboard<LockKeys>;

#[cfg(test)]
mod tests {
    use super::*;
    use wayland_client::protocol::wl_keyboard::KeyState;

    const KEYMAP: &str = r#"xkb_keymap {
        xkb_keycodes "minimal+aliases(qwerty)" {
            minimum = 8; maximum = 255;
            <AC01> = 38; <LEFT> = 113;
        };
        xkb_types "minimal" { type "ONE_LEVEL" { modifiers = None; map[None] = Level1; }; };
        xkb_compat "minimal" { };
        xkb_symbols "minimal" {
            key <AC01> { [ a ] };
            key <LEFT> { [ Left ] };
        };
    };"#;

    #[test]
    fn a_press_decodes_to_a_lock_key_and_arrows_are_dropped() {
        // evdev keycodes, as `wl_keyboard` sends them: xkb keycode minus 8.
        let mut input = SeatInput::default();
        input.set_keymap(KEYMAP);
        assert_eq!(input.key(30, KeyState::Pressed), Some(Key::Char('a')));
        assert_eq!(
            input.key(105, KeyState::Pressed),
            None,
            "the lock has no arrow keys"
        );
    }
}
