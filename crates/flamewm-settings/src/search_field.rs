//! Typed-key editing shared by the single-line search fields: the sidebar search and the font picker filter.

/// Applies typed text to a search query. Printable characters append, backspace deletes, Escape clears the
/// query and leaves the field, and Enter leaves the field with the query kept. Returns true when Enter was typed,
/// so the caller can act on the query; the rest of this text is then not applied.
pub(crate) fn apply_search_keys(query: &mut String, focused: &mut bool, text: &str) -> bool {
    for ch in text.chars() {
        match ch {
            '\u{1b}' => {
                query.clear();
                *focused = false;
            }
            '\n' | '\r' => {
                *focused = false;
                return true;
            }
            '\u{8}' => {
                query.pop();
            }
            ch if !ch.is_control() => query.push(ch),
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::apply_search_keys;

    #[test]
    fn printable_text_appends_and_backspace_deletes() {
        let mut query = String::new();
        let mut focused = true;
        assert!(!apply_search_keys(&mut query, &mut focused, "dis"));
        assert!(!apply_search_keys(&mut query, &mut focused, "\u{8}p"));
        assert_eq!(query, "dip");
        assert!(focused);
    }

    #[test]
    fn escape_clears_the_query_and_leaves_the_field() {
        let mut query = "disp".to_owned();
        let mut focused = true;
        assert!(!apply_search_keys(&mut query, &mut focused, "\u{1b}"));
        assert!(query.is_empty());
        assert!(!focused);
    }

    #[test]
    fn enter_leaves_the_field_keeps_the_query_and_reports_it() {
        let mut query = "disp".to_owned();
        let mut focused = true;
        assert!(apply_search_keys(&mut query, &mut focused, "\n"));
        assert_eq!(query, "disp");
        assert!(!focused);
    }

    #[test]
    fn control_characters_are_ignored() {
        let mut query = String::new();
        let mut focused = true;
        assert!(!apply_search_keys(&mut query, &mut focused, "\u{7}a\t"));
        assert_eq!(query, "a");
    }
}
