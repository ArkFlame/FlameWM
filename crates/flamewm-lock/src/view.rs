//! Pure projection from lock state and settings to the text shown on screen.
use std::borrow::Cow;

use crate::clock::{format_clock, format_date};
use crate::native_time::LocalTime;
use crate::osk::Osk;
use crate::secret::PasswordBuffer;
use crate::settings::LockSettings;
use crate::state::Status;

/// Status line while Caps Lock is on and no attempt status applies.
const CAPS_LOCK_HINT: &str = "Caps Lock is on";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockView {
    pub clock: String,
    pub date: String,
    pub show_date: bool,
    pub username: String,
    pub show_username: bool,
    pub mask: String,
    /// The attempt status line: borrowed text for the fixed statuses, owned when the greeter appends
    /// greetd's refusal description.
    pub status: Cow<'static, str>,
    /// The last attempt failed: the password field takes the red-tinted glass.
    pub failed: bool,
    /// The accent (`accent` setting): the focus border and the submit button.
    pub accent: [u8; 3],
    /// The on-screen keyboard state. The projection leaves it closed; the owner of the input
    /// sets it, so a change repaints like any other view field.
    pub keyboard: Osk,
}

impl LockView {
    #[must_use]
    pub fn project(
        settings: &LockSettings,
        now: Option<LocalTime>,
        username: &str,
        password: &PasswordBuffer,
        status: Status,
        caps_lock: bool,
    ) -> Self {
        let (clock, date) = match now {
            Some(time) => (
                format_clock(time.hour, time.minute, settings.clock_format),
                // The date node is hidden when the flag is off; formatting it on every
                // minute boundary only allocated a string that nothing rendered.
                if settings.show_date {
                    format_date(time.year, time.month, time.day).unwrap_or_default()
                } else {
                    String::new()
                },
            ),
            None => ("--:--".to_string(), String::new()),
        };
        Self {
            clock,
            date,
            show_date: settings.show_date,
            username: username.to_string(),
            show_username: settings.show_username,
            mask: password.masked(),
            status: if status.text().is_empty() && caps_lock {
                Cow::Borrowed(CAPS_LOCK_HINT)
            } else {
                Cow::Borrowed(status.text())
            },
            failed: status == Status::Failed,
            accent: crate::settings::accent_rgb(settings),
            keyboard: Osk::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ClockFormat;

    fn sample_time() -> LocalTime {
        LocalTime {
            year: 2026,
            month: 10,
            day: 12,
            hour: 13,
            minute: 7,
        }
    }

    #[test]
    fn projects_clock_date_and_mask() {
        let settings = LockSettings::default();
        let mut password = PasswordBuffer::default();
        password.push('s');
        password.push('3');
        let view = LockView::project(
            &settings,
            Some(sample_time()),
            "alice",
            &password,
            Status::Failed,
            false,
        );
        assert_eq!(view.clock, "13:07");
        assert_eq!(view.date, "Monday, 12 October 2026");
        assert_eq!(view.mask, "\u{2022}\u{2022}");
        assert!(!view.mask.contains('s'));
        assert_eq!(view.status, "Authentication failed");
    }

    #[test]
    fn honours_12_hour_clock_and_visibility_flags() {
        let settings = LockSettings {
            clock_format: ClockFormat::H12,
            show_date: false,
            show_username: false,
            ..LockSettings::default()
        };
        let view = LockView::project(
            &settings,
            Some(sample_time()),
            "bob",
            &PasswordBuffer::default(),
            Status::Idle,
            false,
        );
        assert_eq!(view.clock, "1:07 PM");
        assert!(!view.show_date && !view.show_username);
        assert_eq!(view.mask, "");
        assert_eq!(view.status, "");
    }

    #[test]
    fn missing_clock_shows_placeholder_without_date() {
        let view = LockView::project(
            &LockSettings::default(),
            None,
            "carol",
            &PasswordBuffer::default(),
            Status::Authenticating,
            false,
        );
        assert_eq!(view.clock, "--:--");
        assert_eq!(view.date, "");
        assert_eq!(view.status, "Authenticating\u{2026}");
    }

    #[test]
    fn caps_lock_hint_fills_only_an_empty_status() {
        let project = |status, caps_lock| {
            LockView::project(
                &LockSettings::default(),
                None,
                "dave",
                &PasswordBuffer::default(),
                status,
                caps_lock,
            )
            .status
        };
        assert_eq!(project(Status::Idle, true), "Caps Lock is on");
        assert_eq!(project(Status::Idle, false), "");
        // An attempt status outranks the hint.
        assert_eq!(project(Status::Failed, true), "Authentication failed");
    }
}
