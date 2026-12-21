//! Pure state for the clipboard history popup: the listed entries, the selected row and the
//! visible window. Entries arrive from the control bus as ids and single-line previews only.

use std::ops::Range;

use flamewm_api::clipboard::ClipboardHistoryEntry;
use flamewm_ui_x11::UiDocumentAccess;

/// Rows in the popup, matching `ui/shell/clipboard.html`.
pub const CLIPBOARD_ROWS: usize = 8;
/// Row pitch, matching `.launcher-row` and `.launcher-highlight` (`height:40px`) in
/// `ui/shell/flamewm.css`; the clipboard list reuses the Launcher's row styling.
const CLIPBOARD_ROW_HEIGHT: i32 = 40;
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
    entries: Vec<ClipboardHistoryEntry>,
    selected: usize,
    first: usize,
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
        self.selected = 0;
        self.first = 0;
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// Selected row for keyboard focus; `None` when there is nothing to select.
    #[must_use]
    pub fn focus(&self) -> Option<usize> {
        (!self.entries.is_empty()).then_some(self.selected)
    }

    /// Selects `index`, clamped to the last row, and keeps it inside the visible window.
    pub fn select(&mut self, index: usize) {
        if self.entries.is_empty() {
            return;
        }
        self.selected = index.min(self.entries.len() - 1);
        if self.selected < self.first {
            self.first = self.selected;
        } else if self.selected >= self.first + CLIPBOARD_ROWS {
            self.first = self.selected + 1 - CLIPBOARD_ROWS;
        }
    }

    #[must_use]
    pub fn selected_id(&self) -> Option<u64> {
        self.entries.get(self.selected).map(|entry| entry.id)
    }

    #[must_use]
    pub fn window(&self) -> Range<usize> {
        self.first..(self.first + CLIPBOARD_ROWS).min(self.entries.len())
    }

    /// Writes the title-less list: row labels, selection highlight, `aria-selected` and the
    /// empty-state line. WAI-ARIA listbox of options (APG listbox pattern).
    pub fn project(&self, document: &mut impl UiDocumentAccess) -> Result<(), String> {
        let window = self.window();
        document.visible("clipboard-empty", self.entries.is_empty())?;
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
            let entry = (index < window.end).then(|| &self.entries[index]);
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
}
