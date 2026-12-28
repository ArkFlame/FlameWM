//! Keyboard layout indicator: the tray label for the active layout and the step a click takes.
//!
//! The layout list (`layout[:variant]` entries) and the active index come from the WM. This module
//! only turns them into the label and the next index, so it stays free of compositor state.

/// Upper-case tray label for one layout entry. An entry is `layout[:variant]`, so only the layout
/// part is shown: `de:nodeadkeys` gives `DE`.
#[must_use]
pub fn layout_label(entry: &str) -> String {
    entry
        .split_once(':')
        .map_or(entry, |(layout, _)| layout)
        .trim()
        .to_ascii_uppercase()
}

/// Tray label for the active layout. `None` while fewer than two layouts are set, so the indicator
/// stays hidden for a single layout, and `None` for an index outside the list.
#[must_use]
pub fn indicator_label(layouts: &[String], active: usize) -> Option<String> {
    if layouts.len() < 2 {
        return None;
    }
    layouts.get(active).map(|entry| layout_label(entry))
}

/// Index a click switches to: the next layout, wrapping to the first. Returns 0 for an empty list.
#[must_use]
pub fn next_index(active: usize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        // `active % len` keeps the sum small, so an out-of-range index cannot overflow.
        (active % len + 1) % len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layouts(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn label_is_the_upper_case_layout_part() {
        assert_eq!(layout_label("us"), "US");
        assert_eq!(layout_label("de:nodeadkeys"), "DE");
        assert_eq!(layout_label(" fr "), "FR");
    }

    #[test]
    fn indicator_is_hidden_until_two_layouts_are_set() {
        assert_eq!(indicator_label(&layouts(&[]), 0), None);
        assert_eq!(indicator_label(&layouts(&["fr"]), 0), None);
        assert_eq!(
            indicator_label(&layouts(&["us", "de"]), 0).as_deref(),
            Some("US")
        );
        assert_eq!(
            indicator_label(&layouts(&["us", "de"]), 1).as_deref(),
            Some("DE")
        );
    }

    #[test]
    fn out_of_range_active_index_has_no_label() {
        assert_eq!(indicator_label(&layouts(&["us", "de"]), 2), None);
    }

    #[test]
    fn next_index_cycles_through_the_list() {
        assert_eq!(next_index(0, 2), 1);
        assert_eq!(next_index(1, 2), 0);
        assert_eq!(next_index(0, 3), 1);
        assert_eq!(next_index(2, 3), 0);
    }

    #[test]
    fn next_index_handles_empty_and_out_of_range_inputs() {
        assert_eq!(next_index(0, 0), 0);
        assert_eq!(next_index(5, 0), 0);
        // usize::MAX is odd, so with two layouts it is index 1 and the next is 0.
        assert_eq!(next_index(usize::MAX, 2), 0);
    }
}
