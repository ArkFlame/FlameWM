//! Shortcut (hotkey) grab ownership for the X11 desktop.
//!
//! The pure parts (binding parsing, keysym lookup, staged/active bookkeeping,
//! commit and rollback ordering) are independent of the X connection so they
//! can be tested with fakes. The X side effects live behind [`GrabBackend`];
//! [`XGrabBackend`] is the only implementation that touches the server.

use std::collections::BTreeMap;

use flamewm_api::chord::chord_tokens;
use flamewm_api::shortcuts::{
    ACTION_KEYBOARD_MOVE, ACTION_KEYBOARD_RESIZE, ACTION_WINDOW_CLOSE, KeyBinding,
};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask, Window};

pub const MOD_SHIFT: u16 = 1 << 0;
pub const MOD_LOCK: u16 = 1 << 1;
pub const MOD_CONTROL: u16 = 1 << 2;
pub const MOD_ALT: u16 = 1 << 3;
pub const MOD_NUM_LOCK: u16 = 1 << 4;
pub const MOD_HYPER: u16 = 1 << 5;
pub const MOD_SUPER: u16 = 1 << 6;

/// Lock state bits that must not change which binding fires.
const LOCK_BITS: u16 = MOD_LOCK | MOD_NUM_LOCK;

/// XKB effective keyboard group, reported in bits 13-14 of a `KeyPress` state. It selects the layout,
/// not a modifier, so it must not change which binding fires (a second layout would silently kill
/// every chord).
const GROUP_BITS: u16 = 0x6000;

/// Pointer button state bits (Button1..Button5, bits 8-12). A passive key grab never matches on
/// them, so a button held during a chord (a window drag with Ctrl+Super+Arrow) must not stop it.
const BUTTON_BITS: u16 = 0x1f00;

/// Keysym values from the X11 keysym definitions (keysymdef.h).
const KEYSYM_NAMES: &[(&str, u32)] = &[
    ("space", 0x0020),
    ("minus", 0x002d),
    ("-", 0x002d),
    ("equal", 0x003d),
    ("=", 0x003d),
    ("BackSpace", 0xff08),
    ("Tab", 0xff09),
    ("Return", 0xff0d),
    ("Enter", 0xff0d),
    ("Pause", 0xff13),
    ("Escape", 0xff1b),
    ("Home", 0xff50),
    ("Left", 0xff51),
    ("Up", 0xff52),
    ("Right", 0xff53),
    ("Down", 0xff54),
    ("Page_Up", 0xff55),
    ("Page_Down", 0xff56),
    ("End", 0xff57),
    ("Print", 0xff61),
    ("Insert", 0xff63),
    ("Menu", 0xff67),
    ("Shift_L", 0xffe1),
    ("Shift_R", 0xffe2),
    ("Control_L", 0xffe3),
    ("Control_R", 0xffe4),
    ("Meta_L", 0xffe7),
    ("Meta_R", 0xffe8),
    ("Alt_L", 0xffe9),
    ("Alt_R", 0xffea),
    ("Super_L", 0xffeb),
    ("Super_R", 0xffec),
    ("Hyper_L", 0xffed),
    ("Hyper_R", 0xffee),
    ("Delete", 0xffff),
    ("F1", 0xffbe),
    ("F2", 0xffbf),
    ("F3", 0xffc0),
    ("F4", 0xffc1),
    ("F5", 0xffc2),
    ("F6", 0xffc3),
    ("F7", 0xffc4),
    ("F8", 0xffc5),
    ("F9", 0xffc6),
    ("F10", 0xffc7),
    ("F11", 0xffc8),
    ("F12", 0xffc9),
    ("XF86AudioLowerVolume", 0x1008_ff11),
    ("XF86AudioMute", 0x1008_ff12),
    ("XF86AudioRaiseVolume", 0x1008_ff13),
    ("XF86AudioMicMute", 0x1008_ffb2),
    ("XF86HomePage", 0x1008_ff18),
    ("XF86WWW", 0x1008_ff2e),
    ("XF86Search", 0x1008_ff1b),
    ("XF86Mail", 0x1008_ff19),
    ("XF86Calculator", 0x1008_ff1d),
    ("XF86Explorer", 0x1008_ff5d),
    ("XF86Favorites", 0x1008_ff30),
    ("XF86MyComputer", 0x1008_ff33),
    ("XF86Tools", 0x1008_ff81),
    ("XF86ScreenSaver", 0x1008_ff2d),
    ("XF86Sleep", 0x1008_ff2f),
    ("XF86AudioPlay", 0x1008_ff14),
    ("XF86AudioStop", 0x1008_ff15),
    ("XF86AudioPrev", 0x1008_ff16),
    ("XF86AudioNext", 0x1008_ff17),
    ("XF86MonBrightnessUp", 0x1008_ff02),
    ("XF86MonBrightnessDown", 0x1008_ff03),
    ("XF86Back", 0x1008_ff26),
    ("XF86Forward", 0x1008_ff27),
    ("XF86Refresh", 0x1008_ff29),
];

/// Resolves a keysym name (case-insensitive) or a single ASCII letter/digit.
#[must_use]
pub fn keysym_for_name(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    let single = chars.next().filter(|_| chars.next().is_none());
    if let Some(only) = single.filter(char::is_ascii_alphanumeric) {
        return Some(u32::from(only.to_ascii_lowercase()));
    }
    // The plus key (keysym `plus`, 0x2b) is the one punctuation key a chord names: `Ctrl++`.
    if single == Some('+') {
        return Some(u32::from('+'));
    }
    KEYSYM_NAMES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, keysym)| *keysym)
        .or_else(|| {
            // Round-trips keys the capture UI has no name for: `Keysym(0x1008ff18)`.
            let hex = name.strip_prefix("Keysym(0x")?.strip_suffix(')')?;
            u32::from_str_radix(hex, 16).ok().filter(|k| *k != 0)
        })
}

/// Maps a modifier token to its X modifier bit, or `None` when the token is
/// not a modifier name.
#[must_use]
pub fn modifier_bit(token: &str) -> Option<u16> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(MOD_CONTROL),
        "shift" => Some(MOD_SHIFT),
        "alt" => Some(MOD_ALT),
        "super" | "meta" | "logo" | "win" => Some(MOD_SUPER),
        "hyper" => Some(MOD_HYPER),
        _ => None,
    }
}

/// Left-hand keysym used when a binding is a bare modifier such as `Super`.
fn modifier_only_keysym(token: &str) -> Option<u32> {
    let name = match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Control_L",
        "shift" => "Shift_L",
        "alt" => "Alt_L",
        "meta" => "Meta_L",
        "super" => "Super_L",
        "hyper" => "Hyper_L",
        _ => return None,
    };
    keysym_for_name(name)
}

/// A parsed binding: one keysym plus the modifier bits that must be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    pub keysym: u32,
    pub modifiers: u16,
}

/// Parses a normalized binding such as `Ctrl+Super+Left` or `Super`.
///
/// The last token is the key. A single modifier token is a bare-modifier key
/// (for example `Super` means the left Super key).
pub fn parse_binding(normalized: &str) -> FlameResult<KeyChord> {
    let tokens: Vec<&str> = chord_tokens(normalized).collect();
    let Some((key, prefix)) = tokens.split_last() else {
        return Err(FlameError::new(ErrorCode::InvalidArgument, "empty binding"));
    };
    let mut modifiers = 0u16;
    for token in prefix {
        let bit = modifier_bit(token).ok_or_else(|| {
            FlameError::new(
                ErrorCode::InvalidArgument,
                format!("unknown shortcut modifier: {token}"),
            )
        })?;
        modifiers |= bit;
    }
    let keysym = modifier_only_keysym(key)
        .filter(|_| prefix.is_empty())
        .or_else(|| keysym_for_name(key))
        .ok_or_else(|| {
            FlameError::new(
                ErrorCode::NotFound,
                format!("shortcut key is not recognised: {key}"),
            )
        })?;
    Ok(KeyChord { keysym, modifiers })
}

