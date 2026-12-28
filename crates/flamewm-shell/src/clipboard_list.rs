//! Pure state for the clipboard history popup: the listed entries, the search query, the selected
//! row, the visible window and the two-step "Clear all" confirmation. Entries arrive from the control
//! bus as ids and single-line previews only, so the search matches previews, not the full text.

use std::ops::Range;

use flamewm_api::clipboard::ClipboardHistoryEntry;
use flamewm_ui_x11::UiDocumentAccess;

use crate::launcher::LAUNCHER_QUERY_MAX_CHARS;

/// Rows in the popup, matching `ui/shell/clipboard.html`.
pub const CLIPBOARD_ROWS: usize = 8;
/// Row pitch, matching `.launcher-row` and `.launcher-highlight` (`height:40px`) in
/// `ui/shell/flamewm.css`; the clipboard list reuses the Launcher's row styling.
const CLIPBOARD_ROW_HEIGHT: i32 = 40;
const TITLE: &str = "Clipboard history";
/// Fixed node ids per visible slot; `project` reuses these instead of formatting ids per row
/// on every projection.
const ROW_IDS: [&str; CLIPBOARD_ROWS] = [
    "clipboard-row-1",
    "clipboard-row-2",
    "clipboard-row-3",
    "clipboard-row-4",
    "clipboard-row-5",
    "clipboard-row-6",
    "clipboard-row-7",
    "clipboard-row-8",
];
const LABEL_IDS: [&str; CLIPBOARD_ROWS] = [
    "clipboard-row-1-label",
    "clipboard-row-2-label",
    "clipboard-row-3-label",
    "clipboard-row-4-label",
    "clipboard-row-5-label",
    "clipboard-row-6-label",
    "clipboard-row-7-label",
    "clipboard-row-8-label",
];

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClipboardList {
    /// Every listed entry, newest first, as the control bus delivered it.
    entries: Vec<ClipboardHistoryEntry>,
    /// Typed search text; empty shows every entry.
    query: String,
    /// Indices into `entries` that match `query`, in list order.
    shown: Vec<usize>,
    /// Selected row, an index into `shown`.
    selected: usize,
    /// First visible row, an index into `shown`.
    first: usize,
    /// Set by the first press of "Clear all"; a second press confirms.
    clear_armed: bool,
}

impl ClipboardList {
    /// Replaces the listed entries (newest first) and selects the first row.
    pub fn replace(&mut self, entries: Vec<ClipboardHistoryEntry>) {
        // A re-delivered unchanged list (the open-time query can land after the user has
        // navigated, and captures can drain in batches) keeps the current row instead of
        // snapping selection back to the first entry. Bounded by the core's 20 entries.
        if entries == self.entries {
            return;
        }
        self.entries = entries;
        // A changed list invalidates a pending "Clear all" confirmation, as a removal does.
        self.clear_armed = false;
        self.refilter();
        self.selected = 0;
        self.first = 0;
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.shown.len()
    }

    /// Selected row for keyboard focus; `None` when no entry is shown.
    #[must_use]
    pub fn focus(&self) -> Option<usize> {
        (!self.shown.is_empty()).then_some(self.selected)
    }

    /// Selects `index`, clamped to the last shown row, and keeps it inside the visible window.
    pub fn select(&mut self, index: usize) {
        if self.shown.is_empty() {
            return;
        }
        self.selected = index.min(self.shown.len() - 1);
        if self.selected < self.first {
            self.first = self.selected;
        } else if self.selected >= self.first + CLIPBOARD_ROWS {
            self.first = self.selected + 1 - CLIPBOARD_ROWS;
        }
    }

    /// Moves the selection one window down or up (`Page_Down` / `Page_Up`), clamped to the list.
    pub fn page(&mut self, down: bool) {
        let Some(focus) = self.focus() else {
            return;
        };
        let target = if down {
            focus.saturating_add(CLIPBOARD_ROWS)
        } else {
            focus.saturating_sub(CLIPBOARD_ROWS)
        };
        self.select(target);
    }

    #[must_use]
    pub fn selected_id(&self) -> Option<u64> {
        self.shown
            .get(self.selected)
            .and_then(|&index| self.entries.get(index))
            .map(|entry| entry.id)
    }

    #[must_use]
    pub fn window(&self) -> Range<usize> {
        self.first..(self.first + CLIPBOARD_ROWS).min(self.shown.len())
    }

    /// The typed search text.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Appends typed text to the search. Control characters are dropped and the query stops at the
    /// launcher's bound, so a pasted megabyte cannot grow what every keystroke re-filters. Returns
    /// false when nothing was appended.
    pub fn type_text(&mut self, typed: &str) -> bool {
        let room = LAUNCHER_QUERY_MAX_CHARS.saturating_sub(self.query.chars().count());
        let before = self.query.len();
        self.query
            .extend(typed.chars().filter(|c| !c.is_control()).take(room));
        if self.query.len() == before {
            return false;
        }
        self.query_changed();
        true
    }

