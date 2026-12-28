//! Hover text for a task button: the full window title, falling back to the application name.

/// Longest tooltip, in characters. Longer titles are cut and end with an ellipsis.
pub const TOOLTIP_MAX_CHARS: usize = 160;

/// Longest text on the tooltip card, in characters. The card is a fixed width, so it shows less
/// than the full tooltip; the rest stays in the button's `title`.
pub const CARD_MAX_CHARS: usize = 36;

/// Tooltip text for one task button. The trimmed window title comes first; the application
/// name stands in when there is no window or the window has no usable title.
#[must_use]
pub fn task_tooltip(window_title: Option<&str>, app_name: &str) -> String {
    let text = window_title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or(app_name);
    cut_chars(text, TOOLTIP_MAX_CHARS)
}

/// Text the tooltip card shows for a tooltip: the same text, cut to the card's width.
#[must_use]
pub fn card_text(tooltip: &str) -> String {
    cut_chars(tooltip, CARD_MAX_CHARS)
}

/// `text` unchanged when it has at most `max` characters; otherwise its first `max - 1`
/// characters and an ellipsis, so the result has exactly `max` characters.
fn cut_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('\u{2026}');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_title_wins_over_app_name() {
        assert_eq!(
            task_tooltip(Some("notes.txt - Editor"), "Editor"),
            "notes.txt - Editor"
        );
    }

    #[test]
    fn blank_or_missing_title_falls_back_to_app_name() {
        assert_eq!(task_tooltip(None, "Editor"), "Editor");
        assert_eq!(task_tooltip(Some("   "), "Editor"), "Editor");
        assert_eq!(task_tooltip(Some(""), "Editor"), "Editor");
    }

    #[test]
    fn title_is_trimmed() {
        assert_eq!(task_tooltip(Some("  Inbox  "), "Mail"), "Inbox");
    }

    #[test]
    fn long_titles_are_cut_on_a_char_boundary() {
        let title: String = "é".repeat(TOOLTIP_MAX_CHARS + 20);
        let tooltip = task_tooltip(Some(&title), "App");
        assert_eq!(tooltip.chars().count(), TOOLTIP_MAX_CHARS);
        assert!(tooltip.ends_with('\u{2026}'));
    }

    #[test]
    fn card_text_keeps_short_tooltips_whole() {
        assert_eq!(card_text("Inbox - Mail"), "Inbox - Mail");
        let edge: String = "x".repeat(CARD_MAX_CHARS);
        assert_eq!(card_text(&edge), edge);
    }

    #[test]
    fn card_text_cuts_to_card_width_with_an_ellipsis() {
        let long: String = "ab".repeat(CARD_MAX_CHARS);
        let card = card_text(&long);
        assert_eq!(card.chars().count(), CARD_MAX_CHARS);
        assert!(card.ends_with('\u{2026}'));
        assert!(card.starts_with("abab"));
    }

    #[test]
    fn card_text_cuts_multibyte_titles_on_char_boundaries() {
        let title: String = "日".repeat(CARD_MAX_CHARS + 1);
        let card = card_text(&title);
        assert_eq!(card.chars().count(), CARD_MAX_CHARS);
        assert!(card.ends_with('\u{2026}'));
    }
}
