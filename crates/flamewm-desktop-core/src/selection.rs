use std::collections::BTreeSet;

use flamewm_api::Rect;

#[derive(Debug, Clone, Eq)]
pub struct SelectionModel {
    selected: BTreeSet<String>,
    border_opacity: u8,
    rubber: Option<Rect>,
    /// Bumped by every mutation of `selected`. A rubber basis records it, so "the selection is still
    /// the one the band last applied" is one integer compare instead of a pass over the ids.
    revision: u64,
}

/// Equality is the selection itself; `revision` is bookkeeping and never makes two models differ.
impl PartialEq for SelectionModel {
    fn eq(&self, other: &Self) -> bool {
        self.selected == other.selected
            && self.border_opacity == other.border_opacity
            && self.rubber == other.rubber
    }
}

impl Default for SelectionModel {
    fn default() -> Self {
        Self {
            selected: BTreeSet::new(),
            border_opacity: 60,
            rubber: None,
            revision: 0,
        }
    }
}

impl SelectionModel {
    #[must_use]
    pub const fn border_opacity(&self) -> u8 {
        self.border_opacity
    }

    /// Changes whenever the selected ids change. Compare, never interpret.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn select(&mut self, id: impl Into<String>) {
        self.selected.insert(id.into());
        self.revision = self.revision.wrapping_add(1);
    }

    /// Right-click targets one entry: discard any rubber multi-selection and
    /// select exactly the pressed item. No open/sticky side effect here.
    pub fn select_exclusive(&mut self, id: impl Into<String>) {
        self.selected.clear();
        self.selected.insert(id.into());
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn deselect(&mut self, id: &str) {
        self.selected.remove(id);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    #[must_use]
    pub fn selected(&self) -> &BTreeSet<String> {
        &self.selected
    }

    pub fn set_rubber(&mut self, rect: Rect) {
        self.rubber = Some(rect);
    }

    pub fn clear_rubber(&mut self) {
        self.rubber = None;
    }

    #[must_use]
    pub const fn rubber(&self) -> Option<Rect> {
        self.rubber
    }

    #[must_use]
    pub fn hit_test<'a>(
        &self,
        item_rects: impl IntoIterator<Item = (&'a str, Rect)>,
    ) -> BTreeSet<String> {
        let Some(rubber) = self.rubber else {
            return BTreeSet::new();
        };
        item_rects
            .into_iter()
            .filter(|&(_, rect)| rect.intersects(rubber))
            .map(|(id, _)| id.to_owned())
            .collect()
    }
}

/// Whether a primary press on blank desktop clears the selection. Ctrl or Shift keeps it, so a
/// modified click adds to a selection rather than starting over.
#[must_use]
pub const fn blank_press_clears(ctrl: bool, shift: bool) -> bool {
    !(ctrl || shift)
}

/// Whether a blank-desktop release leaves the selection alone instead of applying the rubber
/// hits. A modified click that did not move keeps the selection; a drag applies the rubber.
#[must_use]
pub const fn blank_release_keeps_selection(ctrl: bool, shift: bool, moved: bool) -> bool {
    (ctrl || shift) && !moved
}

/// Secondary press on an entry: an entry already in the selection keeps the group so its menu
/// acts on all of it; an entry outside the selection becomes the only selected entry.
#[must_use]
pub const fn secondary_keeps_group(entry_selected: bool) -> bool {
    entry_selected
}

/// Double-click distance: second press on the same item within this many pixels. The time window
/// is the Mouse setting (`pointerDoubleClickMs`), passed in by the caller.
pub const DOUBLE_CLICK_MAX_DIST_PX: f32 = 4.0;

/// Pure double-click decision. Times are X event milliseconds; callers pass a
/// monotonic fallback when the event carries no timestamp. `timeout_ms` is the
/// double-click window, read with `flamewm_api::pointer_controls::double_click_ms`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn double_click_opens(
    prev_id: &str,
    prev_x: f32,
    prev_y: f32,
    prev_time_ms: u64,
    next_id: &str,
    next_x: f32,
    next_y: f32,
    next_time_ms: u64,
    timeout_ms: u64,
) -> bool {
    if prev_id != next_id {
        return false;
    }
    let delta = next_time_ms.saturating_sub(prev_time_ms);
    if delta > timeout_ms {
        return false;
    }
    (next_x - prev_x).hypot(next_y - prev_y) <= DOUBLE_CLICK_MAX_DIST_PX
}

