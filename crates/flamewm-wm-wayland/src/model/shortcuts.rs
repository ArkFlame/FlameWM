use std::collections::HashMap;

use flamewm_api::chord::chord_tokens;

use super::*;

/// Modifier state for chord matching.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

/// A parsed binding such as `Ctrl+Super+Left`. `key` is the lowercase keysym name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    pub mods: Mods,
    pub key: String,
}

/// Whether a chord on `key` may fire with `mods`. A single printable character always needs
/// Ctrl, Alt or Super (Shift alone is not enough: `Shift+d` is how you type `D`), and an empty
/// key never matches anything.
pub(super) fn chord_can_fire(mods: Mods, key: &str) -> bool {
    // `plus` is the keysym name of `+`, which the binding form spells as one character.
    let typing = key == "plus" || flamewm_platform::shortcuts::is_typing_key(key);
    // Binding a printable key without a command modifier would fire while the user types.
    !key.is_empty() && (!typing || mods.ctrl || mods.alt || mods.logo)
}

/// Parses a normalized binding from `flamewm_platform::shortcuts`. The `+` key is kept, as the
/// token `+`, and maps to the `plus` keysym name that key events carry.
pub fn parse_chord(raw: &str) -> Option<Chord> {
    let mut mods = Mods::default();
    let mut key = None;
    for part in chord_tokens(raw) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            "super" | "logo" | "win" | "meta" => mods.logo = true,
            "+" => key = Some("plus".to_owned()),
            other => key = Some(other.to_owned()),
        }
    }
    key.map(|key| Chord { mods, key })
}

/// Action lookup built from the shared shortcut bindings (action name -> chord).
///
/// Indexed by modifier set, then by lowercase key name, so one key event costs two hash lookups
/// instead of a scan over every binding. Where two actions share a chord, the action that comes
/// first in registry (alphabetical) order wins, as the former linear scan did.
#[derive(Debug, Default)]
pub struct Shortcuts {
    by_mods: HashMap<Mods, HashMap<String, String>>,
    /// Lowercase keysym names keyed by keysym code. A keysym's name never changes, so each one is
    /// formatted once instead of on every key press (see [`Shortcuts::intern_name`]).
    names: HashMap<u32, String>,
}

impl Shortcuts {
    /// Caches the lowercase name of keysym `code`, formatting it with `name` only on first use.
    pub fn intern_name(&mut self, code: u32, name: impl FnOnce() -> String) {
        self.names.entry(code).or_insert_with(|| {
            let mut name = name();
            name.make_ascii_lowercase();
            name
        });
    }

    /// Cached lowercase name of keysym `code`; empty when it was never interned.
    pub fn name(&self, code: u32) -> &str {
        self.names.get(&code).map_or("", String::as_str)
    }

    pub fn from_bindings(bindings: &BTreeMap<String, KeyBinding>) -> Self {
        Self::from_chords(bindings.iter().filter_map(|(action, binding)| {
            let chord = parse_chord(binding.0.as_deref()?)?;
            Some((action.clone(), chord))
        }))
    }

