//! Thin derived view of the last fullscreen-presentation decision; `observe` is the policy feed.

/// Whether the desktop is in game mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GameMode {
    active: bool,
    /// Latest WM resource-status verdict; `None` while unavailable, so the window scan decides.
    scheduler_fullscreen: Option<bool>,
    /// The fullscreen-focus verdict before the game-mode switch and exclusions. Notifications read
    /// it for automatic Do Not Disturb, which does not depend on the game-mode switch.
    fullscreen_focused: bool,
}

/// The change one observation caused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameModeEdge {
    Entered,
    Exited,
    Unchanged,
}

/// True when a window is both focused and fullscreen. `windows` yields `(focused, fullscreen)`.
#[must_use]
pub fn focused_fullscreen(windows: impl IntoIterator<Item = (bool, bool)>) -> bool {
    windows
        .into_iter()
        .any(|(focused, fullscreen)| focused && fullscreen)
}

impl GameMode {
    #[must_use]
    pub const fn active(self) -> bool {
        self.active
    }

    /// Caches the WM's `ResourceStatusChanged` verdict. `None` (unavailable) reverts to the scan.
    pub fn set_scheduler_verdict(&mut self, verdict: Option<bool>) {
        self.scheduler_fullscreen = verdict;
    }

    /// The WM's fullscreen verdict when one is cached, otherwise the caller's window scan.
    #[must_use]
    pub fn fullscreen_verdict(self, window_scan: impl FnOnce() -> bool) -> bool {
        self.scheduler_fullscreen.unwrap_or_else(window_scan)
    }

    /// Records this tick's fullscreen-focus verdict, before the game-mode switch applies.
    pub fn note_fullscreen(&mut self, focused: bool) {
        self.fullscreen_focused = focused;
    }

    /// Whether a focused window is fullscreen, whatever the game-mode switch says.
    #[must_use]
    pub const fn fullscreen_focused(self) -> bool {
        self.fullscreen_focused
    }

    /// Folds one observation in and reports the edge it caused.
    pub fn observe(&mut self, focused_fullscreen: bool) -> GameModeEdge {
        if focused_fullscreen == self.active {
            return GameModeEdge::Unchanged;
        }
        self.active = focused_fullscreen;
        if self.active {
            GameModeEdge::Entered
        } else {
            GameModeEdge::Exited
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{focused_fullscreen, GameMode, GameModeEdge};

    #[test]
    fn starts_inactive() {
        assert!(!GameMode::default().active());
    }

    #[test]
    fn focused_fullscreen_window_enters_then_exits() {
        let mut mode = GameMode::default();
        assert_eq!(mode.observe(true), GameModeEdge::Entered);
        assert!(mode.active());
        assert_eq!(mode.observe(false), GameModeEdge::Exited);
        assert!(!mode.active());
    }

    #[test]
    fn repeated_observation_is_unchanged() {
        let mut mode = GameMode::default();
        assert_eq!(mode.observe(false), GameModeEdge::Unchanged);
        assert_eq!(mode.observe(true), GameModeEdge::Entered);
        assert_eq!(mode.observe(true), GameModeEdge::Unchanged);
        assert!(mode.active());
    }

    #[test]
    fn fullscreen_focus_is_recorded_without_the_game_mode_edge() {
        let mut mode = GameMode::default();
        assert!(!mode.fullscreen_focused());
        mode.note_fullscreen(true);
        assert!(mode.fullscreen_focused());
        assert!(!mode.active(), "recording focus does not enter game mode");
        mode.note_fullscreen(false);
        assert!(!mode.fullscreen_focused());
    }

    #[test]
    fn focused_fullscreen_needs_both_focus_and_fullscreen() {
        // (focused, fullscreen)
        assert!(!focused_fullscreen([(false, true)]));
        assert!(!focused_fullscreen([(true, false)]));
        assert!(!focused_fullscreen(Vec::<(bool, bool)>::new()));
        assert!(focused_fullscreen([(true, false), (true, true)]));
    }
}