/// Rubber overlay stays hidden until pointer motion passes the drag threshold.
/// The pending press still tracks selection state; only visibility is gated.
#[must_use]
pub fn rubber_visible(dx: f32, dy: f32) -> bool {
    crate::layout::threshold_passed(dx, dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_state_is_kept_with_the_default_border_opacity() {
        let mut selection = SelectionModel::default();
        selection.select("a");
        assert_eq!(selection.border_opacity(), 60);
        assert!(selection.selected().contains("a"));
    }

    #[test]
    fn rubber_band_uses_rectangle_intersection_not_origin_only() {
        let mut selection = SelectionModel::default();
        selection.set_rubber(Rect::new(50, 50, 20, 20));
        let rects = [("a", Rect::new(40, 40, 15, 15))];
        assert!(selection.hit_test(rects).contains("a"));
    }

    #[test]
    fn double_click_requires_same_item_within_time_and_distance() {
        assert!(double_click_opens(
            "a", 10.0, 10.0, 1000, "a", 12.0, 11.0, 1200, 500
        ));
        assert!(!double_click_opens(
            "a", 10.0, 10.0, 1000, "b", 10.0, 10.0, 1100, 500
        ));
        assert!(!double_click_opens(
            "a", 10.0, 10.0, 1000, "a", 10.0, 10.0, 1600, 500
        ));
        assert!(!double_click_opens(
            "a", 10.0, 10.0, 1000, "a", 20.0, 10.0, 1100, 500
        ));
    }

    #[test]
    fn double_click_window_is_the_passed_timeout() {
        // A 250 ms setting closes the window that a 500 ms one would still accept.
        assert!(double_click_opens(
            "a", 10.0, 10.0, 1000, "a", 10.0, 10.0, 1300, 500
        ));
        assert!(!double_click_opens(
            "a", 10.0, 10.0, 1000, "a", 10.0, 10.0, 1300, 250
        ));
    }

    #[test]
    fn rubber_overlay_gated_by_drag_threshold() {
        assert!(!rubber_visible(3.0, 3.9));
        assert!(rubber_visible(3.0, 4.0));
    }

    #[test]
    fn blank_press_clears_unless_a_modifier_is_held() {
        assert!(blank_press_clears(false, false));
        assert!(!blank_press_clears(true, false));
        assert!(!blank_press_clears(false, true));
        assert!(!blank_press_clears(true, true));
    }

    #[test]
    fn modified_blank_click_keeps_selection_but_a_drag_applies_the_rubber() {
        assert!(blank_release_keeps_selection(true, false, false));
        assert!(blank_release_keeps_selection(false, true, false));
        assert!(!blank_release_keeps_selection(true, false, true));
        assert!(!blank_release_keeps_selection(false, false, false));
        assert!(!blank_release_keeps_selection(false, false, true));
    }

    #[test]
    fn secondary_on_a_selected_entry_keeps_the_group() {
        assert!(secondary_keeps_group(true));
        assert!(!secondary_keeps_group(false));
    }

    #[test]
    fn right_click_selects_exactly_the_pressed_entry() {
        let mut selection = SelectionModel::default();
        selection.select("a");
        selection.select("b");
        selection.set_rubber(Rect::new(0, 0, 200, 200));
        selection.select_exclusive("c");
        assert_eq!(selection.selected().iter().collect::<Vec<_>>(), vec!["c"]);
    }

    #[test]
    fn exclusive_select_preserves_pending_rubber_for_caller_to_clear() {
        let mut selection = SelectionModel::default();
        selection.set_rubber(Rect::new(0, 0, 10, 10));
        selection.select_exclusive("a");
        assert!(selection.rubber().is_some());
        selection.clear_rubber();
        assert!(selection.rubber().is_none());
    }
}
