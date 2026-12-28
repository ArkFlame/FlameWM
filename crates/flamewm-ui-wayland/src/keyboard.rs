//! Keyboard input for a Wayland client: the seat's keymap compiled with xkbcommon, and each key
//! press decoded to what the owner wants it to mean.
//!
//! A client receives an `xkb_v1` keymap string and raw keycodes, so the keymap is compiled here and
//! the modifier mask the compositor reports is applied before each press. The window and the Wayland
//! lock presenter share this state machine. They differ only in the keys they name, so decoding is
//! generic over a [`KeyTranslate`].

use std::marker::PhantomData;
use std::os::fd::OwnedFd;

use wayland_client::WEnum;
use wayland_client::protocol::wl_keyboard::{
    Event as KeyboardEvent, KeyState, KeymapFormat, WlKeyboard,
};
use wayland_client::protocol::wl_seat::Capability;
use xkbcommon::xkb;
use xkbcommon::xkb::Keysym;

/// A key press the window understands. Keys that produce one character arrive as `Char`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Backspace,
    Enter,
    Escape,
    Tab,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    /// Function keys F1 to F12.
    Function(u8),
}

/// Whether a held press of `key` repeats. Character, editing and movement keys do. Enter, Escape and
/// the function keys act once, so a held Enter cannot submit twice and a held power key cannot fire
/// again.
#[must_use]
pub fn repeats(key: Key) -> bool {
    matches!(
        key,
        Key::Char(_)
            | Key::Backspace
            | Key::Delete
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Left
            | Key::Right
            | Key::Up
            | Key::Down
    )
}

/// Keeps the compiled keymap and the modifier state the compositor last reported.
pub struct KeyMapper {
    state: xkb::State,
}

impl KeyMapper {
    /// Compiles `keymap` as sent by `wl_keyboard`, or returns `None` when the string is not a
    /// usable keymap. A broken keymap must not silently drop every keystroke, so the caller
    /// reports it rather than pressing on with no input.
    #[must_use]
    pub fn new(keymap: &str) -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let map = xkb::Keymap::new_from_string(
            &context,
            keymap.to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        Some(Self {
            state: xkb::State::new(&map),
        })
    }

    /// Applies the modifier mask the compositor sent, so `Shift` and `AltGr` affect the keysym. The
    /// effective layout (`group`) is the locked one: `wl_keyboard` reports no latched or depressed group.
    pub fn update_mods(
        &mut self,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) {
        self.state
            .update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
    }

    /// The character a press of `keycode` produces, if it produces exactly one.
    #[must_use]
    pub fn character(&self, keycode: u32) -> Option<char> {
        // Every press lands here, so the text is typed secret until it is wiped below.
        let mut text = self.state.key_get_utf8(keycode.into());
        let mut characters = text.chars();
        // Control characters (Escape, Backspace, Enter) are handled by keysym, not as text.
        let character = match (characters.next(), characters.next()) {
            (Some(first), None) if !first.is_control() => Some(first),
            _ => None,
        };
        wipe_text(&mut text);
        character
    }

    /// Whether Caps Lock (the `Lock` modifier) is on for the state last applied.
    #[must_use]
    pub fn caps_lock(&self) -> bool {
        self.state
            .mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_EFFECTIVE)
    }

    /// The keysym for `keycode` under the current modifiers.
    #[must_use]
    pub fn keysym(&self, keycode: u32) -> Keysym {
        self.state.key_get_one_sym(keycode.into())
    }
}

