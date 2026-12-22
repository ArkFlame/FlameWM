//! Sticky keys on Wayland. The pure latch machine is `flamewm_platform::sticky_keys`; this file maps
//! keysyms onto it and applies the latched modifiers to the shortcut lookup, as the X11 raw-key path
//! does. Clients still receive their keys unchanged, so the latch steers shortcuts only.

use flamewm_platform::sticky_keys::{self, Key, KeyEvent, Modifier};
use smithay::input::keyboard::ModifiersState;

use super::keyboard::{KEYSYM_SUPER_L, KEYSYM_SUPER_R};
use crate::model::Mods;
use crate::state::State;

const KEYSYM_SHIFT_L: u32 = 0xffe1;
const KEYSYM_SHIFT_R: u32 = 0xffe2;
const KEYSYM_CONTROL_L: u32 = 0xffe3;
const KEYSYM_CONTROL_R: u32 = 0xffe4;
const KEYSYM_CAPS_LOCK: u32 = 0xffe5;
const KEYSYM_SHIFT_LOCK: u32 = 0xffe6;
const KEYSYM_ALT_L: u32 = 0xffe9;
const KEYSYM_ALT_R: u32 = 0xffea;
const KEYSYM_NUM_LOCK: u32 = 0xff7f;

/// How a key press takes part in sticky keys. Lock keys are ignored, so they never consume a latch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StickyRole {
    Modifier(Modifier),
    Other,
    Ignored,
}

/// Role of a key from its raw keysym (`None` when the key has no keysym).
pub(crate) fn role(raw_keysym: Option<u32>) -> StickyRole {
    match raw_keysym {
        Some(KEYSYM_SHIFT_L | KEYSYM_SHIFT_R) => StickyRole::Modifier(Modifier::Shift),
        Some(KEYSYM_CONTROL_L | KEYSYM_CONTROL_R) => StickyRole::Modifier(Modifier::Ctrl),
        Some(KEYSYM_ALT_L | KEYSYM_ALT_R) => StickyRole::Modifier(Modifier::Alt),
        Some(KEYSYM_SUPER_L | KEYSYM_SUPER_R) => StickyRole::Modifier(Modifier::Super),
        Some(KEYSYM_CAPS_LOCK | KEYSYM_SHIFT_LOCK | KEYSYM_NUM_LOCK) => StickyRole::Ignored,
        _ => StickyRole::Other,
    }
}

/// The real keyboard's held modifiers as sticky-keys bits.
fn held_bits(mods: &ModifiersState) -> u8 {
    [
        (mods.shift, sticky_keys::SHIFT),
        (mods.ctrl, sticky_keys::CTRL),
        (mods.alt, sticky_keys::ALT),
        (mods.logo, sticky_keys::SUPER),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(0, |bits, (_, bit)| bits | bit)
}

/// Adds the latched modifier bits to a shortcut lookup's modifiers.
pub(crate) fn with_latched(mut mods: Mods, latched: u8) -> Mods {
    mods.shift |= latched & sticky_keys::SHIFT != 0;
    mods.ctrl |= latched & sticky_keys::CTRL != 0;
    mods.alt |= latched & sticky_keys::ALT != 0;
    mods.logo |= latched & sticky_keys::SUPER != 0;
    mods
}

impl State {
    /// Runs one key press through the latch. A modifier press arms or locks its latch. Any other
    /// press returns the latched bits it takes, consuming an armed latch. Lock keys and a disabled
    /// feature return nothing.
    pub(crate) fn sticky_press(&mut self, role: StickyRole, mods: &ModifiersState) -> u8 {
        let key = match role {
            StickyRole::Modifier(modifier) => Key::Modifier(modifier),
            StickyRole::Other => Key::Other,
            StickyRole::Ignored => return 0,
        };
        self.sticky
            .on_key(KeyEvent {
                key,
                pressed: true,
                mods: held_bits(mods),
            })
            .mods
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_keysyms_map_to_their_latch_and_lock_keys_are_ignored() {
        assert_eq!(
            role(Some(KEYSYM_SHIFT_R)),
            StickyRole::Modifier(Modifier::Shift)
        );
        assert_eq!(
            role(Some(KEYSYM_CONTROL_L)),
            StickyRole::Modifier(Modifier::Ctrl)
        );
        assert_eq!(
            role(Some(KEYSYM_ALT_R)),
            StickyRole::Modifier(Modifier::Alt)
        );
        assert_eq!(
            role(Some(KEYSYM_SUPER_L)),
            StickyRole::Modifier(Modifier::Super)
        );
        assert_eq!(role(Some(KEYSYM_CAPS_LOCK)), StickyRole::Ignored);
        assert_eq!(role(Some(0x61)), StickyRole::Other, "'a'");
        assert_eq!(role(None), StickyRole::Other);
    }

    #[test]
    fn latched_bits_only_add_modifiers() {
        let plain = Mods {
            ctrl: false,
            alt: false,
            shift: false,
            logo: false,
        };
        let latched = with_latched(plain, sticky_keys::SHIFT | sticky_keys::SUPER);
        assert!(latched.shift && latched.logo);
        assert!(!latched.ctrl && !latched.alt);
        let held = Mods {
            ctrl: true,
            ..plain
        };
        let merged = with_latched(held, 0);
        assert!(merged.ctrl && !merged.shift);
    }
}
