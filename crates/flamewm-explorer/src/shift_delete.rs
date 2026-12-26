//! Shift state behind the context menu's Move to Trash row (as in Dolphin): while Shift is held the row
//! reads "Delete permanently" and its click deletes permanently, through the same confirmation as
//! Shift+Delete.
//!
//! The app cannot read the keyboard directly. It learns Shift from Shift key presses and releases, from
//! the modifier state each pointer event carries, and from the state a menu opens with. A release that
//! happens while the window is unfocused never arrives, so focus loss clears the state.

/// Label of the row while Shift is up.
pub const TRASH_LABEL: &str = "Move to Trash";
/// Label of the same row while Shift is held.
pub const PERMANENT_LABEL: &str = "Delete permanently";

/// Shift as the explorer last saw it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuShift {
    held: bool,
}

impl MenuShift {
    #[must_use]
    pub const fn held(self) -> bool {
        self.held
    }

    /// A key press or release. Only `Shift_L` and `Shift_R` change the state. Returns whether it changed.
    pub fn key(&mut self, key: &str, pressed: bool) -> bool {
        is_shift_key(key) && self.set(pressed)
    }

    /// Adopts the Shift bit of a pointer event or of the event a menu opened with. Returns whether it changed.
    pub fn sync(&mut self, shift_down: bool) -> bool {
        self.set(shift_down)
    }

    /// The window lost keyboard focus, so a release may have happened elsewhere: Shift counts as up.
    /// Returns whether it changed.
    pub fn focus_lost(&mut self) -> bool {
        self.set(false)
    }

    fn set(&mut self, held: bool) -> bool {
        let changed = self.held != held;
        self.held = held;
        changed
    }
}

/// Whether a typed key name is one of the Shift keys.
#[must_use]
pub fn is_shift_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("Shift_L") || key.eq_ignore_ascii_case("Shift_R")
}

/// The label the Move to Trash row shows for this Shift state.
#[must_use]
pub const fn trash_row_label(shift: MenuShift) -> &'static str {
    if shift.held {
        PERMANENT_LABEL
    } else {
        TRASH_LABEL
    }
}

/// Whether a click on the trash row deletes permanently. Both must hold: the row showed the permanent
/// label when it was clicked, and the click itself carries Shift. A stale Shift state can therefore
/// only fall back to the Trash, never to a permanent delete.
#[must_use]
pub const fn click_is_permanent(shown_permanent: bool, click_shift: bool) -> bool {
    shown_permanent && click_shift
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_press_and_release_toggle_and_report_the_change() {
        let mut shift = MenuShift::default();
        assert!(shift.key("Shift_L", true));
        assert!(shift.held());
        // A repeated press (auto-repeat) changes nothing.
        assert!(!shift.key("Shift_L", true));
        assert!(shift.key("Shift_R", false));
        assert!(!shift.held());
    }

    #[test]
    fn other_keys_never_touch_shift() {
        let mut shift = MenuShift::default();
        assert!(!shift.key("Control_L", true));
        assert!(!shift.key("a", true));
        assert!(!shift.held());
        assert!(shift.key("Shift_L", true));
        assert!(!shift.key("Escape", false));
        assert!(shift.held());
    }

    #[test]
    fn opening_with_shift_already_held_shows_the_permanent_label() {
        let mut shift = MenuShift::default();
        assert!(shift.sync(true));
        assert_eq!(trash_row_label(shift), PERMANENT_LABEL);
        assert!(shift.sync(false));
        assert_eq!(trash_row_label(shift), TRASH_LABEL);
    }

    #[test]
    fn focus_loss_clears_a_held_shift_whose_release_was_missed() {
        let mut shift = MenuShift::default();
        assert!(shift.key("Shift_L", true));
        // Focus moves away; the release happens there and never reaches the explorer.
        assert!(shift.focus_lost());
        assert_eq!(trash_row_label(shift), TRASH_LABEL);
        // Nothing left to clear.
        assert!(!shift.focus_lost());
    }

    #[test]
    fn a_click_is_permanent_only_when_the_row_showed_it_and_shift_is_down() {
        assert!(click_is_permanent(true, true));
        // The row showed Move to Trash: a Shift that arrived with the click does not change the action.
        assert!(!click_is_permanent(false, true));
        // Shift was released before the click, even though the row still showed the permanent label.
        assert!(!click_is_permanent(true, false));
        assert!(!click_is_permanent(false, false));
    }

    #[test]
    fn stale_shift_cannot_turn_a_click_into_a_permanent_delete() {
        // Shift pressed, then released while unfocused (the release is lost), then the menu is clicked
        // with no Shift. The explorer still believes Shift is held, so the row shows the permanent label.
        let mut shift = MenuShift::default();
        assert!(shift.key("Shift_L", true));
        let shown_permanent = shift.held();
        assert!(shown_permanent);
        // The click's own state says Shift is up: the Trash runs.
        let click_shift = false;
        shift.sync(click_shift);
        assert!(!click_is_permanent(shown_permanent, click_shift));
        assert!(!shift.held());
    }
}