/// Keysym-to-keycode lookup. Implemented by [`KeyboardTable`] for the live
/// server and by fakes in tests.
pub trait KeycodeLookup {
    fn keycodes_for(&self, keysym: u32) -> Vec<u8>;

    /// Keycodes that produce `keysym`, each with the modifier bits its level needs: `MOD_SHIFT`
    /// for a keysym on the Shift level (column 1, not keypad), none otherwise. A grab on the
    /// unshifted keycode would fire on the plain key, so the level must be part of the grab.
    fn keycode_levels_for(&self, keysym: u32) -> Vec<(u8, u16)> {
        self.keycodes_for(keysym)
            .into_iter()
            .map(|keycode| (keycode, 0))
            .collect()
    }
}

/// Snapshot of the server keyboard mapping (`GetKeyboardMapping`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyboardTable {
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
}

impl KeyboardTable {
    #[must_use]
    pub fn new(min_keycode: u8, keysyms_per_keycode: u8, keysyms: Vec<u32>) -> Self {
        Self {
            min_keycode,
            keysyms_per_keycode: usize::from(keysyms_per_keycode),
            keysyms,
        }
    }
}

impl KeycodeLookup for KeyboardTable {
    fn keycodes_for(&self, keysym: u32) -> Vec<u8> {
        self.keycode_levels_for(keysym)
            .into_iter()
            .map(|(keycode, _)| keycode)
            .collect()
    }

    fn keycode_levels_for(&self, keysym: u32) -> Vec<(u8, u16)> {
        if self.keysyms_per_keycode == 0 {
            return Vec::new();
        }
        self.keysyms
            .chunks(self.keysyms_per_keycode)
            .enumerate()
            .filter_map(|(index, row)| {
                // The first column holding the keysym decides the level: column 0 is unshifted,
                // column 1 is the Shift level. Keypad keys take column 1 from NumLock, which the
                // grab variants already cover. Columns 2 and up (AltGr) keep the unshifted grab.
                let column = row.iter().position(|&symbol| symbol == keysym)?;
                let offset = u8::try_from(index).ok()?;
                let keycode = self.min_keycode.checked_add(offset)?;
                let level = if column == 1 && !is_keypad_keysym(keysym) {
                    MOD_SHIFT
                } else {
                    0
                };
                Some((keycode, level))
            })
            .collect()
    }
}

/// One root-window passive grab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Grab {
    pub keycode: u8,
    pub modifiers: u16,
    /// Keyboard-sync passive grab: the WM must `AllowEvents` after handling its press.
    pub sync: bool,
}

/// A grab owned by an action. An optional grab may fail without failing the
/// commit; see [`ShortcutGrabs::commit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub action: String,
    pub grab: Grab,
    pub optional: bool,
    /// False for a bare-modifier binding such as `Super`. Such a binding is tracked for lookup
    /// only: a passive `XGrabKey` on it would swallow the key for every client, so the WM's raw
    /// input feed reports it instead.
    pub server_grab: bool,
}

/// Keysyms of the modifier keys a bare-modifier binding can name.
const MODIFIER_KEYSYMS: [u32; 12] = [
    0xffe1, 0xffe2, // Shift_L, Shift_R
    0xffe3, 0xffe4, // Control_L, Control_R
    0xffe7, 0xffe8, // Meta_L, Meta_R
    0xffe9, 0xffea, // Alt_L, Alt_R
    0xffeb, 0xffec, // Super_L, Super_R
    0xffed, 0xffee, // Hyper_L, Hyper_R
];

/// True for a keypad keysym (`KP_*`, keysymdef.h 0xff80..=0xffbd).
fn is_keypad_keysym(keysym: u32) -> bool {
    (0xff80..=0xffbd).contains(&keysym)
}

/// True for a chord that is one modifier key with no other key and no modifier bits.
#[must_use]
pub fn is_modifier_only_chord(chord: KeyChord) -> bool {
    chord.modifiers == 0 && MODIFIER_KEYSYMS.contains(&chord.keysym)
}

/// XF86 media keys are optional: another client or desktop may already own
/// them, and losing one must not drop the rest of the hotkey set.
#[must_use]
pub fn is_optional_keysym(keysym: u32) -> bool {
    (0x1008_ff00..=0x1008_ffff).contains(&keysym)
}

/// True for a chord whose key is one printable ASCII character, or one of the editing keys every
/// text field needs (Return, `KP_Enter`, Tab, `BackSpace`, Delete, the arrows), held without Ctrl, Alt
/// or Super. A root grab on such a key fires on ordinary typing: a bare `d` grab would trigger its
/// action on every `d` and would also shadow the real `Super+d` / `Ctrl+Alt+d` chords, and a bare
/// Return grab would swallow Enter in every client. Keys with no typing role (Print, F-keys, XF86
/// media keys) stay grabbable on their own.
#[must_use]
pub fn is_bare_typing_chord(chord: KeyChord) -> bool {
    let typing_key = is_printable_keysym(chord.keysym)
        || matches!(
            chord.keysym,
            0xff08 | 0xff09 | 0xff0d | 0xff51..=0xff54 | 0xff8d | 0xffff
        );
    typing_key && chord.modifiers & (MOD_CONTROL | MOD_ALT | MOD_SUPER) == 0
}

/// True for a keysym that produces a printable character: Latin-1 (`0x20..=0x7e`, `0xa0..=0xff`)
/// or a Unicode keysym (`0x0100_0000 + codepoint`) whose codepoint is not a control character.
fn is_printable_keysym(keysym: u32) -> bool {
    match keysym {
        0x20..=0x7e | 0xa0..=0xff => true,
        0x0100_0000..=0x10ff_ffff => {
            char::from_u32(keysym - 0x0100_0000).is_some_and(|c| !c.is_control())
        }
        _ => false,
    }
}

/// Resolves a chord to every keycode that produces its keysym, expanded over
/// the `NumLock` and `CapsLock` variants so locked keyboards still fire. A keysym on the Shift
/// level adds `MOD_SHIFT` to its grab, so the chord the user types (`Super+Shift+&` for `Super+1`
/// on AZERTY) is the one that fires.
///
/// A bare typing key resolves to no grab at all: `XGrabKey` would swallow the key everywhere.
pub fn resolve(
    action: &str,
    chord: KeyChord,
    lookup: &dyn KeycodeLookup,
) -> FlameResult<Vec<Entry>> {
    if is_bare_typing_chord(chord) {
        flamewm_api::diag_eprintln!(
            "flamewm: shortcut {action} is a bare typing key; it is not grabbed so typing stays intact"
        );
        return Ok(Vec::new());
    }
    let keycodes = lookup.keycode_levels_for(chord.keysym);
    // An optional XF86 media key that this keyboard map lacks (VM, minimal keymap) is skipped on
    // its own: failing here would abort the whole grab set and leave the session with no shortcuts.
    if keycodes.is_empty() && is_optional_keysym(chord.keysym) {
        flamewm_api::diag_eprintln!(
            "flamewm: shortcut {action} is not mapped on this keyboard; skipped"
        );
        return Ok(Vec::new());
    }
    if keycodes.is_empty() {
        return Err(FlameError::new(
            ErrorCode::NotFound,
            format!("shortcut for {action} is not mapped on this keyboard"),
        ));
    }
    let variants = [0, MOD_LOCK, MOD_NUM_LOCK, MOD_LOCK | MOD_NUM_LOCK];
    let mut entries = Vec::new();
    for (keycode, level) in keycodes {
        for variant in variants {
            entries.push(Entry {
                action: action.to_owned(),
                grab: Grab {
                    keycode,
                    modifiers: chord.modifiers | level | variant,
                    sync: matches!(action, ACTION_KEYBOARD_MOVE | ACTION_KEYBOARD_RESIZE),
                },
                optional: is_optional_keysym(chord.keysym),
                server_grab: !is_modifier_only_chord(chord),
            });
        }
    }
    Ok(entries)
}

