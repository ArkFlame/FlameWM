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

/// hover_text10: tooltip and card text for a hovered task button, production
/// [`task_tooltip`] followed by [`card_text`].
#[cfg(test)]
mod bench_hover {
    use std::borrow::Cow;
    use std::hint::black_box;

    use super::*;

    mod harness {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/lib/bench.rs"
        ));
    }

    type Texts = (String, String);
    type Hover = fn(&str) -> Texts;
    type Cut = fn(&str, usize) -> String;

    const APP: &str = "Editor";

    fn chosen(title: &str) -> &str {
        let title = title.trim();
        if title.is_empty() {
            APP
        } else {
            title
        }
    }

    fn both(title: &str, cut: Cut) -> Texts {
        let tooltip = cut(chosen(title), TOOLTIP_MAX_CHARS);
        let card = cut(&tooltip, CARD_MAX_CHARS);
        (tooltip, card)
    }

    fn ellipsized(head: &str) -> String {
        let mut cut = String::with_capacity(head.len() + '\u{2026}'.len_utf8());
        cut.push_str(head);
        cut.push('\u{2026}');
        cut
    }

    fn current(title: &str) -> Texts {
        let tooltip = task_tooltip(Some(title), APP);
        let card = card_text(&tooltip);
        (tooltip, card)
    }

    fn cut_nth(text: &str, max: usize) -> String {
        match text.char_indices().nth(max) {
            None => text.to_owned(),
            Some(_) => {
                let end = text
                    .char_indices()
                    .nth(max - 1)
                    .map_or(text.len(), |(at, _)| at);
                ellipsized(&text[..end])
            }
        }
    }

    fn cut_single_pass(text: &str, max: usize) -> String {
        let mut indices = text.char_indices().skip(max - 1);
        match (indices.next(), indices.next()) {
            (Some((end, _)), Some(_)) => ellipsized(&text[..end]),
            _ => text.to_owned(),
        }
    }

    fn cut_len_shortcut(text: &str, max: usize) -> String {
        if text.len() <= max {
            text.to_owned()
        } else {
            cut_single_pass(text, max)
        }
    }

    fn cut_ascii_slice(text: &str, max: usize) -> String {
        if text.len() <= max {
            text.to_owned()
        } else if text.as_bytes()[..max].is_ascii() {
            ellipsized(&text[..max - 1])
        } else {
            cut_single_pass(text, max)
        }
    }

    fn cut_lead_bytes(text: &str, max: usize) -> String {
        let mut leads = text
            .bytes()
            .enumerate()
            .filter(|&(_, byte)| byte & 0xc0 != 0x80)
            .skip(max - 1);
        match (leads.next(), leads.next()) {
            (Some((end, _)), Some(_)) => ellipsized(&text[..end]),
            _ => text.to_owned(),
        }
    }

    fn cut_char_vec(text: &str, max: usize) -> String {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() <= max {
            return text.to_owned();
        }
        chars[..max - 1]
            .iter()
            .chain(std::iter::once(&'\u{2026}'))
            .collect()
    }

    fn cut_truncate_owned(text: &str, max: usize) -> String {
        let mut owned = text.to_owned();
        if owned.chars().nth(max).is_some() {
            let end = owned
                .char_indices()
                .nth(max - 1)
                .map_or(owned.len(), |(at, _)| at);
            owned.truncate(end);
            owned.push('\u{2026}');
        }
        owned
    }

    fn cut_format(text: &str, max: usize) -> String {
        if text.chars().count() <= max {
            text.to_owned()
        } else {
            let head: String = text.chars().take(max - 1).collect();
            format!("{head}\u{2026}")
        }
    }

    fn cut_cow(text: &str, max: usize) -> Cow<'_, str> {
        let mut indices = text.char_indices().skip(max - 1);
        match (indices.next(), indices.next()) {
            (Some((end, _)), Some(_)) => Cow::Owned(ellipsized(&text[..end])),
            _ => Cow::Borrowed(text),
        }
    }

    fn nth(title: &str) -> Texts {
        both(title, cut_nth)
    }

    fn single_pass(title: &str) -> Texts {
        both(title, cut_single_pass)
    }

    fn len_shortcut(title: &str) -> Texts {
        both(title, cut_len_shortcut)
    }

    fn ascii_slice(title: &str) -> Texts {
        both(title, cut_ascii_slice)
    }

    fn lead_bytes(title: &str) -> Texts {
        both(title, cut_lead_bytes)
    }

    fn char_vec(title: &str) -> Texts {
        both(title, cut_char_vec)
    }

    fn truncate_owned(title: &str) -> Texts {
        both(title, cut_truncate_owned)
    }

    fn formatted(title: &str) -> Texts {
        both(title, cut_format)
    }

    fn cow_stages(title: &str) -> Texts {
        let tooltip = cut_cow(chosen(title), TOOLTIP_MAX_CHARS);
        let card = cut_cow(&tooltip, CARD_MAX_CHARS).into_owned();
        (tooltip.into_owned(), card)
    }

    /// Cuts the card from the untouched title: it is shorter than the tooltip limit.
    fn card_from_source(title: &str) -> Texts {
        let text = chosen(title);
        (
            cut_single_pass(text, TOOLTIP_MAX_CHARS),
            cut_single_pass(text, CARD_MAX_CHARS),
        )
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_hover_text_variants() {
        let variants: [(&str, Hover); 11] = [
            ("current", current),
            ("char_indices_nth", nth),
            ("single_pass", single_pass),
            ("len_shortcut", len_shortcut),
            ("ascii_slice", ascii_slice),
            ("lead_byte_scan", lead_bytes),
            ("char_vec", char_vec),
            ("truncate_owned", truncate_owned),
            ("format", formatted),
            ("cow_stages", cow_stages),
            ("card_from_source", card_from_source),
        ];
        let titles = [
            "   ".to_owned(),
            "Short title".to_owned(),
            "a".repeat(CARD_MAX_CHARS),
            "A fairly long document title - Editor Window".to_owned(),
            "éß漢字 title ".repeat(8),
            "long ascii page title ".repeat(20),
            "漢".repeat(400),
        ];
        for (scale, title) in titles.iter().enumerate() {
            let expected = current(title);
            for (name, hover) in variants {
                assert_eq!(hover(title), expected, "{name}");
                harness::bench("hover_text10", name, scale, || {
                    black_box(hover(black_box(title)));
                });
            }
        }
    }
}
