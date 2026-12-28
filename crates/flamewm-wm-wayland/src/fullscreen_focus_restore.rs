//! Pure policy for leaving fullscreen (remaster G15, G24, G29): which focus, visibility or output
//! event undoes a fullscreen, and whether it gives back the prior geometry or only the output mode.
//!
//! Desktop-mode fullscreen (borderless or emulated resolution, no modeset) is a window state. Focus
//! loss does not undo it: restoring on every focus change is the needless churn G29 forbids. Only a
//! temporary, owned output mode switch restores on focus loss or Alt+Tab. Minimize releases the mode
//! but keeps the window fullscreen-flagged, so unminimize re-acquires it. Unmap, exit, and output
//! loss (VT switch, hotplug, suspend) end the fullscreen in both modes.
// No production caller yet: the policy is exercised by the tests only, so the module is test-only.
#![cfg(test)]

/// How the fullscreen is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Borderless or emulated resolution on the desktop mode. The output mode is not touched.
    Desktop,
    /// A temporary output mode switch owned by this fullscreen.
    ModeSwitch,
}

/// Something that happened while the window was fullscreen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Focus moved to another window on the same output.
    FocusToOtherWindow,
    /// Focus moved to another fullscreen window on the same output.
    FocusToFullscreenOnSameOutput,
    /// The Alt+Tab switcher opened above the fullscreen window.
    SwitcherOpened,
    Minimized,
    Unmapped,
    /// Client exited or crashed, or its toplevel was destroyed.
    Exited,
    /// VT switch, output hotplug or suspend took the output away.
    OutputLost,
}

/// What the compositor does in response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Keep,
    /// Give back the output mode only; the window stays fullscreen-flagged.
    ReleaseMode,
    /// Leave fullscreen: restore the prior geometry, and the output mode if one was taken.
    Exit,
}

/// The action for one event. Total over `Mode` x `Event`.
#[must_use]
pub const fn on_event(mode: Mode, event: Event) -> Action {
    match (mode, event) {
        (Mode::Desktop, Event::Unmapped | Event::Exited) => Action::Exit,
        (Mode::Desktop, _) => Action::Keep,
        (Mode::ModeSwitch, Event::FocusToFullscreenOnSameOutput) => Action::Keep,
        (Mode::ModeSwitch, Event::Minimized) => Action::ReleaseMode,
        (
            Mode::ModeSwitch,
            Event::FocusToOtherWindow
            | Event::SwitcherOpened
            | Event::Unmapped
            | Event::Exited
            | Event::OutputLost,
        ) => Action::Exit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_fullscreen_survives_focus_changes_and_alt_tab() {
        assert_eq!(
            on_event(Mode::Desktop, Event::FocusToOtherWindow),
            Action::Keep
        );
        assert_eq!(on_event(Mode::Desktop, Event::SwitcherOpened), Action::Keep);
        assert_eq!(on_event(Mode::Desktop, Event::Minimized), Action::Keep);
        assert_eq!(on_event(Mode::Desktop, Event::OutputLost), Action::Keep);
    }

    #[test]
    fn desktop_fullscreen_ends_when_the_window_goes_away() {
        assert_eq!(on_event(Mode::Desktop, Event::Unmapped), Action::Exit);
        assert_eq!(on_event(Mode::Desktop, Event::Exited), Action::Exit);
    }

    #[test]
    fn mode_switch_restores_on_focus_loss_and_alt_tab() {
        assert_eq!(
            on_event(Mode::ModeSwitch, Event::FocusToOtherWindow),
            Action::Exit
        );
        assert_eq!(
            on_event(Mode::ModeSwitch, Event::SwitcherOpened),
            Action::Exit
        );
        assert_eq!(on_event(Mode::ModeSwitch, Event::OutputLost), Action::Exit);
    }

    #[test]
    fn mode_switch_minimize_releases_mode_but_keeps_the_window_fullscreen() {
        assert_eq!(
            on_event(Mode::ModeSwitch, Event::Minimized),
            Action::ReleaseMode
        );
    }

    #[test]
    fn fullscreen_handoff_on_the_same_output_keeps_the_mode() {
        assert_eq!(
            on_event(Mode::ModeSwitch, Event::FocusToFullscreenOnSameOutput),
            Action::Keep
        );
    }
}