/// X side effects for grabs. The real implementation is [`XGrabBackend`].
pub trait GrabBackend {
    fn grab(&mut self, grab: Grab) -> FlameResult<()>;
    fn ungrab(&mut self, grab: Grab);
}

/// Grab set owned by the desktop: the active grabs plus an optional staged set
/// that only becomes active through [`ShortcutGrabs::commit`].
#[derive(Debug, Default)]
pub struct ShortcutGrabs {
    active: Vec<Entry>,
    staged: Option<Vec<Vec<Entry>>>,
    /// Set when a failed commit could not re-establish the previous grabs.
    degraded: bool,
    /// Bumped each time a commit makes a new `active` set, so lookups cached per generation stay
    /// valid only while the active grabs are unchanged.
    generation: u64,
    /// Last set that `prepare` resolved successfully. Kept so a keymap change can re-resolve it.
    desired: Option<BTreeMap<String, KeyBinding>>,
}

impl ShortcutGrabs {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active: Vec::new(),
            staged: None,
            degraded: false,
            generation: 0,
            desired: None,
        }
    }

    #[must_use]
    pub fn active(&self) -> &[Entry] {
        &self.active
    }

    #[must_use]
    pub fn has_staged(&self) -> bool {
        self.staged.is_some()
    }

    /// Resolves every binding and stages the result. Never touches the active
    /// grabs. Any failure clears the staged set and leaves the active set as is.
    pub fn prepare(
        &mut self,
        desired: &BTreeMap<String, KeyBinding>,
        lookup: &dyn KeycodeLookup,
    ) -> FlameResult<()> {
        self.staged = None;
        self.staged = Some(build_staged(desired, lookup)?);
        self.desired = Some(desired.clone());
        Ok(())
    }

    /// Stages the last prepared set again against `lookup`, so keysyms that moved to other
    /// keycodes (a keymap change) are grabbed where they now are. `Ok(false)` when nothing was
    /// prepared yet. Commit the staged set to make it active.
    pub fn reresolve(&mut self, lookup: &dyn KeycodeLookup) -> FlameResult<bool> {
        let Some(desired) = self.desired.clone() else {
            return Ok(false);
        };
        self.prepare(&desired, lookup)?;
        Ok(true)
    }

    /// Makes the staged set active, touching only the grabs that differ. A grab the active set
    /// already holds is left alone; new grabs are requested and grabs the staged set no longer
    /// wants are released after the new set is in place, so no kept key is ever ungrabbed. A
    /// commit that changes nothing issues no X request and keeps the generation. A grab already
    /// held by another client is logged once and that binding is skipped, even when it is not
    /// optional. Other failures on a required grab undo this commit's new grabs, restore any
    /// active grab they displaced, and return the error with the previous set still active.
    pub fn commit(&mut self, backend: &mut dyn GrabBackend) -> FlameResult<()> {
        let next = self.staged.take().ok_or_else(|| {
            FlameError::new(ErrorCode::InvalidArgument, "no shortcut set is staged")
        })?;
        // After a degraded commit some active grabs are not held, so none is trusted as held.
        let trust_active = !self.degraded;
        let mut granted: Vec<Entry> = Vec::new();
        // Every grab this commit requested, including those a later binding drops; undo and
        // the final release both work from this list.
        let mut added: Vec<Grab> = Vec::new();
        for binding in next {
            let start = granted.len();
            for entry in binding {
                if !entry.server_grab {
                    granted.push(entry);
                    continue;
                }
                let held = trust_active
                    && self
                        .active
                        .iter()
                        .any(|old| old.server_grab && old.grab == entry.grab);
                if held {
                    granted.push(entry);
                    continue;
                }
                match backend.grab(entry.grab) {
                    Ok(()) => {
                        added.push(entry.grab);
                        granted.push(entry);
                    }
                    Err(error) if entry.optional || error.code == ErrorCode::Conflict => {
                        flamewm_api::diag_eprintln!(
                            "flamewm: shortcut for {} was not grabbed: {}",
                            entry.action,
                            error.message
                        );
                        // Drop this chord's variants, not other chords for the same action.
                        granted.truncate(start);
                        break;
                    }
                    Err(error) => {
                        let restored = self.revert_commit(backend, &added);
                        return Err(match restored {
                            Ok(()) => error,
                            Err(restore_error) => {
                                self.degraded = true;
                                FlameError::new(
                                    error.code,
                                    format!("{}; {}", error.message, restore_error.message),
                                )
                            }
                        });
                    }
                }
            }
        }
        // Release what the new set no longer wants: previously active grabs and grabs this
        // commit requested then dropped. A key the new set keeps is never released here.
        let wanted: Vec<(u8, u16)> = granted
            .iter()
            .filter(|entry| entry.server_grab)
            .map(|entry| (entry.grab.keycode, entry.grab.modifiers))
            .collect();
        let unwanted = |grab: &Grab| !wanted.contains(&(grab.keycode, grab.modifiers));
        for old in self.active.iter().filter(|entry| entry.server_grab) {
            if unwanted(&old.grab) {
                backend.ungrab(old.grab);
            }
        }
        for grab in &added {
            if unwanted(grab) {
                backend.ungrab(*grab);
            }
        }
        let changed = granted != self.active;
        self.active = granted;
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        self.degraded = false;
        Ok(())
    }

    /// Generation of the active grab set; changes only when a commit activates a new set.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Discards the staged set. If a previous commit left the previous grabs
    /// missing, they are re-grabbed here.
    pub fn rollback(&mut self, backend: &mut dyn GrabBackend) {
        self.staged = None;
        if self.degraded && self.regrab_active(backend).is_ok() {
            self.degraded = false;
        }
    }

    /// Returns the action bound to a key press, ignoring NumLock/CapsLock state.
    #[must_use]
    pub fn action_for_key(&self, keycode: u8, state: u16) -> Option<&str> {
        let stripped = state & !(LOCK_BITS | GROUP_BITS | BUTTON_BITS);
        self.active
            .iter()
            .find(|entry| {
                entry.grab.keycode == keycode && (entry.grab.modifiers & !LOCK_BITS) == stripped
            })
            .map(|entry| entry.action.as_str())
    }

    fn regrab_active(&self, backend: &mut dyn GrabBackend) -> FlameResult<()> {
        let mut failure: Option<FlameError> = None;
        for entry in self.active.iter().filter(|entry| entry.server_grab) {
            if let Err(error) = backend.grab(entry.grab) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Undoes a failed commit: releases every grab it requested, then re-requests the active
    /// grabs those releases could have dropped. The server keeps one grab per key and modifier
    /// pair, so a new grab with a different sync flag displaces the active one. A degraded
    /// state re-requests every active grab, since none is known to be held.
    fn revert_commit(&self, backend: &mut dyn GrabBackend, added: &[Grab]) -> FlameResult<()> {
        for grab in added {
            backend.ungrab(*grab);
        }
        let mut failure: Option<FlameError> = None;
        for old in self.active.iter().filter(|entry| entry.server_grab) {
            let displaced = self.degraded
                || added.iter().any(|grab| {
                    grab.keycode == old.grab.keycode && grab.modifiers == old.grab.modifiers
                });
            if displaced && let Err(error) = backend.grab(old.grab) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

fn build_staged(
    desired: &BTreeMap<String, KeyBinding>,
    lookup: &dyn KeycodeLookup,
) -> FlameResult<Vec<Vec<Entry>>> {
    let mut staged = Vec::new();
    // Keyed by keycode and modifiers, not the full `Grab`: the server keeps one grab per pair, so
    // two actions on one chord must conflict even when only their sync flag differs.
    let mut owners: BTreeMap<(u8, u16), (String, u32)> = BTreeMap::new();
    for (action, binding) in desired {
        let Some(value) = binding.0.as_deref() else {
            continue;
        };
        let chord = parse_binding(value)?;
        let entries = resolve(action, chord, lookup)?;
        // Layouts such as German put `0` and `equal` on one keycode (shifted level), so two
        // different keysyms can alias one grab. That is a layout limit, not a user duplicate:
        // keep the earlier action and skip this one instead of dropping every shortcut.
        if let Some((other, _)) = entries
            .iter()
            .find_map(|entry| owners.get(&(entry.grab.keycode, entry.grab.modifiers)))
            .filter(|(_, keysym)| *keysym != chord.keysym)
        {
            flamewm_api::diag_eprintln!(
                "flamewm: shortcut for {action} shares a key with {other} on this keyboard layout; {action} is not grabbed"
            );
            continue;
        }
        for entry in &entries {
            let pair = (entry.grab.keycode, entry.grab.modifiers);
            if let Some((other, _)) = owners.insert(pair, (action.clone(), chord.keysym)) {
                return Err(FlameError::new(
                    ErrorCode::Conflict,
                    format!("shortcut for {action} conflicts with {other}"),
                ));
            }
        }
        staged.push(entries);
    }
    // Match Wayland: Alt+F4 closes only when no configured binding owns the chord.
    let fallback = parse_binding("Alt+F4")?;
    if let Ok(entries) = resolve(ACTION_WINDOW_CLOSE, fallback, lookup)
        && entries
            .iter()
            .all(|entry| !owners.contains_key(&(entry.grab.keycode, entry.grab.modifiers)))
    {
        staged.push(entries);
    }
    Ok(staged)
}

/// Grab backend that issues XGrabKey/XUngrabKey on the root window of the
/// connection the desktop already owns.
pub struct XGrabBackend<'a, C: Connection> {
    conn: &'a C,
    root: Window,
}

impl<'a, C: Connection> XGrabBackend<'a, C> {
    pub fn new(conn: &'a C, root: Window) -> Self {
        Self { conn, root }
    }
}

impl<C: Connection> GrabBackend for XGrabBackend<'_, C> {
    fn grab(&mut self, grab: Grab) -> FlameResult<()> {
        let cookie = self
            .conn
            .grab_key(
                false,
                self.root,
                ModMask::from(grab.modifiers),
                grab.keycode,
                GrabMode::ASYNC,
                if grab.sync {
                    GrabMode::SYNC
                } else {
                    GrabMode::ASYNC
                },
            )
            .map_err(|error| FlameError::new(ErrorCode::IoFailure, error.to_string()))?;
        match cookie.check() {
            Ok(()) => Ok(()),
            Err(ReplyError::X11Error(error)) if error.error_kind == ErrorKind::Access => {
                Err(FlameError::new(
                    ErrorCode::Conflict,
                    "shortcut is already grabbed by another client",
                ))
            }
            Err(error) => Err(FlameError::new(
                ErrorCode::Unavailable,
                format!("XGrabKey failed: {error}"),
            )),
        }
    }

    fn ungrab(&mut self, grab: Grab) {
        // Fire-and-forget: a failed ungrab leaves at most a stale grab that the
        // next commit replaces; there is no caller that can act on the error.
        let _ = self
            .conn
            .ungrab_key(grab.keycode, self.root, ModMask::from(grab.modifiers));
        let _ = self.conn.flush();
    }
}

/// Reads the server keyboard mapping for the full keycode range.
pub fn read_keyboard_table<C: Connection>(conn: &C) -> FlameResult<KeyboardTable> {
    let setup = conn.setup();
    let min = setup.min_keycode;
    let count = setup.max_keycode.saturating_sub(min).saturating_add(1);
    let reply = conn
        .get_keyboard_mapping(min, count)
        .map_err(|error| FlameError::new(ErrorCode::IoFailure, error.to_string()))?
        .reply()
        .map_err(|error| FlameError::new(ErrorCode::IoFailure, error.to_string()))?;
    Ok(KeyboardTable::new(
        min,
        reply.keysyms_per_keycode,
        reply.keysyms,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use flamewm_api::shortcuts::ACTION_WORKSPACE_RIGHT;

    use super::*;

    /// Keysym-to-keycode table with fixed keycodes for test keys.
    struct FakeLookup(BTreeMap<u32, Vec<u8>>);

    impl FakeLookup {
        fn standard() -> Self {
            let mut map = BTreeMap::new();
            map.insert(keysym_for_name("Super_L").unwrap(), vec![133]);
            map.insert(keysym_for_name("Left").unwrap(), vec![113]);
            map.insert(keysym_for_name("Right").unwrap(), vec![114]);
            map.insert(keysym_for_name("Up").unwrap(), vec![111]);
            map.insert(keysym_for_name("Down").unwrap(), vec![116]);
            map.insert(keysym_for_name("F4").unwrap(), vec![70]);
            map.insert(keysym_for_name("a").unwrap(), vec![38]);
            map.insert(keysym_for_name("A").unwrap(), vec![38]);
            map.insert(keysym_for_name("q").unwrap(), vec![24]);
            Self(map)
        }
    }

    impl KeycodeLookup for FakeLookup {
        fn keycodes_for(&self, keysym: u32) -> Vec<u8> {
            self.0.get(&keysym).cloned().unwrap_or_default()
        }
    }

    /// Records held grabs and fails a configured grab to simulate `BadAccess`.
    #[derive(Default)]
    struct FakeBackend {
        held: BTreeSet<Grab>,
        fail_on: Option<Grab>,
        grab_calls: usize,
        ungrab_calls: usize,
    }

    impl GrabBackend for FakeBackend {
        fn grab(&mut self, grab: Grab) -> FlameResult<()> {
            self.grab_calls += 1;
            if self.fail_on == Some(grab) {
                return Err(FlameError::new(
                    ErrorCode::Conflict,
                    "shortcut is already grabbed by another client",
                ));
            }
            self.held.insert(grab);
            Ok(())
        }

        fn ungrab(&mut self, grab: Grab) {
            self.ungrab_calls += 1;
            self.held.remove(&grab);
        }
    }

    fn desired(pairs: &[(&str, &str)]) -> BTreeMap<String, KeyBinding> {
        pairs
            .iter()
            .map(|(action, binding)| ((*action).to_owned(), KeyBinding::assigned(*binding)))
            .collect()
    }

    fn base_grab(keycode: u8, modifiers: u16) -> Grab {
        Grab {
            keycode,
            modifiers,
            sync: false,
        }
    }

    /// Stages `pairs` against the standard lookup and commits them.
    fn install(grabs: &mut ShortcutGrabs, backend: &mut FakeBackend, pairs: &[(&str, &str)]) {
        grabs
            .prepare(&desired(pairs), &FakeLookup::standard())
            .unwrap();
        grabs.commit(backend).unwrap();
    }

    #[test]
    fn bare_modifier_binding_is_tracked_but_never_server_grabbed() {
        let mut grabs = ShortcutGrabs::new();
        let mut backend = FakeBackend::default();
        install(
            &mut grabs,
            &mut backend,
            &[("Start", "Super"), ("Other", "Super+a")],
        );
        // Super_L (133) resolves for lookup but takes no XGrabKey; Super+a still does.
        assert_eq!(grabs.action_for_key(133, 0), Some("Start"));
        assert!(backend.held.iter().all(|grab| grab.keycode != 133));
        assert!(backend.held.contains(&base_grab(38, MOD_SUPER)));
        // Super+a x4 lock variants, plus the Alt+F4 fallback x4 that build_staged always
        // stages when no configured binding owns it. The bare Super binding adds none.
        assert_eq!(backend.grab_calls, 8);
        assert!(backend.held.contains(&base_grab(70, MOD_ALT)));
    }

    #[test]
    fn reresolve_moves_grabs_to_the_keycode_the_keysym_now_has() {
        let mut grabs = ShortcutGrabs::new();
        let mut backend = FakeBackend::default();
        install(&mut grabs, &mut backend, &[("Other", "Super+a")]);
        assert!(backend.held.contains(&base_grab(38, MOD_SUPER)));

        // Keymap change: the `a` keysym moved from keycode 38 to 39.
        let mut moved = FakeLookup::standard();
        moved.0.insert(keysym_for_name("a").unwrap(), vec![39]);
        moved.0.insert(keysym_for_name("A").unwrap(), vec![39]);
        assert!(grabs.reresolve(&moved).unwrap());
        grabs.commit(&mut backend).unwrap();

        assert!(backend.held.contains(&base_grab(39, MOD_SUPER)));
        assert!(!backend.held.contains(&base_grab(38, MOD_SUPER)));
        assert_eq!(grabs.action_for_key(39, MOD_SUPER), Some("Other"));
        assert_eq!(grabs.action_for_key(38, MOD_SUPER), None);
    }

    #[test]
    fn reresolve_without_a_prepared_set_does_nothing() {
        let mut grabs = ShortcutGrabs::new();
        assert!(!grabs.reresolve(&FakeLookup::standard()).unwrap());
        assert!(!grabs.has_staged());
    }

    #[test]
    fn modifier_only_chords_are_detected_and_chords_with_a_key_are_not() {
        let bare = |binding: &str| parse_binding(binding).unwrap();
        assert!(is_modifier_only_chord(bare("Super")));
        assert!(is_modifier_only_chord(bare("Ctrl")));
        assert!(!is_modifier_only_chord(bare("Super+a")));
        assert!(!is_modifier_only_chord(bare("Ctrl+Alt+Left")));
    }

    #[test]
    fn unresolvable_key_name_is_rejected_with_typed_error() {
        let error = parse_binding("Ctrl+NoSuchKey").expect_err("unknown key must fail");
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[test]
    fn unknown_modifier_is_rejected_with_typed_error() {
        let error = parse_binding("Hyperdrive+Left").expect_err("unknown modifier must fail");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    #[test]
    fn keysym_missing_from_keyboard_table_is_rejected() {
        let empty = KeyboardTable::new(8, 2, vec![0, 0, 0, 0]);
        let mut grabs = ShortcutGrabs::new();
        let error = grabs
            .prepare(&desired(&[("WorkspaceLeft", "Ctrl+Super+Left")]), &empty)
            .expect_err("unmapped keysym must fail");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(!grabs.has_staged());
    }

    #[test]
    fn parse_keeps_the_plus_key() {
        let plus = parse_binding("Ctrl++").expect("Ctrl with the plus key");
        assert_eq!(plus.keysym, u32::from('+'));
        assert_eq!(plus.modifiers, MOD_CONTROL);
        assert_eq!(
            parse_binding("+").expect("bare plus key").keysym,
            u32::from('+')
        );
        assert_eq!(
            parse_binding("Super+Shift++")
                .expect("plus under two modifiers")
                .modifiers,
            MOD_SUPER | MOD_SHIFT
        );
    }

    #[test]
    fn parse_resolves_modifiers_and_keysym() {
        let chord = parse_binding("Ctrl+Super+Left").expect("valid");
        assert_eq!(chord.keysym, keysym_for_name("Left").unwrap());
        assert_eq!(chord.modifiers, MOD_CONTROL | MOD_SUPER);
        // Desktop environments call the Windows key both Meta and Super; Alt remains separate.
        assert_eq!(parse_binding("Meta+d").unwrap().modifiers, MOD_SUPER);
        assert_eq!(parse_binding("Alt+d").unwrap().modifiers, MOD_ALT);
        let bare = parse_binding("Super").expect("bare modifier");
        assert_eq!(bare.keysym, keysym_for_name("Super_L").unwrap());
        assert_eq!(bare.modifiers, 0);
    }

    #[test]
    fn prepare_does_not_change_active_grabs() {
        let lookup = FakeLookup::standard();
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(&mut grabs, &mut backend, &[("WindowClose", "Alt+F4")]);
        let active_before = grabs.active().to_vec();

        grabs
            .prepare(&desired(&[("WorkspaceLeft", "Ctrl+Super+Left")]), &lookup)
            .unwrap();

        assert!(grabs.has_staged());
        assert_eq!(grabs.active(), active_before.as_slice());
        assert!(backend.held.contains(&base_grab(70, MOD_ALT)));
        assert_eq!(backend.grab_calls, 4, "prepare must not issue grabs");
        assert_eq!(
            grabs.action_for_key(70, MOD_ALT),
            Some("WindowClose"),
            "active binding still fires until commit"
        );
    }

    #[test]
    fn failed_prepare_keeps_previous_staged_out_and_active_intact() {
        let lookup = FakeLookup::standard();
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(&mut grabs, &mut backend, &[("WindowClose", "Alt+F4")]);

        let error = grabs
            .prepare(&desired(&[("WorkspaceLeft", "Ctrl+Bogus")]), &lookup)
            .expect_err("bad binding");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(!grabs.has_staged());
        assert_eq!(grabs.action_for_key(70, MOD_ALT), Some("WindowClose"));
    }

    #[test]
    fn commit_swaps_grab_set_and_ungrabs_previous() {
        let lookup = FakeLookup::standard();
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(
            &mut grabs,
            &mut backend,
            &[(ACTION_WINDOW_CLOSE, "Super+Q")],
        );

        let grabs_before = backend.grab_calls;
        let ungrabs_before = backend.ungrab_calls;
        grabs
            .prepare(&desired(&[("WindowClose", "Ctrl+Super+Up")]), &lookup)
            .unwrap();
        grabs.commit(&mut backend).unwrap();

        // Only the four Ctrl+Super+Up variants are requested and only the four Super+q
        // variants are released; the unchanged Alt+F4 fallback is not touched.
        assert_eq!(backend.grab_calls - grabs_before, 4);
        assert_eq!(backend.ungrab_calls - ungrabs_before, 4);
        assert!(backend.held.contains(&base_grab(70, MOD_ALT)));
        assert!(!backend.held.contains(&base_grab(24, MOD_SUPER)));
        assert!(
            backend
                .held
                .contains(&base_grab(111, MOD_CONTROL | MOD_SUPER))
        );
        assert_eq!(
            grabs.action_for_key(111, MOD_CONTROL | MOD_SUPER),
            Some("WindowClose")
        );
        assert_eq!(grabs.action_for_key(24, MOD_SUPER), None);
        assert_eq!(grabs.action_for_key(70, MOD_ALT), Some(ACTION_WINDOW_CLOSE));
    }

    #[test]
    fn commit_of_an_unchanged_set_issues_no_x_requests() {
        let lookup = FakeLookup::standard();
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        let pairs = [
            (ACTION_WINDOW_CLOSE, "Super+Q"),
            ("WorkspaceLeft", "Ctrl+Super+Left"),
        ];
        install(&mut grabs, &mut backend, &pairs);
        let held_before = backend.held.clone();
        let active_before = grabs.active().to_vec();
        let generation_before = grabs.generation();
        let grabs_before = backend.grab_calls;
        let ungrabs_before = backend.ungrab_calls;

        grabs.prepare(&desired(&pairs), &lookup).unwrap();
        grabs.commit(&mut backend).unwrap();

        // Same keys in the same staged set: the backend sees no grab and no ungrab, so the
        // hotkeys are never released, and the active set and its generation are unchanged.
        assert_eq!(backend.grab_calls, grabs_before);
        assert_eq!(backend.ungrab_calls, ungrabs_before);
        assert_eq!(backend.held, held_before);
        assert_eq!(grabs.active(), active_before.as_slice());
        assert_eq!(grabs.generation(), generation_before);
        assert_eq!(
            grabs.action_for_key(24, MOD_SUPER),
            Some(ACTION_WINDOW_CLOSE)
        );
        assert_eq!(
            grabs.action_for_key(113, MOD_CONTROL | MOD_SUPER),
            Some("WorkspaceLeft")
        );
    }

    #[test]
    fn required_grab_conflict_degrades_that_binding_and_commits_the_rest() {
        let lookup = FakeLookup::standard();
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();

        // `WorkspaceLeft` collides with another client on its first variant.
        backend.fail_on = Some(base_grab(113, MOD_CONTROL | MOD_SUPER));
        grabs
            .prepare(
                &desired(&[
                    ("WorkspaceLeft", "Ctrl+Super+Left"),
                    ("WorkspaceRight", "Ctrl+Super+Right"),
                ]),
                &lookup,
            )
            .unwrap();
        grabs
            .commit(&mut backend)
            .expect("a conflict must not fail the commit");

        // Every NumLock/CapsLock variant of the conflicted binding is skipped.
        assert!(
            !backend.held.iter().any(|grab| grab.keycode == 113),
            "all variants of the conflicted binding are released"
        );
        assert!(
            backend
                .held
                .contains(&base_grab(114, MOD_CONTROL | MOD_SUPER))
        );
        assert_eq!(grabs.action_for_key(113, MOD_CONTROL | MOD_SUPER), None);
        assert_eq!(
            grabs.action_for_key(114, MOD_CONTROL | MOD_SUPER),
            Some("WorkspaceRight")
        );
    }

    #[test]
    fn rollback_discards_staged_without_touching_grabs() {
        let lookup = FakeLookup::standard();
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(&mut grabs, &mut backend, &[("WindowClose", "Alt+F4")]);
        let held_before = backend.held.clone();

        grabs
            .prepare(&desired(&[("WindowClose", "Ctrl+Super+Up")]), &lookup)
            .unwrap();
        grabs.rollback(&mut backend);

        assert!(!grabs.has_staged());
        assert_eq!(backend.held, held_before);
        assert_eq!(grabs.action_for_key(70, MOD_ALT), Some("WindowClose"));
        assert!(
            grabs.commit(&mut backend).is_err(),
            "nothing staged to commit"
        );
    }

    #[test]
    fn keys_sharing_a_keycode_on_the_layout_do_not_drop_every_shortcut() {
        // German layouts bind `0` and `equal` to keycode 19 (shifted level).
        let mut map = BTreeMap::new();
        map.insert(keysym_for_name("0").unwrap(), vec![19]);
        map.insert(keysym_for_name("equal").unwrap(), vec![19]);
        map.insert(keysym_for_name("F4").unwrap(), vec![70]);
        let lookup = FakeLookup(map);
        let mut grabs = ShortcutGrabs::new();
        grabs
            .prepare(
                &desired(&[
                    ("WindowClose", "Alt+F4"),
                    ("ZoomIn", "Super+Alt+equal"),
                    ("ZoomReset", "Super+Alt+0"),
                ]),
                &lookup,
            )
            .expect("layout aliasing must not fail the whole set");
        let mut backend = FakeBackend::default();
        grabs.commit(&mut backend).expect("commit");
        assert_eq!(grabs.action_for_key(70, MOD_ALT), Some("WindowClose"));
        assert_eq!(
            grabs.action_for_key(19, MOD_SUPER | MOD_ALT),
            Some("ZoomIn")
        );
    }

    #[test]
    fn duplicate_binding_across_actions_is_rejected_at_prepare() {
        let lookup = FakeLookup::standard();
        let mut grabs = ShortcutGrabs::new();
        let error = grabs
            .prepare(
                &desired(&[("WindowClose", "Alt+F4"), ("WorkspaceUp", "Alt+F4")]),
                &lookup,
            )
            .expect_err("two actions on one chord must conflict");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(!grabs.has_staged());
    }

    #[test]
    fn duplicate_chord_with_different_sync_flag_is_still_a_conflict() {
        // KeyboardMove grabs with a sync flag, WindowClose does not; the server keeps one grab
        // per key and modifier pair, so the two must not both be staged.
        let lookup = FakeLookup::standard();
        let mut grabs = ShortcutGrabs::new();
        let error = grabs
            .prepare(
                &desired(&[(ACTION_KEYBOARD_MOVE, "Alt+F4"), ("WindowClose", "Alt+F4")]),
                &lookup,
            )
            .expect_err("one chord bound to two actions must conflict");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(!grabs.has_staged());
    }

    #[test]
    fn default_alt_f4_is_grabbed_alongside_super_q() {
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(
            &mut grabs,
            &mut backend,
            &[(ACTION_WINDOW_CLOSE, "Super+Q")],
        );
        for locks in [0, MOD_LOCK, MOD_NUM_LOCK, LOCK_BITS] {
            assert!(backend.held.contains(&base_grab(70, MOD_ALT | locks)));
            assert_eq!(
                grabs.action_for_key(70, MOD_ALT | locks),
                Some(ACTION_WINDOW_CLOSE)
            );
        }
        assert_eq!(
            grabs.action_for_key(24, MOD_SUPER),
            Some(ACTION_WINDOW_CLOSE)
        );
        assert_eq!(grabs.action_for_key(70, 0), None);
        assert_eq!(grabs.action_for_key(70, MOD_ALT | MOD_SHIFT), None);
    }

    #[test]
    fn held_pointer_button_does_not_block_a_key_chord() {
        // Button1 is state bit 8 (0x100): a window drag with Ctrl+Super+Arrow keeps it set.
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(
            &mut grabs,
            &mut backend,
            &[(ACTION_WORKSPACE_RIGHT, "Ctrl+Super+Right")],
        );
        let button1 = 0x100;
        assert_eq!(
            grabs.action_for_key(114, MOD_CONTROL | MOD_SUPER | button1),
            Some(ACTION_WORKSPACE_RIGHT)
        );
        assert_eq!(
            grabs.action_for_key(114, MOD_CONTROL | MOD_SUPER),
            Some(ACTION_WORKSPACE_RIGHT)
        );
    }

    #[test]
    fn configured_alt_f4_takes_precedence() {
        let mut backend = FakeBackend::default();
        let mut grabs = ShortcutGrabs::new();
        install(
            &mut grabs,
            &mut backend,
            &[
                (ACTION_WINDOW_CLOSE, "Super+Q"),
                (ACTION_KEYBOARD_MOVE, "alt+f4"),
            ],
        );
        assert_eq!(
            grabs.action_for_key(70, MOD_ALT),
            Some(ACTION_KEYBOARD_MOVE)
        );
        assert_eq!(backend.grab_calls, 8);
    }

    #[test]
    fn fallback_conflict_does_not_remove_configured_close_chord() {
        let mut backend = FakeBackend {
            fail_on: Some(base_grab(70, MOD_ALT | MOD_LOCK)),
            ..FakeBackend::default()
        };
        let mut grabs = ShortcutGrabs::new();
        install(
            &mut grabs,
            &mut backend,
            &[(ACTION_WINDOW_CLOSE, "Super+Q")],
        );
        assert!(!backend.held.iter().any(|grab| grab.keycode == 70));
        assert_eq!(grabs.action_for_key(70, MOD_ALT), None);
        assert_eq!(
            grabs.action_for_key(24, MOD_SUPER),
            Some(ACTION_WINDOW_CLOSE)
        );
    }

    #[test]
    fn optional_media_grab_conflict_is_skipped_and_required_bindings_commit() {
        let lookup = FakeLookup(BTreeMap::from([
            (keysym_for_name("Left").unwrap(), vec![113]),
            (keysym_for_name("F4").unwrap(), vec![70]),
            (0x1008_ff13, vec![123]),
        ]));
        let mut backend = FakeBackend {
            fail_on: Some(base_grab(123, 0)),
            ..FakeBackend::default()
        };
        let mut grabs = ShortcutGrabs::new();
        grabs
            .prepare(
                &desired(&[
                    ("WorkspaceLeft", "Ctrl+Super+Left"),
                    ("WindowClose", "Alt+F4"),
                    ("VolumeUp", "XF86AudioRaiseVolume"),
                ]),
                &lookup,
            )
            .unwrap();
        grabs
            .commit(&mut backend)
            .expect("optional conflict must not fail the commit");
        assert!(
            backend
                .held
                .contains(&base_grab(113, MOD_CONTROL | MOD_SUPER))
        );
        assert!(backend.held.contains(&base_grab(70, MOD_ALT)));
        assert!(
            !backend.held.iter().any(|grab| grab.keycode == 123),
            "every NumLock/CapsLock variant of the skipped binding is released"
        );
        assert_eq!(grabs.action_for_key(70, MOD_ALT), Some("WindowClose"));
        assert_eq!(grabs.action_for_key(123, 0), None);
        assert_eq!(grabs.active().len(), 8);
    }

    #[test]
    fn required_grab_conflict_degrades_even_with_optional_bindings() {
        let lookup = FakeLookup(BTreeMap::from([
            (keysym_for_name("F4").unwrap(), vec![70]),
            (0x1008_ff13, vec![123]),
        ]));
        let mut backend = FakeBackend {
            fail_on: Some(base_grab(70, MOD_ALT)),
            ..FakeBackend::default()
        };
        let mut grabs = ShortcutGrabs::new();
        grabs
            .prepare(
                &desired(&[
                    ("VolumeUp", "XF86AudioRaiseVolume"),
                    ("WindowClose", "Alt+F4"),
                ]),
                &lookup,
            )
            .unwrap();
        grabs
            .commit(&mut backend)
            .expect("a conflict must not fail the commit");
        assert_eq!(
            grabs.action_for_key(70, MOD_ALT),
            None,
            "the conflicted required binding is skipped"
        );
        assert_eq!(
            grabs.action_for_key(123, 0),
            Some("VolumeUp"),
            "the optional binding still commits"
        );
        assert!(backend.held.contains(&base_grab(123, 0)));
        assert!(!backend.held.iter().any(|grab| grab.keycode == 70));
    }

    /// Every key the shipped defaults bind, with a keycode per keysym.
    struct DefaultLookup(BTreeMap<u32, Vec<u8>>);

    impl DefaultLookup {
        fn new() -> Self {
            let keys = [
                "Super_L",
                "space",
                "Left",
                "Right",
                "Up",
                "Down",
                "F4",
                "Tab",
                "Print",
                "Escape",
                "d",
                "e",
                "t",
                "l",
                "XF86AudioRaiseVolume",
                "XF86AudioLowerVolume",
                "XF86AudioMute",
            ];
            let mut map = BTreeMap::new();
            for (index, name) in keys.iter().enumerate() {
                let keycode = u8::try_from(index + 8).unwrap();
                map.insert(keysym_for_name(name).unwrap(), vec![keycode]);
            }
            Self(map)
        }

        fn keycode(&self, name: &str) -> u8 {
            self.0[&keysym_for_name(name).unwrap()][0]
        }
    }

    impl KeycodeLookup for DefaultLookup {
        fn keycodes_for(&self, keysym: u32) -> Vec<u8> {
            self.0.get(&keysym).cloned().unwrap_or_default()
        }
    }

    /// The shipped show-desktop bindings.
    const SHOW_DESKTOP: &str = "ShowDesktop";
    const SHOW_DESKTOP_CTRL_ALT: &str = "ShowDesktopCtrlAlt";

    #[test]
    fn show_desktop_grabs_require_mod4_or_ctrl_alt_and_never_modifiers_zero() {
        let lookup = DefaultLookup::new();
        let d = lookup.keycode("d");
        let mut grabs = ShortcutGrabs::new();
        grabs
            .prepare(
                &desired(&[
                    (SHOW_DESKTOP, "Super+d"),
                    (SHOW_DESKTOP_CTRL_ALT, "Ctrl+Alt+d"),
                ]),
                &lookup,
            )
            .expect("both show-desktop bindings resolve");
        let mut backend = FakeBackend::default();
        grabs.commit(&mut backend).expect("grabs commit");
        for entry in grabs.active() {
            flamewm_api::diag_eprintln!("{entry:?}");
        }

        for entry in grabs
            .active()
            .iter()
            .filter(|entry| entry.action != ACTION_WINDOW_CLOSE)
        {
            assert_eq!(entry.grab.keycode, d, "both bindings grab the d key");
            let stripped = entry.grab.modifiers & !LOCK_BITS;
            let expected = match entry.action.as_str() {
                SHOW_DESKTOP => MOD_SUPER,
                SHOW_DESKTOP_CTRL_ALT => MOD_CONTROL | MOD_ALT,
                other => panic!("unexpected action {other}"),
            };
            assert_eq!(
                stripped, expected,
                "{} must grab with its own modifier chord, got {:#06x}",
                entry.action, stripped
            );
            assert_ne!(stripped, 0, "a letter grab must never carry modifiers 0");
        }

        // Plain `d` must never dispatch; the two chords must.
        assert_eq!(grabs.action_for_key(d, 0), None);
        assert_eq!(grabs.action_for_key(d, MOD_SUPER), Some(SHOW_DESKTOP));
        assert_eq!(
            grabs.action_for_key(d, MOD_CONTROL | MOD_ALT),
            Some(SHOW_DESKTOP_CTRL_ALT)
        );
        assert_eq!(
            grabs.action_for_key(d, MOD_SUPER | MOD_NUM_LOCK),
            Some(SHOW_DESKTOP),
            "NumLock must not break Super+d"
        );
    }

    #[test]
    fn bare_non_ascii_typing_key_is_never_grabbed() {
        let mut lookup = DefaultLookup::new();
        // eacute (Latin-1) and U+1F600 as a Unicode keysym: both produce characters when typed.
        lookup.0.insert(0xe9, vec![40]);
        lookup.0.insert(0x0100_0000 + 0x1f600, vec![41]);
        for binding in ["Keysym(0xe9)", "Keysym(0x101f600)"] {
            let chord = parse_binding(binding).expect("parses");
            assert!(is_bare_typing_chord(chord), "{binding}");
            assert!(
                resolve(SHOW_DESKTOP, chord, &lookup)
                    .expect("resolves to nothing")
                    .is_empty(),
                "{binding} must not be grabbed"
            );
        }
        // Control characters are not typing keys, so a bare one stays grabbable.
        let control_keysym = KeyChord {
            keysym: 0x0100_0000 + 0x09,
            modifiers: 0,
        };
        assert!(!is_bare_typing_chord(control_keysym));
        // With a command modifier an accented key is a real chord.
        let ctrl_eacute = parse_binding("Ctrl+Keysym(0xe9)").expect("parses");
        assert!(!is_bare_typing_chord(ctrl_eacute));
        let entries = resolve(SHOW_DESKTOP, ctrl_eacute, &lookup).expect("resolves");
        assert_eq!(entries.len(), 4, "one grab per lock variant");
        // Escape has no typing role and stays grabbable bare.
        let escape = parse_binding("Keysym(0xff1b)").expect("parses");
        assert!(!is_bare_typing_chord(escape));
        let escape_entries = resolve(SHOW_DESKTOP, escape, &lookup).expect("resolves");
        assert_ne!(escape_entries.len(), 0);
    }

    #[test]
    fn bare_letter_binding_never_becomes_a_modifierless_grab() {
        let lookup = DefaultLookup::new();
        let d = lookup.keycode("d");
        for binding in ["d", "D", "Shift+d"] {
            let chord = parse_binding(binding).expect("parses");
            assert!(is_bare_typing_chord(chord), "{binding}");
            assert!(
                resolve(SHOW_DESKTOP, chord, &lookup)
                    .expect("resolves to nothing")
                    .is_empty(),
                "{binding} must not be grabbed"
            );
        }
        // With a command modifier the same key is a real chord.
        for binding in ["Super+d", "Ctrl+Alt+d"] {
            let chord = parse_binding(binding).expect("parses");
            assert!(!is_bare_typing_chord(chord), "{binding}");
            let entries = resolve(SHOW_DESKTOP, chord, &lookup).expect("resolves");
            assert_eq!(entries.len(), 4, "one grab per lock variant");
            assert!(entries.iter().all(|entry| {
                entry.grab.keycode == d && entry.grab.modifiers & !LOCK_BITS == chord.modifiers
            }));
        }

        // A stale persisted binding cannot hijack typing or shadow the real chords.
        let mut grabs = ShortcutGrabs::new();
        let mut backend = FakeBackend::default();
        grabs
            .prepare(
                &desired(&[(SHOW_DESKTOP, "d"), (SHOW_DESKTOP_CTRL_ALT, "Ctrl+Alt+d")]),
                &lookup,
            )
            .expect("a bare typing key is dropped, the chord still resolves");
        grabs.commit(&mut backend).expect("grabs commit");
        assert_eq!(grabs.action_for_key(d, 0), None, "plain d types normally");
        assert_eq!(
            grabs.action_for_key(d, MOD_CONTROL | MOD_ALT),
            Some(SHOW_DESKTOP_CTRL_ALT)
        );
    }

    #[test]
    fn keyboard_table_maps_keysym_to_keycode_by_column() {
        let table = KeyboardTable::new(8, 2, vec![0xff1b, 0, 0x61, 0x41, 0xff51, 0]);
        assert_eq!(table.keycodes_for(0xff1b), vec![8]);
        assert_eq!(table.keycodes_for(0x41), vec![9]);
        assert_eq!(table.keycodes_for(0xff51), vec![10]);
        assert_eq!(table.keycodes_for(0x62), []);
    }

    #[test]
    fn shifted_level_keysym_grabs_with_shift_not_the_plain_key() {
        // AZERTY: keycode 10 types `&` unshifted and `1` on the Shift level.
        let table = KeyboardTable::new(8, 2, vec![0xff1b, 0, 0x61, 0x41, 0x26, 0x31]);
        assert_eq!(table.keycode_levels_for(0x31), vec![(10, MOD_SHIFT)]);
        assert_eq!(table.keycode_levels_for(0x26), vec![(10, 0)]);
        let action = "DesktopOne";
        let mut grabs = ShortcutGrabs::new();
        grabs
            .prepare(&desired(&[(action, "Super+1")]), &table)
            .expect("Super+1 resolves on the AZERTY row");
        let mut backend = FakeBackend::default();
        grabs.commit(&mut backend).expect("grabs commit");
        assert_eq!(
            grabs.action_for_key(10, MOD_SUPER),
            None,
            "plain & must not fire"
        );
        assert_eq!(
            grabs.action_for_key(10, MOD_SUPER | MOD_SHIFT),
            Some(action),
            "Super+Shift+& is the typed Super+1"
        );
        assert!(backend.held.contains(&Grab {
            keycode: 10,
            modifiers: MOD_SUPER | MOD_SHIFT,
            sync: false,
        }));
    }

    #[test]
    fn keypad_second_column_keeps_the_unshifted_grab() {
        // Keypad keys pick column 1 with NumLock, not Shift: KP_7 sits beside KP_Home on keycode 8.
        let table = KeyboardTable::new(8, 2, vec![0xff95, 0xffb7]);
        assert_eq!(table.keycode_levels_for(0xffb7), vec![(8, 0)]);
        assert_eq!(table.keycode_levels_for(0xff95), vec![(8, 0)]);
    }

    #[test]
    fn german_zero_and_equal_on_one_key_grab_with_different_shift_bits() {
        // German: keycode 19 types `0` unshifted and `=` on the Shift level.
        let table = KeyboardTable::new(19, 2, vec![0x30, 0x3d]);
        let mut grabs = ShortcutGrabs::new();
        grabs
            .prepare(
                &desired(&[("Zero", "Super+Alt+0"), ("ZoomIn", "Super+Alt+equal")]),
                &table,
            )
            .expect("both chords resolve on keycode 19");
        let mut backend = FakeBackend::default();
        grabs.commit(&mut backend).expect("grabs commit");
        assert_eq!(grabs.action_for_key(19, MOD_SUPER | MOD_ALT), Some("Zero"));
        assert_eq!(
            grabs.action_for_key(19, MOD_SUPER | MOD_ALT | MOD_SHIFT),
            Some("ZoomIn")
        );
    }

    #[test]
    fn xf86_audio_keysyms_resolve_to_xkb_values() {
        assert_eq!(keysym_for_name("XF86AudioLowerVolume"), Some(0x1008_ff11));
        assert_eq!(keysym_for_name("XF86AudioMute"), Some(0x1008_ff12));
        assert_eq!(keysym_for_name("XF86AudioRaiseVolume"), Some(0x1008_ff13));
        assert_eq!(keysym_for_name("XF86AudioMicMute"), Some(0x1008_ffb2));
        assert_eq!(keysym_for_name("xf86audiomute"), Some(0x1008_ff12));
    }

    #[test]
    fn xf86_audio_bindings_parse_as_bare_keys_without_modifiers() {
        assert_eq!(
            parse_binding("XF86AudioRaiseVolume").unwrap(),
            KeyChord {
                keysym: 0x1008_ff13,
                modifiers: 0,
            }
        );
        assert_eq!(
            parse_binding("XF86AudioMute").unwrap(),
            KeyChord {
                keysym: 0x1008_ff12,
                modifiers: 0,
            }
        );
    }
}