    /// Builds the index from `(action, chord)` pairs in priority order (first pair wins a clash).
    fn from_chords(chords: impl IntoIterator<Item = (String, Chord)>) -> Self {
        let mut by_mods: HashMap<Mods, HashMap<String, String>> = HashMap::new();
        for (action, chord) in chords {
            // A chord that could fire on ordinary typing never enters the table.
            if !chord_can_fire(chord.mods, &chord.key) {
                continue;
            }
            match by_mods.entry(chord.mods).or_default().entry(chord.key) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(action);
                }
                std::collections::hash_map::Entry::Occupied(kept) => {
                    tracing::warn!(
                        kept = kept.get().as_str(),
                        dropped = action.as_str(),
                        key = kept.key().as_str(),
                        "shortcut chord is bound to two actions; the dropped one never fires"
                    );
                }
            }
        }
        Self {
            by_mods,
            names: HashMap::new(),
        }
    }

    /// Action for an exact modifier+key match; `key` is the keysym name (any case).
    ///
    /// Caps Lock and Num Lock are not part of [`Mods`], so they never affect the match. A chord
    /// on a single printable key also needs Ctrl, Alt or Super, so a stray `d` binding left in a
    /// registry can never fire while the user types.
    pub fn action_for(&self, mods: Mods, key: &str) -> Option<&str> {
        if !chord_can_fire(mods, key) {
            return None;
        }
        let bound = self.by_mods.get(&mods).and_then(|keys| {
            // Keys are stored lowercase; the lowercase copy is only made for a mixed-case query.
            let found = if key.bytes().any(|byte| byte.is_ascii_uppercase()) {
                keys.get(&key.to_ascii_lowercase())
            } else {
                keys.get(key)
            };
            found.map(String::as_str)
        });
        // Alt+F4 closes the active window on every desktop; it stays in force unless the user
        // bound that chord to another action.
        bound.or_else(|| {
            let alt_only = mods
                == Mods {
                    alt: true,
                    ..Mods::default()
                };
            (alt_only && key.eq_ignore_ascii_case("f4"))
                .then_some(flamewm_api::shortcuts::ACTION_WINDOW_CLOSE)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(raw: &str) -> Chord {
        parse_chord(raw).expect("test chord parses")
    }

    #[test]
    fn lookup_matches_exact_modifiers_and_any_key_case() {
        let shortcuts = Shortcuts::from_chords([("a".to_owned(), chord("Ctrl+Super+Left"))]);
        let ctrl_super = Mods {
            ctrl: true,
            logo: true,
            ..Mods::default()
        };
        assert_eq!(shortcuts.action_for(ctrl_super, "left"), Some("a"));
        assert_eq!(shortcuts.action_for(ctrl_super, "Left"), Some("a"));
        // A subset of the bound modifiers is a different chord.
        let ctrl_only = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(shortcuts.action_for(ctrl_only, "left"), None);
    }

    #[test]
    fn first_action_in_registry_order_wins_a_shared_chord() {
        let shortcuts = Shortcuts::from_chords([
            ("alpha".to_owned(), chord("Ctrl+x")),
            ("beta".to_owned(), chord("Ctrl+x")),
        ]);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(shortcuts.action_for(ctrl, "x"), Some("alpha"));
    }

    #[test]
    fn alt_f4_closes_the_window_when_nothing_is_bound() {
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        assert_eq!(
            Shortcuts::default().action_for(alt, "F4"),
            Some(flamewm_api::shortcuts::ACTION_WINDOW_CLOSE)
        );
    }

    #[test]
    fn a_typing_key_without_a_command_modifier_never_fires() {
        let shortcuts = Shortcuts::from_chords([("typing".to_owned(), chord("d"))]);
        assert_eq!(shortcuts.action_for(Mods::default(), "d"), None);
    }

    #[test]
    fn plus_key_binding_parses_to_the_plus_keysym_and_fires() {
        let zoom_in = chord("Ctrl++");
        assert_eq!(zoom_in.key, "plus");
        assert!(zoom_in.mods.ctrl);
        let shortcuts = Shortcuts::from_chords([("zoom-in".to_owned(), zoom_in)]);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(shortcuts.action_for(ctrl, "plus"), Some("zoom-in"));
        assert_eq!(shortcuts.action_for(ctrl, "minus"), None);
    }

    #[test]
    fn bare_plus_never_fires_while_typing() {
        assert_eq!(chord("+").key, "plus");
        let shortcuts = Shortcuts::from_chords([("typing".to_owned(), chord("+"))]);
        assert_eq!(shortcuts.action_for(Mods::default(), "plus"), None);
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        assert_eq!(
            shortcuts.action_for(shift, "plus"),
            None,
            "Shift alone types +"
        );
    }
}