    /// Deletes the last search character. Returns false when the search is already empty.
    pub fn backspace(&mut self) -> bool {
        if self.query.pop().is_none() {
            return false;
        }
        self.query_changed();
        true
    }

    /// Empties the search, so every entry shows again. Returns false when the search was empty.
    pub fn clear_query(&mut self) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.query_changed();
        true
    }

    /// Drops the listed entry `id` after the shell removed it on the bus. The selection keeps its row
    /// position, so the entry below moves up under it. Returns false when `id` is not listed.
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(index) = self.entries.iter().position(|entry| entry.id == id) else {
            return false;
        };
        self.entries.remove(index);
        // A pending "Clear all" confirmation covered the list the user saw; a removal changes it.
        self.clear_armed = false;
        let row = self.selected;
        self.refilter();
        self.first = self.first.min(self.shown.len().saturating_sub(1));
        self.selected = row;
        self.select(row);
        if self.shown.is_empty() {
            self.selected = 0;
            self.first = 0;
        }
        true
    }

    /// One press of the "Clear all" button. The first press arms the confirmation and returns false;
    /// a second press while armed returns true, and the caller clears the history. Nothing is armed
    /// when there is nothing to clear.
    pub fn press_clear(&mut self) -> bool {
        if self.entries.is_empty() {
            self.clear_armed = false;
            return false;
        }
        if self.clear_armed {
            self.clear_armed = false;
            return true;
        }
        self.clear_armed = true;
        false
    }

    #[must_use]
    pub fn clear_armed(&self) -> bool {
        self.clear_armed
    }

    /// Cancels a pending "Clear all" confirmation without clearing anything.
    pub fn disarm_clear(&mut self) {
        self.clear_armed = false;
    }

    /// Forgets every listed entry and the search. Call once a confirmed clear has been sent.
    pub fn clear_all(&mut self) {
        self.entries.clear();
        self.query.clear();
        self.refilter();
        self.selected = 0;
        self.first = 0;
        self.clear_armed = false;
    }

    /// Recomputes `shown` for the current query: a case-insensitive substring test on the preview.
    /// An empty query shows every entry.
    fn refilter(&mut self) {
        self.shown.clear();
        if self.query.is_empty() {
            self.shown.extend(0..self.entries.len());
            return;
        }
        let needle = self.query.to_lowercase();
        self.shown.extend(
            self.entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.preview.to_lowercase().contains(&needle))
                .map(|(index, _)| index),
        );
    }

    /// A changed query re-filters and selects the first match, as the Start search does. Typing also
    /// cancels a pending "Clear all" confirmation.
    fn query_changed(&mut self) {
        self.refilter();
        self.selected = 0;
        self.first = 0;
        self.clear_armed = false;
    }

    /// Writes the title, the search line, the list and the "Clear all" button. WAI-ARIA listbox of
    /// options (APG listbox pattern).
    pub fn project(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let window = self.window();
        let title = if self.query.is_empty() {
            TITLE.to_owned()
        } else {
            format!("Search: {}", self.query)
        };
        document.text_ref("clipboard-title", &title)?;
        document.visible("clipboard-empty", self.shown.is_empty())?;
        let empty_text = if self.entries.is_empty() {
            "No clipboard history"
        } else {
            "No matches"
        };
        document.text_ref("clipboard-empty", empty_text)?;
        document.visible("clipboard-clear", !self.entries.is_empty())?;
        let clear_text = if self.clear_armed {
            "Confirm clear all"
        } else {
            "Clear all"
        };
        document.text_ref("clipboard-clear-label", clear_text)?;
        // The highlight only shows while the selected row is inside the visible window;
        // otherwise `saturating` clamping would pin it to row 0 as a false selection.
        let selected_visible = window.contains(&self.selected);
        document.visible("clipboard-highlight", selected_visible)?;
        let highlight_y = self.selected.saturating_sub(window.start) as i32 * CLIPBOARD_ROW_HEIGHT;
        document.position("clipboard-highlight", 0.0, highlight_y as f32)?;
        document.attribute("clipboard-list", "role", "listbox")?;
        for slot in 0..CLIPBOARD_ROWS {
            let row = ROW_IDS[slot];
            let label = LABEL_IDS[slot];
            let index = window.start + slot;
            let entry = (index < window.end).then(|| &self.entries[self.shown[index]]);
            let selected = entry.is_some() && index == self.selected;
            document.attribute(row, "role", "option")?;
            document.attribute(
                row,
                "aria-selected",
                if selected { "true" } else { "false" },
            )?;
            if let Some(entry) = entry {
                document.text_ref(label, &entry.preview)?;
                document.visible(row, true)?;
            } else {
                document.text_ref(label, "")?;
                document.visible(row, false)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(count: u64) -> Vec<ClipboardHistoryEntry> {
        (1..=count)
            .map(|id| ClipboardHistoryEntry {
                id,
                preview: format!("entry {id}"),
                len: 7,
            })
            .collect()
    }

    fn previews(texts: &[&str]) -> Vec<ClipboardHistoryEntry> {
        texts
            .iter()
            .zip(1u64..)
            .map(|(text, id)| ClipboardHistoryEntry {
                id,
                preview: (*text).to_owned(),
                len: text.len(),
            })
            .collect()
    }

    // OBSERVABLE: selecting past the window scrolls it so the selected row stays visible.
    #[test]
    fn selection_scrolls_the_window_to_keep_the_row_visible() {
        let mut list = ClipboardList::default();
        list.replace(entries(12));
        list.select(9);
        assert_eq!(list.window(), 2..10);
        assert_eq!(list.selected_id(), Some(10));
        list.select(0);
        assert_eq!(list.window(), 0..8);
        assert_eq!(list.selected_id(), Some(1));
    }

    // OBSERVABLE: an empty list has no focus and no selected id; select is a no-op on it.
    #[test]
    fn empty_list_has_no_focus_and_ignores_select() {
        let mut list = ClipboardList::default();
        list.select(3);
        assert_eq!(list.focus(), None);
        assert_eq!(list.selected_id(), None);
        list.replace(entries(2));
        assert_eq!(list.focus(), Some(0));
        list.select(5);
        assert_eq!(list.selected_id(), Some(2));
    }

    // OBSERVABLE: Page_Down moves a whole window and the window follows; Page_Up walks back. Both
    // clamp at the ends, and paging an empty list does nothing.
    #[test]
    fn paging_moves_a_window_and_clamps_at_both_ends() {
        let mut list = ClipboardList::default();
        list.page(true);
        assert_eq!(list.focus(), None);
        list.replace(entries(12));
        list.page(true);
        assert_eq!(list.selected_id(), Some(9));
        assert_eq!(list.window(), 1..9);
        list.page(true);
        assert_eq!(list.selected_id(), Some(12));
        list.page(true);
        assert_eq!(list.selected_id(), Some(12));
        list.page(false);
        assert_eq!(list.selected_id(), Some(4));
        list.page(false);
        list.page(false);
        assert_eq!(list.selected_id(), Some(1));
    }

    // OBSERVABLE: typed text filters the previews case-insensitively and selects the first match;
    // backspace widens the search again, and an empty search shows everything.
    #[test]
    fn typing_filters_previews_and_backspace_widens_the_search() {
        let mut list = ClipboardList::default();
        list.replace(previews(&["Alpha", "beta", "ALPHABET soup", "gamma"]));
        assert!(list.type_text("ALP"));
        assert_eq!(list.query(), "ALP");
        assert_eq!(list.count(), 2);
        assert_eq!(list.selected_id(), Some(1));
        assert!(list.type_text("habet"));
        assert_eq!(list.count(), 1);
        assert_eq!(list.selected_id(), Some(3));
        for _ in 0..5 {
            assert!(list.backspace());
        }
        assert_eq!(list.query(), "ALP");
        assert_eq!(list.count(), 2);
        assert!(list.clear_query());
        assert_eq!(list.count(), 4);
        assert!(!list.clear_query());
    }

    // OBSERVABLE: a search with no match leaves no selection, and the search text is refused past the
    // launcher's bound and drops control characters.
    #[test]
    fn a_search_without_matches_has_no_selection() {
        let mut list = ClipboardList::default();
        list.replace(entries(3));
        assert!(list.type_text("zzz"));
        assert_eq!(list.count(), 0);
        assert_eq!(list.focus(), None);
        assert_eq!(list.selected_id(), None);
        let mut long = ClipboardList::default();
        assert!(long.type_text("a\u{7}b"));
        assert_eq!(long.query(), "ab");
        let pasted = "é".repeat(LAUNCHER_QUERY_MAX_CHARS * 2);
        long.type_text(&pasted);
        assert_eq!(long.query().chars().count(), LAUNCHER_QUERY_MAX_CHARS);
        assert!(!long.type_text("\u{7}"));
    }

    // OBSERVABLE: removing a row keeps the selection on the same row position, so the entry below
    // moves up under it; removing the last row moves the selection to the new last row.
    #[test]
    fn remove_keeps_the_row_and_clamps_at_the_end() {
        let mut list = ClipboardList::default();
        list.replace(entries(12));
        list.select(9);
        assert!(list.remove(10));
        assert_eq!(list.count(), 11);
        assert_eq!(list.selected_id(), Some(11));
        assert!(!list.remove(10));
        list.select(10);
        assert_eq!(list.selected_id(), Some(12));
        assert!(list.remove(12));
        assert_eq!(list.selected_id(), Some(11));
    }

    // OBSERVABLE: removing the only entry leaves an empty, unselected list.
    #[test]
    fn removing_the_last_entry_leaves_nothing_selected() {
        let mut list = ClipboardList::default();
        list.replace(entries(1));
        assert!(list.remove(1));
        assert_eq!(list.count(), 0);
        assert_eq!(list.focus(), None);
        assert_eq!(list.selected_id(), None);
    }

    // OBSERVABLE: "Clear all" needs two presses; a typed character cancels the pending confirmation;
    // an empty history arms nothing.
    #[test]
    fn clear_all_needs_a_second_press_and_typing_cancels_it() {
        let mut list = ClipboardList::default();
        assert!(!list.press_clear());
        assert!(!list.clear_armed());
        list.replace(entries(3));
        assert!(!list.press_clear());
        assert!(list.clear_armed());
        assert!(list.type_text("x"));
        assert!(!list.clear_armed());
        assert!(!list.press_clear());
        assert!(list.press_clear());
        assert!(!list.clear_armed());
        list.clear_all();
        assert_eq!(list.count(), 0);
        assert_eq!(list.query(), "");
    }

    // OBSERVABLE: a removal cancels a pending "Clear all" confirmation, so a later press never
    // clears a list the user did not confirm; a changed list cancels it too.
    #[test]
    fn removal_and_a_changed_list_cancel_a_pending_clear_all() {
        let mut list = ClipboardList::default();
        list.replace(entries(3));
        assert!(!list.press_clear());
        assert!(list.clear_armed());
        assert!(list.remove(2));
        assert!(!list.clear_armed());
        assert!(!list.press_clear(), "the next press only re-arms");
        list.replace(entries(2));
        assert!(!list.clear_armed());
        assert_eq!(list.count(), 2);
    }

    // OBSERVABLE: removing the last entry while "Clear all" is armed does not leave the armed
    // state behind for entries that arrive later.
    #[test]
    fn removing_the_last_entry_while_armed_does_not_leave_clear_armed() {
        let mut list = ClipboardList::default();
        list.replace(entries(1));
        assert!(!list.press_clear());
        assert!(list.remove(1));
        list.replace(entries(2));
        assert!(!list.clear_armed());
        assert!(
            !list.press_clear(),
            "a fresh list needs its own first press"
        );
        assert_eq!(list.count(), 2);
    }

    // OBSERVABLE: "Clear all" disarmed by hand clears nothing and needs two presses again.
    #[test]
    fn disarm_clear_cancels_without_clearing() {
        let mut list = ClipboardList::default();
        list.replace(entries(2));
        assert!(!list.press_clear());
        list.disarm_clear();
        assert!(!list.clear_armed());
        assert_eq!(list.count(), 2);
        assert!(!list.press_clear());
        assert!(list.press_clear());
    }

    // OBSERVABLE: removing a row while a search is active keeps the selection on a row that still
    // matches the search, and never on a row the search hid.
    #[test]
    fn removal_under_a_search_keeps_the_selection_inside_the_filter() {
        let mut list = ClipboardList::default();
        list.replace(previews(&["apple", "banana", "apricot"]));
        assert!(list.type_text("ap"));
        list.select(1);
        assert_eq!(list.selected_id(), Some(3), "apricot is the second match");
        assert!(list.remove(1), "apple leaves the filtered list");
        assert_eq!(list.count(), 1);
        assert_eq!(list.selected_id(), Some(3));
    }

    // OBSERVABLE: the projection shows the search line, the "No matches" line and the armed label.
    #[test]
    fn projection_shows_search_no_matches_and_the_armed_button() {
        let mut list = ClipboardList::default();
        list.replace(entries(2));
        list.type_text("nothing");
        list.press_clear();
        let mut document = flamewm_ui_x11::test_support::RecordingUiDoc::default();
        list.project(&mut document).expect("project");
        assert_eq!(
            document.texts.get("clipboard-title").map(String::as_str),
            Some("Search: nothing")
        );
        assert_eq!(
            document.texts.get("clipboard-empty").map(String::as_str),
            Some("No matches")
        );
        assert_eq!(
            document
                .texts
                .get("clipboard-clear-label")
                .map(String::as_str),
            Some("Confirm clear all")
        );
        assert_eq!(document.visible.get("clipboard-clear"), Some(&true));
    }
}
