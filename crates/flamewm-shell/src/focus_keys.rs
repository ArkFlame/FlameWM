//! Tab walk over a list of focus stops, shared by the media card and the notification centre.
//! Tab moves focus forward and Shift+Tab backward, wrapping over the stops. Precedent: WAI-ARIA
//! APG dialog (focus stays inside the popup and Tab cycles) and the KDE Plasma tray popup (Tab
//! walks its focusable controls).

/// Focus after a typed Tab; `None` when the key is not Tab or there are no stops.
#[must_use]
pub fn tab_focus_after(payload: &str, focus: Option<usize>, stops: usize) -> Option<usize> {
    if stops == 0 {
        return None;
    }
    let (modifiers, key) = crate::launcher::parse_typed_key(payload)?;
    // With Shift held, X reports the key as ISO_Left_Tab: that is Shift+Tab, so it walks backward.
    if key != "Tab" && key != "ISO_Left_Tab" {
        return None;
    }
    let backward = key == "ISO_Left_Tab"
        || flamewm_api::chord::chord_tokens(modifiers).any(|modifier| modifier == "Shift");
    Some(match (focus, backward) {
        (None, false) => 0,
        (None, true) => stops - 1,
        (Some(index), true) => (index + stops - 1) % stops,
        (Some(index), false) => (index + 1) % stops,
    })
}

/// Focus after a typed navigation key over a vertical list of `count` rows. Up/Down clamp at the
/// ends; Home/End select the first/last row. `None` for other keys or an empty list.
#[must_use]
pub fn list_focus_after(payload: &str, focus: Option<usize>, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let (_, key) = crate::launcher::parse_typed_key(payload)?;
    let last = count - 1;
    Some(match (key, focus) {
        // A stale focus past the end (rows removed) is clamped first so Up lands inside the list.
        ("Up", Some(index)) => index.min(last).saturating_sub(1),
        ("Down", Some(index)) => (index + 1).min(last),
        ("Up" | "Down", None) => 0,
        ("Home", _) => 0,
        ("End", _) => last,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(modifiers: &str, name: &str) -> String {
        format!("{modifiers}\u{1f}{name}\u{1f}")
    }

    // OBSERVABLE: with Shift held X reports ISO_Left_Tab, which must walk backward like Shift+Tab.
    // MUTATION: matching only "Tab" drops the keyboard's Shift+Tab, the bug this guards.
    #[test]
    fn shift_tab_arrives_as_iso_left_tab_and_walks_backward() {
        assert_eq!(
            tab_focus_after(&key("Shift", "ISO_Left_Tab"), None, 3),
            Some(2)
        );
        assert_eq!(
            tab_focus_after(&key("Shift", "ISO_Left_Tab"), Some(2), 3),
            Some(1)
        );
        assert_eq!(tab_focus_after(&key("", "ISO_Left_Tab"), None, 3), Some(2));
        assert_eq!(tab_focus_after(&key("Shift", "Down"), None, 3), None);
    }

    // OBSERVABLE: a lone stop consumes Tab and Shift+Tab and keeps focus on itself (`Some(0)`, not
    // `None`), so the key does not fall through to the surface beneath; a stale focus stays in range.
    // MUTATION: returning `None` for one stop lets Tab leak out of the popup; a zero-stop modulo panics.
    #[test]
    fn a_lone_stop_consumes_tab_and_stays_on_itself() {
        assert_eq!(tab_focus_after(&key("", "Tab"), None, 1), Some(0));
        assert_eq!(tab_focus_after(&key("", "Tab"), Some(0), 1), Some(0));
        assert_eq!(tab_focus_after(&key("Shift", "Tab"), Some(0), 1), Some(0));
        assert_eq!(tab_focus_after(&key("", "ISO_Left_Tab"), None, 1), Some(0));
        assert_eq!(tab_focus_after(&key("", "Tab"), Some(7), 1), Some(0));
        assert_eq!(tab_focus_after(&key("", "Tab"), Some(0), 0), None);
    }

    // OBSERVABLE: Up and Down step one row and clamp at both ends; Tab is not a list key.
    #[test]
    fn up_and_down_walk_a_list_and_clamp_without_wrapping() {
        assert_eq!(list_focus_after(&key("", "Down"), None, 3), Some(0));
        assert_eq!(list_focus_after(&key("", "Down"), Some(1), 3), Some(2));
        assert_eq!(list_focus_after(&key("", "Down"), Some(2), 3), Some(2));
        assert_eq!(list_focus_after(&key("", "Up"), Some(0), 3), Some(0));
        assert_eq!(list_focus_after(&key("", "Up"), Some(2), 3), Some(1));
        assert_eq!(list_focus_after(&key("", "Tab"), Some(0), 3), None);
        assert_eq!(list_focus_after(&key("", "Down"), None, 0), None);
    }

    // OBSERVABLE: a stale focus past the end (rows removed) must land on a valid row on Up.
    #[test]
    fn stale_focus_past_the_end_stays_in_range() {
        assert_eq!(list_focus_after(&key("", "Up"), Some(5), 3), Some(1));
        assert_eq!(list_focus_after(&key("", "Up"), Some(3), 3), Some(1));
        assert_eq!(list_focus_after(&key("", "Down"), Some(5), 3), Some(2));
    }
}