/// Zeroes a secret string's bytes, spare capacity included, before its allocation is freed. Safe
/// code only: the workspace forbids `unsafe`, so the stores are kept alive with `black_box` instead
/// of volatile writes.
fn wipe_text(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    bytes.resize(bytes.capacity(), 0);
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

/// Decodes one press (an xkb keycode) to the UI's key vocabulary, or `None` for a key the UI has no
/// use for.
#[must_use]
pub fn decode(mapper: &KeyMapper, keycode: u32) -> Option<Key> {
    match mapper.keysym(keycode) {
        Keysym::BackSpace => Some(Key::Backspace),
        Keysym::Escape => Some(Key::Escape),
        Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
        Keysym::Left => Some(Key::Left),
        Keysym::Right => Some(Key::Right),
        Keysym::Up => Some(Key::Up),
        Keysym::Down => Some(Key::Down),
        // Shift+Tab arrives as ISO_Left_Tab; the owner sees one Tab either way.
        Keysym::Tab | Keysym::ISO_Left_Tab => Some(Key::Tab),
        Keysym::Delete => Some(Key::Delete),
        Keysym::Home => Some(Key::Home),
        Keysym::End => Some(Key::End),
        Keysym::Page_Up => Some(Key::PageUp),
        Keysym::Page_Down => Some(Key::PageDown),
        Keysym::F1 => Some(Key::Function(1)),
        Keysym::F2 => Some(Key::Function(2)),
        Keysym::F3 => Some(Key::Function(3)),
        Keysym::F4 => Some(Key::Function(4)),
        Keysym::F5 => Some(Key::Function(5)),
        Keysym::F6 => Some(Key::Function(6)),
        Keysym::F7 => Some(Key::Function(7)),
        Keysym::F8 => Some(Key::Function(8)),
        Keysym::F9 => Some(Key::Function(9)),
        Keysym::F10 => Some(Key::Function(10)),
        Keysym::F11 => Some(Key::Function(11)),
        Keysym::F12 => Some(Key::Function(12)),
        _ => mapper.character(keycode).map(Key::Char),
    }
}

/// Names the keys an owner cares about. The keymap and the modifiers are shared; this says what a
/// press means to the owner.
pub trait KeyTranslate {
    type Key;
    /// The owner's key for a press of the xkb keycode `keycode`, or `None` when it is ignored.
    fn translate(mapper: &KeyMapper, keycode: u32) -> Option<Self::Key>;
}

/// The window's own vocabulary: [`decode`] as it is.
pub struct UiKeys;

impl KeyTranslate for UiKeys {
    type Key = Key;

    fn translate(mapper: &KeyMapper, keycode: u32) -> Option<Key> {
        decode(mapper, keycode)
    }
}

/// Offset from an evdev keycode, as `wl_keyboard` reports it, to an xkb keycode.
const EVDEV_TO_XKB: u32 = 8;

/// The keymap, the modifier state and the keyboard object of one seat.
///
/// Decoded keys come out of [`Keyboard::handle`] or [`Keyboard::key`] as `T::Key`.
pub struct Keyboard<T: KeyTranslate> {
    /// The keyboard object the owner holds. Events from any other object are the owner's to drop.
    pub keyboard: Option<WlKeyboard>,
    mapper: Option<KeyMapper>,
    /// The keymap arrived but did not compile: every keystroke would be lost.
    pub keymap_failed: bool,
    /// Modifier mask and layout group the compositor last reported, applied to the next key.
    mods: (u32, u32, u32, u32),
    translate: PhantomData<fn() -> T>,
}

impl<T: KeyTranslate> Default for Keyboard<T> {
    fn default() -> Self {
        Self {
            keyboard: None,
            mapper: None,
            keymap_failed: false,
            mods: (0, 0, 0, 0),
            translate: PhantomData,
        }
    }
}

impl<T: KeyTranslate> Keyboard<T> {
    /// Whether the owner holds a keyboard object.
    #[must_use]
    pub fn has_keyboard(&self) -> bool {
        self.keyboard.is_some()
    }

    /// Compiles the keymap the compositor sent, replacing any previous one.
    pub fn set_keymap(&mut self, keymap: &str) {
        self.mapper = KeyMapper::new(keymap);
        self.keymap_failed = self.mapper.is_none();
    }

    /// Decodes one key event, returning the owner's key it names.
    ///
    /// Presses only: a release would double every character typed.
    pub fn key(&mut self, keycode: u32, state: KeyState) -> Option<T::Key> {
        if state != KeyState::Pressed {
            return None;
        }
        let mapper = self.mapper.as_mut()?;
        let (depressed, latched, locked, group) = self.mods;
        mapper.update_mods(depressed, latched, locked, group);
        // `wl_keyboard` carries evdev keycodes; xkb keycodes are those plus 8.
        T::translate(mapper, keycode.saturating_add(EVDEV_TO_XKB))
    }

    /// Records the modifier mask and layout group the compositor reported.
    pub fn set_mods(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.mods = (depressed, latched, locked, group);
        if let Some(mapper) = self.mapper.as_mut() {
            mapper.update_mods(depressed, latched, locked, group);
        }
    }

    /// Caps Lock state of the keymap, as last reported by the compositor.
    #[must_use]
    pub fn caps_lock(&self) -> bool {
        self.mapper.as_ref().is_some_and(KeyMapper::caps_lock)
    }

    /// Forgets the keyboard the seat withdrew, with the keymap and modifiers it was decoded with,
    /// and hands the object back so the caller can release it.
    pub fn drop_keyboard(&mut self) -> Option<WlKeyboard> {
        self.set_mods(0, 0, 0, 0);
        self.mapper = None;
        self.keymap_failed = false;
        self.keyboard.take()
    }

    /// Forgets depressed and latched modifiers when keyboard focus leaves. Their releases go only to
    /// the focused client, so they would stay held. Locked state (Caps Lock) belongs to the keyboard,
    /// not to focus, and is kept. The layout group is keyboard state too, so it is kept as well.
    pub fn release_transient_modifiers(&mut self) {
        let (_, _, locked, group) = self.mods;
        self.set_mods(0, 0, locked, group);
    }

    /// Feeds a `wl_keyboard` event to `on_key` for every key the owner understands.
    pub fn handle(&mut self, event: KeyboardEvent, mut on_key: impl FnMut(T::Key)) {
        match event {
            KeyboardEvent::Keymap { format, fd, size } => {
                if matches!(format, WEnum::Value(KeymapFormat::XkbV1))
                    && let Some(text) = read_keymap(fd, size)
                {
                    self.set_keymap(&text);
                }
            }
            KeyboardEvent::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => self.set_mods(mods_depressed, mods_latched, mods_locked, group),
            KeyboardEvent::Leave { .. } => self.release_transient_modifiers(),
            KeyboardEvent::Key { key, state, .. } => {
                let WEnum::Value(state) = state else {
                    return;
                };
                if let Some(key) = self.key(key, state) {
                    on_key(key);
                }
            }
            _ => {}
        }
    }
}

/// Whether the seat's capability set includes a keyboard, alongside any other capability.
#[must_use]
pub fn advertises_keyboard(capabilities: Capability) -> bool {
    capabilities.contains(Capability::Keyboard)
}

/// What a `wl_seat` capability event asks for, for one capability the client may hold an object for.
#[derive(Debug, PartialEq, Eq)]
pub enum CapabilityChange {
    /// Newly advertised: get the object now.
    Acquire,
    /// Withdrawn (for example a replugged device): release the stale object.
    Release,
    /// Nothing changed.
    Keep,
}

/// Compares what the seat advertises with whether the client holds the object for it.
#[must_use]
pub fn capability_change(advertised: bool, held: bool) -> CapabilityChange {
    match (advertised, held) {
        (true, false) => CapabilityChange::Acquire,
        (false, true) => CapabilityChange::Release,
        _ => CapabilityChange::Keep,
    }
}

/// Reads the keymap string out of the descriptor the compositor sent.
///
/// The descriptor is a shared file description, so its offset may already be past the start when
/// it reaches us. Seeking to the beginning first is what makes the read reliable.
fn read_keymap(fd: OwnedFd, size: u32) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    /// Real keymaps are tens of kilobytes; a compositor-sized `u32` must not allocate 4 GiB.
    const MAX_KEYMAP_BYTES: u32 = 1 << 20;
    if size > MAX_KEYMAP_BYTES {
        return None;
    }
    let mut file = std::fs::File::from(fd);
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut bytes = vec![0u8; size as usize];
    file.read_exact(&mut bytes).ok()?;
    // xkb keymaps may carry a trailing NUL, which the compiler rejects.
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wayland_client::protocol::wl_keyboard::Event;

    type Input = Keyboard<UiKeys>;

    #[test]
    fn oversized_keymap_size_is_refused_without_allocating() {
        let file = std::fs::File::open("/dev/null").expect("open /dev/null");
        assert!(read_keymap(file.into(), u32::MAX).is_none());
    }

    #[test]
    fn keycode_near_u32_max_does_not_overflow() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        assert_eq!(input.key(u32::MAX, KeyState::Pressed), None);
    }

    const KEYMAP: &str = r#"xkb_keymap {
        xkb_keycodes "minimal+aliases(qwerty)" {
            minimum = 8; maximum = 255;
            <AC01> = 38; <RTRN> = 36; <BKSP> = 22; <CAPS> = 66;
            <LEFT> = 113; <RGHT> = 114;
            <TAB> = 23; <DELE> = 119; <HOME> = 110; <END> = 115;
            <PGUP> = 112; <PGDN> = 117; <FK12> = 96;
        };
        xkb_types "minimal" {
            type "ALPHABETIC" {
                modifiers = Shift;
                map[None] = Level1;
                map[Shift] = Level2;
            };
        };
        xkb_compat "minimal" { };
        xkb_symbols "minimal" {
            key <AC01> { [ a, A ], [ eacute, Eacute ] };
            key <TAB> { [ Tab ] };
            key <DELE> { [ Delete ] };
            key <HOME> { [ Home ] };
            key <END> { [ End ] };
            key <PGUP> { [ Page_Up ] };
            key <PGDN> { [ Page_Down ] };
            key <FK12> { [ F12 ] };
            key <RTRN> { [ Return ] };
            key <BKSP> { [ BackSpace ] };
            key <CAPS> { [ Caps_Lock ] };
            key <LEFT> { [ Left ] };
            key <RGHT> { [ Right ] };
            modifier_map Lock { <CAPS> };
        };
    };"#;

    #[test]
    fn a_press_produces_a_key() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        assert_eq!(
            input.key(38 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('a'))
        );
    }

    #[test]
    fn a_release_produces_nothing() {
        // Treating a release as a press would double every character typed.
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        assert_eq!(input.key(38 - EVDEV_TO_XKB, KeyState::Released), None);
    }

    #[test]
    fn enter_backspace_and_arrows_decode() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        assert_eq!(
            input.key(36 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Enter)
        );
        assert_eq!(
            input.key(22 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Backspace)
        );
        assert_eq!(
            input.key(105, KeyState::Pressed),
            Some(Key::Left),
            "evdev 105 is Left"
        );
        assert_eq!(
            input.key(106, KeyState::Pressed),
            Some(Key::Right),
            "evdev 106 is Right"
        );
    }

    #[test]
    fn caps_lock_is_reported_from_the_modifier_mask() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        assert!(!input.caps_lock());
        input.set_mods(0, 0, 2, 0);
        assert!(input.caps_lock());
    }

    #[test]
    fn shift_reaches_the_decoder() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        input.set_mods(1, 0, 0, 0);
        assert_eq!(
            input.key(38 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('A'))
        );
    }

    #[test]
    fn a_key_with_no_keymap_yet_is_dropped_safely() {
        let mut input = Input::default();
        assert_eq!(input.key(38 - EVDEV_TO_XKB, KeyState::Pressed), None);
    }

    #[test]
    fn a_broken_keymap_is_flagged() {
        let mut input = Input::default();
        input.set_keymap("not a keymap");
        assert!(input.keymap_failed, "a broken keymap must be reported");
        assert_eq!(input.key(38 - EVDEV_TO_XKB, KeyState::Pressed), None);
    }

    #[test]
    fn events_are_routed_through_handle() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        let mut seen = Vec::new();
        input.handle(
            Event::Modifiers {
                serial: 1,
                mods_depressed: 1,
                mods_latched: 0,
                mods_locked: 0,
                group: 0,
            },
            |key| seen.push(key),
        );
        input.handle(
            Event::Key {
                serial: 1,
                time: 0,
                key: 38 - EVDEV_TO_XKB,
                state: WEnum::Value(KeyState::Pressed),
            },
            |key| seen.push(key),
        );
        assert_eq!(seen, vec![Key::Char('A')], "the modifier applied first");
    }

    #[test]
    fn keyboard_capability_is_detected() {
        assert!(advertises_keyboard(Capability::Keyboard));
        assert!(!advertises_keyboard(Capability::Pointer));
        assert!(
            advertises_keyboard(Capability::Keyboard | Capability::Pointer),
            "a keyboard advertised together with a pointer is still a keyboard"
        );
    }

    #[test]
    fn a_capability_object_is_acquired_or_released_only_on_a_change() {
        assert_eq!(capability_change(true, false), CapabilityChange::Acquire);
        assert_eq!(capability_change(false, true), CapabilityChange::Release);
        assert_eq!(capability_change(true, true), CapabilityChange::Keep);
        assert_eq!(capability_change(false, false), CapabilityChange::Keep);
    }

    #[test]
    fn dropping_the_keyboard_forgets_its_keymap_and_modifiers() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        input.set_mods(1, 0, 2, 0);
        assert!(input.caps_lock());
        assert!(
            input.drop_keyboard().is_none(),
            "no keyboard object was held in this test"
        );
        assert!(
            !input.caps_lock(),
            "the withdrawn keyboard's Caps Lock is gone"
        );
        assert_eq!(input.mods, (0, 0, 0, 0));
        assert_eq!(
            input.key(38 - EVDEV_TO_XKB, KeyState::Pressed),
            None,
            "a withdrawn keymap decodes nothing until a new one arrives"
        );
        input.set_keymap("not a keymap");
        input.drop_keyboard();
        assert!(
            !input.keymap_failed,
            "a dropped keyboard clears its keymap error"
        );
    }

    #[test]
    fn leaving_focus_releases_held_modifiers_but_keeps_caps_lock() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        input.set_mods(1, 4, 2, 1);
        input.release_transient_modifiers();
        assert_eq!(
            input.mods,
            (0, 0, 2, 1),
            "depressed and latched are released; locked and the layout group stay"
        );
        assert!(
            input.caps_lock(),
            "Caps Lock is keyboard state and survives focus loss"
        );
    }

    #[test]
    fn a_second_layout_group_types_its_characters() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        input.set_mods(0, 0, 0, 1);
        assert_eq!(
            input.key(38 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('é')),
            "the locked group 1 selects the second layout"
        );
    }

    #[test]
    fn modifiers_event_carries_the_layout_group() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        let mut seen = Vec::new();
        input.handle(
            Event::Modifiers {
                serial: 1,
                mods_depressed: 0,
                mods_latched: 0,
                mods_locked: 0,
                group: 1,
            },
            |key| seen.push(key),
        );
        input.handle(
            Event::Key {
                serial: 1,
                time: 0,
                key: 38 - EVDEV_TO_XKB,
                state: WEnum::Value(KeyState::Pressed),
            },
            |key| seen.push(key),
        );
        assert_eq!(seen, vec![Key::Char('é')]);
    }

    #[test]
    fn held_editing_and_arrow_keys_repeat_but_enter_and_escape_do_not() {
        assert!(repeats(Key::Char('a')));
        assert!(repeats(Key::Backspace));
        assert!(repeats(Key::Right));
        assert!(repeats(Key::Delete));
        assert!(!repeats(Key::Enter));
        assert!(!repeats(Key::Escape));
        assert!(!repeats(Key::Function(1)), "a held power key fires once");
    }

    #[test]
    fn editing_and_navigation_keys_decode() {
        let mut input = Input::default();
        input.set_keymap(KEYMAP);
        // Keycodes below are xkb codes; the tests pass evdev codes, which are xkb minus 8.
        assert_eq!(
            input.key(23 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Tab)
        );
        assert_eq!(
            input.key(119 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Delete)
        );
        assert_eq!(
            input.key(110 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Home)
        );
        assert_eq!(
            input.key(115 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::End)
        );
        assert_eq!(
            input.key(112 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::PageUp)
        );
        assert_eq!(
            input.key(117 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::PageDown)
        );
        assert_eq!(
            input.key(96 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Function(12))
        );
    }
}
