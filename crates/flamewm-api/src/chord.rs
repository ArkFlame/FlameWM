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

#[cfg(test)]
mod tests {
    use super::chord_tokens;

    fn tokens(raw: &str) -> Vec<&str> {
        chord_tokens(raw).collect()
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
