//! Tokenizer for `+`-joined key chords such as `Ctrl+Shift+Left`.
//!
//! A `+` is also a key: `Ctrl++` binds Ctrl with the plus key, and a bare `+` is the plus key.
//! Splitting on every `+` loses that key, so chords are read with [`chord_tokens`] instead.

/// The tokens of a chord, in order. Whitespace around a token is dropped. A `+` in key position is
/// the token itself, and a trailing separator such as the one in `Ctrl+` yields nothing extra.
///
/// Every token is non-empty.
pub fn chord_tokens(raw: &str) -> impl Iterator<Item = &str> {
    ChordTokens {
        rest: raw,
        after_separator: true,
    }
}

struct ChordTokens<'a> {
    rest: &'a str,
    /// True at the start and after a separator, where a `+` is a key rather than a separator.
    after_separator: bool,
}

impl<'a> Iterator for ChordTokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let rest = self.rest.trim_start();
        if rest.is_empty() {
            self.rest = rest;
            return None;
        }
        // Every token is non-empty: a key-position `+` is the token itself, and any other
        // token starts with a byte that is neither whitespace nor `+`.
        let (token, tail) = if self.after_separator && rest.starts_with('+') {
            ("+", &rest[1..])
        } else {
            let end = rest.find('+').unwrap_or(rest.len());
            (rest[..end].trim_end(), &rest[end..])
        };
        let tail = tail.trim_start();
        if let Some(after) = tail.strip_prefix('+') {
            self.rest = after;
            self.after_separator = true;
        } else {
            self.rest = tail;
            self.after_separator = false;
        }
        Some(token)
    }
}

/// The chord's tokens joined back with `+`, spelling kept. A `+` key takes no separator after it, so
/// `Ctrl++Alt` stays `Ctrl++Alt` rather than gaining a third `+`.
#[must_use]
pub fn join_chord(raw: &str) -> String {
    let mut joined = String::with_capacity(raw.len());
    let mut after_plus_key = false;
    for token in chord_tokens(raw) {
        if !joined.is_empty() && !after_plus_key {
            joined.push('+');
        }
        joined.push_str(token);
        after_plus_key = token == "+";
    }
    joined
}

/// Modifier names in canonical order: `Ctrl`, `Alt`, `Shift`, `Super`. The index is the bit position
/// used by [`canonical_chord`].
static CANONICAL_MODIFIERS: [&str; 4] = ["Ctrl", "Alt", "Shift", "Super"];

/// Index into [`CANONICAL_MODIFIERS`] for a modifier alias, `None` for any other token.
fn canonical_modifier_index(token: &str) -> Option<usize> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(0),
        "alt" => Some(1),
        "shift" => Some(2),
        "super" | "logo" | "win" | "meta" => Some(3),
        _ => None,
    }
}

/// The canonical spelling of a chord: modifier aliases become `Ctrl`, `Alt`, `Shift`, `Super`, in
/// that order, followed by the key as typed. Spellings that bind the same chord (`Super+Shift+Left`,
/// `Shift+Super+Left`, `Control+Left`, `Ctrl+Left`) canonicalize to one string. A chord with more
/// than one non-modifier token is joined as written, so it is never silently reshaped.
#[must_use]
pub fn canonical_chord(raw: &str) -> String {
    let mut modifiers = 0u8;
    let mut key = None;
    for token in chord_tokens(raw) {
        match canonical_modifier_index(token) {
            Some(index) => modifiers |= 1u8 << index,
            None if key.is_none() => key = Some(token),
            None => return join_chord(raw),
        }
    }
    let present = CANONICAL_MODIFIERS
        .iter()
        .enumerate()
        .filter(|&(index, _)| modifiers & (1u8 << index) != 0)
        .map(|(_, name)| *name);
    let mut canonical = String::with_capacity(raw.len());
    for part in present.chain(key) {
        if !canonical.is_empty() {
            canonical.push('+');
        }
        canonical.push_str(part);
    }
    canonical
}

#[cfg(test)]
mod tests {
    use super::{chord_tokens, join_chord};

    fn tokens(raw: &str) -> Vec<&str> {
        chord_tokens(raw).collect()
    }

    #[test]
    fn join_keeps_the_plus_key_spelling_and_is_idempotent() {
        assert_eq!(join_chord("Ctrl++Alt"), "Ctrl++Alt");
        assert_eq!(join_chord("Ctrl + +"), "Ctrl++");
        assert_eq!(join_chord("Super+Shift++"), "Super+Shift++");
        assert_eq!(join_chord("+"), "+");
        assert_eq!(join_chord("  Ctrl + Shift  "), "Ctrl+Shift");
        assert_eq!(join_chord("Ctrl+"), "Ctrl");
        for raw in ["Ctrl++Alt", "Ctrl+ + d", "a+b+c"] {
            assert_eq!(join_chord(&join_chord(raw)), join_chord(raw));
        }
    }
    #[test]
    fn plain_chords_split_on_separators() {
        assert_eq!(tokens("Ctrl+Shift+Left"), ["Ctrl", "Shift", "Left"]);
        assert_eq!(tokens("Super"), ["Super"]);
        assert_eq!(tokens(" Ctrl + d "), ["Ctrl", "d"]);
    }

    #[test]
    fn plus_key_is_kept_in_key_position() {
        assert_eq!(tokens("+"), ["+"]);
        assert_eq!(tokens("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(tokens("Super+Shift++"), ["Super", "Shift", "+"]);
        assert_eq!(tokens("Ctrl+ + d"), ["Ctrl", "+", "d"]);
    }

    #[test]
    fn empty_input_has_no_tokens() {
        assert_eq!(tokens(""), [] as [&str; 0]);
        assert_eq!(tokens("   "), [] as [&str; 0]);
    }
}
