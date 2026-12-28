//! Wayland keyboard translation for the lock: the keymap a compositor sends, applied to key events.
//!
//! The keymap compile, the modifier state and the key decoding live in `flamewm_ui_wayland::keyboard`,
//! shared with the UI window. This module maps the decoded key onto the lock's vocabulary, one
//! [`Key`] the lock state machine understands. Arrow keys have no lock meaning and are dropped here.

use flamewm_ui_wayland::keyboard::{Key as UiKey, decode};

use crate::state::Key;

pub use flamewm_ui_wayland::keyboard::KeyMapper;

/// Translates one key press into the lock's key vocabulary.
///
/// Returns `None` for keys the lock has no use for, so callers can ignore them without a
/// match on every keysym.
#[must_use]
pub fn to_key(mapper: &KeyMapper, keycode: u32) -> Option<Key> {
    Some(match decode(mapper, keycode)? {
        UiKey::Char(c) => Key::Char(c),
        UiKey::Backspace => Key::Backspace,
        UiKey::Escape => Key::Escape,
        UiKey::Enter => Key::Enter,
        UiKey::Function(n) => Key::Function(n),
        UiKey::Left
        | UiKey::Right
        | UiKey::Up
        | UiKey::Down
        | UiKey::Tab
        | UiKey::Delete
        | UiKey::Home
        | UiKey::End
        | UiKey::PageUp
        | UiKey::PageDown => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal but real keymap string, laid out like the one `wl_keyboard.keymap` sends.
    const KEYMAP: &str = r#"xkb_keymap {
        xkb_keycodes "minimal+aliases(qwerty)" {
            minimum = 8;
            maximum = 255;
            <ESC> = 9;
            <AE01> = 10;
            <BKSP> = 22;
            <RTRN> = 36;
            <AC01> = 38;
            <SPCE> = 65;
            <FK01> = 67;
            <CAPS> = 66;
        };
        xkb_types "minimal" {
            type "ONE_LEVEL" { modifiers = None; map[None] = Level1; };
            type "ALPHABETIC" {
                modifiers = Shift;
                map[None] = Level1;
                map[Shift] = Level2;
            };
        };
        xkb_compat "minimal" { };
        xkb_symbols "minimal" {
            key <ESC>  { [ Escape ] };
            key <AE01> { [ 1, exclam ] };
            key <BKSP> { [ BackSpace ] };
            key <RTRN> { [ Return ] };
            key <AC01> { [ a, A ] };
            key <SPCE> { [ space ] };
            key <FK01> { [ F1 ] };
            key <CAPS> { [ Caps_Lock ] };
            modifier_map Lock { <CAPS> };
        };
    };"#;

    fn mapper() -> KeyMapper {
        KeyMapper::new(KEYMAP).expect("the fixture keymap compiles")
    }

    #[test]
    fn a_letter_becomes_a_character() {
        let mapper = mapper();
        assert_eq!(to_key(&mapper, 38), Some(Key::Char('a')));
    }

    #[test]
    fn shift_changes_the_character() {
        let mut mapper = mapper();
        mapper.update_mods(1, 0, 0, 0);
        assert_eq!(to_key(&mapper, 38), Some(Key::Char('A')));
    }

    #[test]
    fn named_keys_map_to_the_lock_vocabulary() {
        let mapper = mapper();
        assert_eq!(to_key(&mapper, 22), Some(Key::Backspace));
        assert_eq!(to_key(&mapper, 36), Some(Key::Enter));
        assert_eq!(to_key(&mapper, 9), Some(Key::Escape));
        assert_eq!(to_key(&mapper, 67), Some(Key::Function(1)));
    }

    #[test]
    fn an_unused_key_is_ignored() {
        let mapper = mapper();
        // Space is printable text, not a control key, so it reaches the password buffer as a character.
        assert_eq!(to_key(&mapper, 65), Some(Key::Char(' ')));
        // An unmapped keycode must not panic or invent a character.
        assert_eq!(to_key(&mapper, 200), None);
    }

    #[test]
    fn caps_lock_follows_the_lock_modifier() {
        let mut mapper = mapper();
        assert!(!mapper.caps_lock());
        // The Lock modifier is bit 1 in the standard xkb modifier order.
        mapper.update_mods(0, 0, 2, 0);
        assert!(mapper.caps_lock());
        mapper.update_mods(0, 0, 0, 0);
        assert!(!mapper.caps_lock());
    }

    #[test]
    fn a_broken_keymap_is_reported() {
        assert!(KeyMapper::new("not a keymap").is_none());
    }
}
