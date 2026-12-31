//! Keyboard input for a Wayland client: the seat's keymap compiled with xkbcommon, and each key
//! press decoded to what the owner wants it to mean.
//!
//! A client receives an `xkb_v1` keymap string and raw keycodes, so the keymap is compiled here and
//! the modifier mask the compositor reports is applied before each press. The window and the Wayland
//! lock presenter share this state machine. They differ only in the keys they name, so decoding is
//! generic over a [`KeyTranslate`].

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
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

/// Keeps the compiled keymap, the modifier state the compositor last reported, and the dead-key
/// sequences the locale defines.
pub struct KeyMapper {
    state: xkb::State,
    /// Compose sequences such as `^` then `e` for `ê`. A press advances the sequence while decoding
    /// only holds `&KeyMapper`, hence the `RefCell`. `None` when no table loads, and every press then
    /// decodes as it did before compose existed.
    compose: Option<RefCell<xkb::compose::State>>,
}

impl KeyMapper {
    /// Compiles `keymap` as sent by `wl_keyboard`, or returns `None` when the string is not a
    /// usable keymap. A broken keymap must not silently drop every keystroke, so the caller
    /// reports it rather than pressing on with no input.
    #[must_use]
    pub fn new(keymap: &str) -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let compose = locale_compose_state(&context);
        Self::compile(&context, keymap, compose)
    }

    /// [`KeyMapper::new`] with the compose sequences given instead of read from the locale.
    fn compile(
        context: &xkb::Context,
        keymap: &str,
        compose: Option<xkb::compose::State>,
    ) -> Option<Self> {
        let map = xkb::Keymap::new_from_string(
            context,
            keymap.to_owned(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        Some(Self {
            state: xkb::State::new(&map),
            compose: compose.map(RefCell::new),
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
        let character = single_char(&text);
        wipe_text(&mut text);
        character
    }

    /// Feeds a press's keysym to the compose sequence. `None` means no sequence is running and the
    /// press decodes as it always did. `Some(None)` means the press started a sequence or cancelled
    /// one, so it types nothing. `Some(Some(character))` means the sequence finished with `character`.
    #[allow(clippy::option_option)]
    fn compose_press(&self, keysym: Keysym) -> Option<Option<char>> {
        // NoSymbol is no key at all; it must not advance a sequence.
        if keysym.raw() == 0 {
            return None;
        }
        let mut state = self.compose.as_ref()?.borrow_mut();
        state.feed(keysym);
        match state.status() {
            xkb::compose::Status::Nothing => None,
            xkb::compose::Status::Composing => Some(None),
            xkb::compose::Status::Cancelled => {
                // The cancelling press is consumed, as KWin does; the next press starts afresh.
                state.reset();
                Some(None)
            }
            xkb::compose::Status::Composed => {
                let mut text = state.utf8().unwrap_or_default();
                state.reset();
                let character = single_char(&text);
                wipe_text(&mut text);
                Some(character)
            }
        }
    }

    /// Abandons a sequence still waiting for its next key, such as when keyboard focus leaves.
    pub fn reset_compose(&self) {
        if let Some(compose) = self.compose.as_ref() {
            compose.borrow_mut().reset();
        }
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

/// The one character `text` holds. Empty text, several characters, and control characters give
/// `None`: Escape, Backspace and Enter are handled by keysym, not as text.
fn single_char(text: &str) -> Option<char> {
    let mut characters = text.chars();
    match (characters.next(), characters.next()) {
        (Some(first), None) if !first.is_control() => Some(first),
        _ => None,
    }
}

/// The compose state for the locale, as [`locale_compose_table`] finds its table.
fn locale_compose_state(context: &xkb::Context) -> Option<xkb::compose::State> {
    let table = locale_compose_table(context)?;
    Some(xkb::compose::State::new(
        &table,
        xkb::compose::STATE_NO_FLAGS,
    ))
}

/// The compose table both lock backends and the greeter use: the table for [`compose_locale`],
/// else the built-in `C` table. `None` when neither loads, and keys then decode as before compose.
#[must_use]
pub fn locale_compose_table(context: &xkb::Context) -> Option<xkb::compose::Table> {
    compose_locale()
        .and_then(|locale| compose_table(context, &locale))
        .or_else(|| compose_table(context, OsStr::new("C")))
}

/// The locale name a compose table is built for. The first set of `LC_ALL`, `LC_CTYPE` and `LANG`
/// wins, as `KWin` reads it. A session without one, such as the greeter, which greetd starts with no
/// user environment, uses the system locale a login session would inherit (see
/// [`SYSTEM_LOCALE_FILES`]), so the greeter types the same accents as the user's lock.
#[must_use]
pub fn compose_locale() -> Option<OsString> {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .or_else(system_locale)
}

/// Where distributions keep the system locale: Debian and Ubuntu, then systemd systems.
const SYSTEM_LOCALE_FILES: [&str; 2] = ["/etc/default/locale", "/etc/locale.conf"];

/// The system locale from [`SYSTEM_LOCALE_FILES`], the first file that names a valid one.
fn system_locale() -> Option<OsString> {
    SYSTEM_LOCALE_FILES.iter().find_map(|path| {
        let text = read_system_file(path)?;
        parse_locale_file(&text).map(OsString::from)
    })
}

/// Reads a system locale file. Real ones are a few lines; the read is capped so an odd file cannot
/// make the lock or the greeter allocate without bound.
fn read_system_file(path: &str) -> Option<String> {
    use std::io::Read;
    /// Enough for any real locale file, far below what would matter to memory.
    const MAX_LOCALE_FILE_BYTES: u64 = 64 << 10;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_LOCALE_FILE_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// The locale a locale file names, with the same precedence as the environment. Quotes are removed
/// and comment lines never match a name. Only letters, digits and `._-@` count, so a value can never
/// name a path.
#[must_use]
fn parse_locale_file(text: &str) -> Option<String> {
    let value_of = |key: &str| -> Option<String> {
        text.lines().find_map(|line| {
            let (name, value) = line.trim().split_once('=')?;
            (name.trim() == key).then(|| value.trim().trim_matches(['"', '\'']).to_owned())
        })
    };
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|key| value_of(key).filter(|value| is_locale_name(value)))
}

fn is_locale_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'@'))
}

fn compose_table(context: &xkb::Context, locale: &OsStr) -> Option<xkb::compose::Table> {
    xkb::compose::Table::new_from_locale(context, locale, xkb::compose::COMPILE_NO_FLAGS).ok()
}

/// Whether a keysym is a modifier: Shift, Control, Caps Lock, Alt, Super, Hyper, the ISO level and
/// group locks (ISO Level 3 Shift is `AltGr`), `Mode_switch` and `Num_Lock`. These are the keysyms xkb's
/// own `xkb_keysym_is_modifier` lists, so the X11 and Wayland paths agree. A modifier is not a
/// character, and pressing one does not abandon an open dead-key sequence.
#[must_use]
pub fn is_modifier_keysym(raw: u32) -> bool {
    matches!(raw, 0xffe1..=0xffee | 0xfe01..=0xfe13 | 0xff7e | 0xff7f)
}

/// Decodes one press (an xkb keycode) to the UI's key vocabulary, or `None` for a key the UI has no
/// use for. A press that is part of a dead-key sequence decodes to the sequence's character, or to
/// nothing while the sequence is still open.
#[must_use]
pub fn decode(mapper: &KeyMapper, keycode: u32) -> Option<Key> {
    let keysym = mapper.keysym(keycode);
    // A modifier is not a character and never touches a sequence. Shift, AltGr and Caps Lock can come
    // between `^` and `e` without losing the `ê`, so this returns before any compose step runs.
    if is_modifier_keysym(keysym.raw()) {
        return None;
    }
    if let Some(key) = named_key(keysym) {
        // A named key is not a character, so it cannot continue a dead-key sequence. It abandons an
        // open one and passes through, so a pending accent never swallows Enter or Backspace.
        mapper.reset_compose();
        return Some(key);
    }
    if let Some(composed) = mapper.compose_press(keysym) {
        return composed.map(Key::Char);
    }
    mapper.character(keycode).map(Key::Char)
}

/// The keys that name an action rather than a character, or `None` for every other keysym.
fn named_key(keysym: Keysym) -> Option<Key> {
    Some(match keysym {
        Keysym::BackSpace => Key::Backspace,
        Keysym::Escape => Key::Escape,
        Keysym::Return | Keysym::KP_Enter => Key::Enter,
        Keysym::Left => Key::Left,
        Keysym::Right => Key::Right,
        Keysym::Up => Key::Up,
        Keysym::Down => Key::Down,
        // Shift+Tab arrives as ISO_Left_Tab; the owner sees one Tab either way.
        Keysym::Tab | Keysym::ISO_Left_Tab => Key::Tab,
        Keysym::Delete => Key::Delete,
        Keysym::Home => Key::Home,
        Keysym::End => Key::End,
        Keysym::Page_Up => Key::PageUp,
        Keysym::Page_Down => Key::PageDown,
        Keysym::F1 => Key::Function(1),
        Keysym::F2 => Key::Function(2),
        Keysym::F3 => Key::Function(3),
        Keysym::F4 => Key::Function(4),
        Keysym::F5 => Key::Function(5),
        Keysym::F6 => Key::Function(6),
        Keysym::F7 => Key::Function(7),
        Keysym::F8 => Key::Function(8),
        Keysym::F9 => Key::Function(9),
        Keysym::F10 => Key::Function(10),
        Keysym::F11 => Key::Function(11),
        Keysym::F12 => Key::Function(12),
        _ => return None,
    })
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
        if let Some(mapper) = self.mapper.as_ref() {
            mapper.reset_compose();
        }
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
    // xkbcommon 0.8 builds a C string from the keymap and unwraps it, so an interior NUL would panic.
    if bytes.contains(&0) {
        return None;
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
            <DCIR> = 20; <AD03> = 26; <AB02> = 53;
            <LFSH> = 50; <RALT> = 108;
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
            key <LFSH> { [ Shift_L ] };
            key <RALT> { [ ISO_Level3_Shift ] };
            key <LEFT> { [ Left ] };
            key <RGHT> { [ Right ] };
            key <DCIR> { [ dead_circumflex ] };
            key <AD03> { [ e, E ] };
            key <AB02> { [ x, X ] };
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

    /// An input whose compose table has one sequence, `dead_circumflex` then `e`, and no locale.
    fn input_with_circumflex() -> Input {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = xkb::compose::Table::new_from_buffer(
            &context,
            "<dead_circumflex> <e> : \"ê\"\n",
            "C",
            xkb::compose::FORMAT_TEXT_V1,
            xkb::compose::COMPILE_NO_FLAGS,
        )
        .expect("a compose table from a buffer");
        let compose = xkb::compose::State::new(&table, xkb::compose::STATE_NO_FLAGS);

        Input {
            mapper: KeyMapper::compile(&context, KEYMAP, Some(compose)),
            ..Input::default()
        }
    }

    #[test]
    fn a_dead_key_then_a_letter_makes_the_accented_letter() {
        let mut input = input_with_circumflex();
        assert_eq!(
            input.key(20 - EVDEV_TO_XKB, KeyState::Pressed),
            None,
            "the dead key types nothing by itself"
        );
        assert_eq!(
            input.key(26 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('ê'))
        );
    }

    #[test]
    fn a_letter_that_cancels_a_dead_key_is_consumed_and_the_next_letter_is_plain() {
        let mut input = input_with_circumflex();
        assert_eq!(input.key(20 - EVDEV_TO_XKB, KeyState::Pressed), None);
        assert_eq!(
            input.key(53 - EVDEV_TO_XKB, KeyState::Pressed),
            None,
            "x does not complete the sequence, so it is consumed"
        );
        assert_eq!(
            input.key(26 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('e'))
        );
    }

    #[test]
    fn leaving_focus_abandons_an_open_dead_key() {
        let mut input = input_with_circumflex();
        assert_eq!(input.key(20 - EVDEV_TO_XKB, KeyState::Pressed), None);
        input.release_transient_modifiers();
        assert_eq!(
            input.key(26 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('e'))
        );
    }

    #[test]
    fn enter_passes_through_an_open_dead_key() {
        let mut input = input_with_circumflex();
        assert_eq!(input.key(20 - EVDEV_TO_XKB, KeyState::Pressed), None);
        assert_eq!(
            input.key(36 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Enter),
            "Enter is a named key and is not swallowed by the open sequence"
        );
        assert_eq!(
            input.key(26 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('e')),
            "Enter abandoned the sequence, so e is plain"
        );
    }

    #[test]
    fn shift_altgr_and_caps_lock_leave_an_open_dead_key_alone() {
        let mut input = input_with_circumflex();
        assert_eq!(input.key(20 - EVDEV_TO_XKB, KeyState::Pressed), None);
        for modifier in [50, 108, 66] {
            // Shift_L, ISO_Level3_Shift (AltGr) and Caps_Lock, as xkb codes.
            assert_eq!(
                input.key(modifier - EVDEV_TO_XKB, KeyState::Pressed),
                None,
                "a modifier types nothing"
            );
        }
        assert_eq!(
            input.key(26 - EVDEV_TO_XKB, KeyState::Pressed),
            Some(Key::Char('ê')),
            "no modifier abandoned the dead key, so the accent still lands"
        );
    }

    #[test]
    fn modifier_keysyms_are_the_ones_xkb_ignores() {
        for raw in [
            0xffe1, // Shift_L
            0xffe5, // Caps_Lock
            0xffeb, // Super_L
            0xfe03, // ISO_Level3_Shift
            0xff7e, // Mode_switch
            0xff7f, // Num_Lock
        ] {
            assert!(is_modifier_keysym(raw), "{raw:#x} is a modifier");
        }
        for raw in [0x61, 0xff0d, 0xfe5e, 0xff08] {
            assert!(!is_modifier_keysym(raw), "{raw:#x} is not a modifier");
        }
    }

    #[test]
    fn system_locale_file_names_the_compose_locale() {
        assert_eq!(
            parse_locale_file("# set by the installer\nLANG=\"de_DE.UTF-8\"\n").as_deref(),
            Some("de_DE.UTF-8")
        );
        assert_eq!(
            parse_locale_file("LANG=en_US.UTF-8\nLC_CTYPE='fr_FR.UTF-8'\n").as_deref(),
            Some("fr_FR.UTF-8"),
            "LC_CTYPE outranks LANG, as in the environment"
        );
        assert_eq!(
            parse_locale_file("LANG=$(reboot)\n"),
            None,
            "a value that is not a locale name is refused"
        );
        assert_eq!(parse_locale_file("LANGUAGE=de\n"), None);
    }

    #[test]
    fn the_c_locale_table_build_does_not_panic() {
        // Only the build is checked: a machine without the X locale data has no table, and
        // `locale_compose_state` then decodes as before.
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let _ = compose_table(&context, OsStr::new("C"));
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
