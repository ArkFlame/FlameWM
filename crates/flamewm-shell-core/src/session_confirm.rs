//! Confirmation for the Start session actions that end the session (Log Out, Restart, Shut Down).
//! Mirrors the lock screen's confirm strip (`flamewm-lock/src/power.rs`, `Confirmable`): the first
//! activation asks, the confirm button performs the action, and Cancel or Escape drops the question.

use flamewm_api::session::SessionAction;

/// Label of the confirm button for an action that ends the session, worded as the lock screen
/// words it. `None` for every action that is performed at once.
#[must_use]
pub const fn confirm_label(action: SessionAction) -> Option<&'static str> {
    match action {
        SessionAction::Logout => Some("Log Out"),
        SessionAction::Reboot => Some("Restart"),
        SessionAction::Shutdown => Some("Shut Down"),
        _ => None,
    }
}

/// Whether an activation of `action` waits for the confirm strip: the setting is on and the
/// action ends the session.
#[must_use]
pub const fn asks_first(confirm_enabled: bool, action: SessionAction) -> bool {
    confirm_enabled && confirm_label(action).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_session_ending_actions_ask_first() {
        assert!(asks_first(true, SessionAction::Logout));
        assert!(asks_first(true, SessionAction::Reboot));
        assert!(asks_first(true, SessionAction::Shutdown));
        assert!(!asks_first(true, SessionAction::Lock));
        assert!(!asks_first(true, SessionAction::Suspend));
        assert!(!asks_first(true, SessionAction::Hibernate));
    }

    #[test]
    fn disabled_setting_performs_every_action_at_once() {
        assert!(!asks_first(false, SessionAction::Logout));
        assert!(!asks_first(false, SessionAction::Reboot));
        assert!(!asks_first(false, SessionAction::Shutdown));
    }

    #[test]
    fn labels_match_the_lock_screen() {
        assert_eq!(confirm_label(SessionAction::Logout), Some("Log Out"));
        assert_eq!(confirm_label(SessionAction::Reboot), Some("Restart"));
        assert_eq!(confirm_label(SessionAction::Shutdown), Some("Shut Down"));
        assert_eq!(confirm_label(SessionAction::Lock), None);
    }
}
