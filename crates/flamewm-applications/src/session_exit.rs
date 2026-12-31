//! Logout and power-off that first ask every application window to close.
//!
//! Shape follows Plasma's `ksmserver` (`logout.cpp`): clients are asked to quit before anything is
//! killed. ksmserver proceeds after its client timeout; `FlameWM` cancels instead, because it has no
//! save protocol and a window still open at the grace may hold unsaved work. The session stays up,
//! the user is told which windows stayed open, and nothing is killed on that path. A request repeated
//! during the wait never ends it early: it asks the open windows again and names them in a fresh
//! notice. Only the cancel notice's own action ends it with the windows still open: a click on
//! "Log out anyway" (or the matching power label) inside [`FORCE_OFFER`] commits at once. See
//! [`crate::exit_offer`] for the notice and [`offer_step`] for the decision.
//!
//! The compositors own the window side (`xdg_toplevel.close` on Wayland, `WM_DELETE_WINDOW` on X11).
//! They poll [`exit_step`] from a timer or from their event loop, so the wait never blocks a loop.
//! [`spawn_power_command`] reports a power transition that logind refuses instead of dropping its
//! exit status.
//!
//! Only after the windows are gone does the compositor stop the launched applications, through
//! [`crate::session_teardown::stop_launched_apps_in_background`] so its loop keeps serving meanwhile.
//! `FlameWM`'s own components (the desktop, the shell and the on-screen keyboard) are never asked to
//! close; see [`is_component_executable`].

use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::Duration;

use flamewm_api::session::PowerVerb;
use flamewm_api::{ErrorCode, FlameError, FlameResult};

/// How long application windows get to close after the close requests. Plasma's default client
/// timeout (`clientShutdownTimeoutSecs`, 15 s).
pub const CLOSE_GRACE: Duration = Duration::from_secs(15);

/// How often an exit that is waiting on windows checks them again. A timer, never a sleep.
pub const CLOSE_POLL: Duration = Duration::from_millis(100);

/// How long the forced-exit offer stays live after its cancel notice is shown. A choice made after
/// this is ignored, and the notice expires with it.
pub const FORCE_OFFER: Duration = Duration::from_secs(30);

/// [`FORCE_OFFER`] in the milliseconds a notification server takes as the notice's expiry.
pub const FORCE_OFFER_EXPIRE_MS: i32 = 30_000;

/// Action key of the forced exit on the cancel notice, echoed back on `ActionInvoked`.
pub const FORCE_KEY: &str = "force-exit";

/// The session exit a user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitAction {
    /// End the compositor and return to the session wrapper.
    Logout,
    /// Run a power transition through logind (or the classic tool) after the windows close.
    Power(PowerVerb),
}

impl ExitAction {
    /// The name the user sees in notices.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Logout => "Logout",
            Self::Power(PowerVerb::Reboot) => "Restart",
            Self::Power(PowerVerb::Poweroff) => "Shut down",
            Self::Power(PowerVerb::Suspend) => "Suspend",
            Self::Power(PowerVerb::Hibernate) => "Hibernate",
        }
    }

    /// The cancel notice's action that ends the exit now, with the windows still open.
    #[must_use]
    pub fn force_label(self) -> &'static str {
        match self {
            Self::Logout => "Log out anyway",
            Self::Power(PowerVerb::Reboot) => "Restart anyway",
            Self::Power(PowerVerb::Poweroff) => "Shut down anyway",
            Self::Power(PowerVerb::Suspend) => "Suspend anyway",
            Self::Power(PowerVerb::Hibernate) => "Hibernate anyway",
        }
    }
}

/// What one poll of a forced-exit offer decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferStep {
    /// The offer is live and the forced action has not been chosen.
    Wait,
    /// The forced action was chosen while the offer was live: commit the exit now, windows or not.
    Force,
    /// The offer ran out, or the choice arrived too late: drop it and commit nothing.
    Expire,
}

/// Decides one poll of a forced-exit offer. `clicked` records that the forced action was chosen and
/// `elapsed` is the time since the cancel notice was shown. A choice counts only inside
/// [`FORCE_OFFER`], so an action left on screen never ends the session later.
#[must_use]
pub fn offer_step(clicked: bool, elapsed: Duration) -> OfferStep {
    if elapsed >= FORCE_OFFER {
        OfferStep::Expire
    } else if clicked {
        OfferStep::Force
    } else {
        OfferStep::Wait
    }
}

/// What one poll of a waiting exit decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStep {
    /// Application windows are still open and the grace has not run out.
    Wait,
    /// No application window is open: stop the applications and commit the exit.
    Proceed,
    /// The grace ran out with windows open: keep the session and report them.
    Cancel,
}

/// Decides one poll. `open` counts the application windows still on screen and `elapsed` is the time
/// since the first request went out. Only the windows closing ends the wait early; a window still open
/// at the grace cancels it. No repeated request can end the wait, so a window with unsaved work is
/// never stopped by this path.
#[must_use]
pub fn exit_step(open: usize, elapsed: Duration) -> ExitStep {
    if open == 0 {
        ExitStep::Proceed
    } else if elapsed >= CLOSE_GRACE {
        ExitStep::Cancel
    } else {
        ExitStep::Wait
    }
}

/// How a window that belongs to the exit takes it. Both roles hold the exit open until the window
/// closes; they differ in whether it gets a close request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRole {
    /// The window takes a close request, and the exit waits until it closes.
    Asked,
    /// The window cannot take a close request (an X11 window without `WM_DELETE_WINDOW`: a close would
    /// destroy it). It is never sent one, but it still holds the exit, so a cancel names it.
    Unclosable,
}

/// The windows in `windows` that play `role`, in the order given.
#[must_use]
pub fn windows_with_role<T: Copy>(windows: &[(T, WindowRole)], role: WindowRole) -> Vec<T> {
    windows
        .iter()
        .filter(|(_, window_role)| *window_role == role)
        .map(|(window, _)| *window)
        .collect()
}

/// An exit that asked the windows to close and is waiting for them. Both compositors keep one while
/// they wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitWait {
    /// The action to commit once the wait ends.
    pub action: ExitAction,
}

impl ExitWait {
    /// A new wait for `action`.
    #[must_use]
    pub const fn new(action: ExitAction) -> Self {
        Self { action }
    }

    /// Records a request made while this exit waits. The newest action replaces the pending one. The
    /// caller keeps the wait's start, so repeated requests cannot extend the grace.
    pub fn request_again(&mut self, action: ExitAction) {
        self.action = action;
    }
}

/// The name of the windows in a notice, or a generic name when none has a title.
fn window_names(titles: &[String]) -> String {
    if titles.is_empty() {
        "an application window".to_owned()
    } else {
        titles.join(", ")
    }
}

/// The summary and body of the notice that cancels an exit. `open` lists the windows that stayed
/// open, by title. The notice also carries the forced action (see [`ExitAction::force_label`]), which
/// the body names so a notice without action buttons still says how to end the exit now.
#[must_use]
pub fn cancelled_notice(action: ExitAction, open: &[String]) -> (String, String) {
    let summary = format!("{} cancelled", action.label());
    let body = format!(
        "{} did not close. Save your work, then try again. \"{}\" ends it now without waiting; unsaved changes in open windows are lost.",
        window_names(open),
        action.force_label()
    );
    (summary, body)
}

/// The summary and body of the notice shown when an exit starts waiting on `asked` windows, and again
/// when a repeated request re-asks them. It names the windows still open, so the user knows what to save.
#[must_use]
pub fn pending_notice(action: ExitAction, asked: &[String]) -> (String, String) {
    let summary = format!("{} waiting", action.label());
    let body = format!(
        "Asking {} to close. Save any open work. {} waits for them, and is cancelled if they are still open after {} seconds.",
        window_names(asked),
        action.label(),
        CLOSE_GRACE.as_secs()
    );
    (summary, body)
}

/// The summary and body of the notice for windows that cannot be asked to close. They keep the session
/// up until they close, so the user is told to close them, and to save their work first.
#[must_use]
pub fn unclosable_notice(action: ExitAction, titles: &[String]) -> (String, String) {
    let summary = format!("{}: some windows cannot be asked to close", action.label());
    let body = format!(
        "These windows cannot be asked to close, so they keep the session up until they close: {}. Save their work, then close them.",
        window_names(titles)
    );
    (summary, body)
}

/// Whether an executable file name belongs to `FlameWM`'s own components, which are never asked to
/// close and never counted as open application windows.
#[must_use]
pub fn is_component_executable(name: &str) -> bool {
    matches!(name, "flamewm-desktop" | "flamewm-shell" | "flamewm-osk")
}

/// The executable's file name from a path read through `/proc/<pid>/exe`. The kernel appends
/// ` (deleted)` once a binary is replaced on disk; that suffix is dropped so an updated shell still
/// counts as a component.
#[must_use]
pub fn executable_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    Some(name.trim_end_matches(" (deleted)").to_owned())
}

/// Whether the process `pid` runs one of `FlameWM`'s own components. A pid that cannot be read is
/// not a component, so an unknown window is treated as an application.
#[must_use]
pub fn is_component_pid(pid: u32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|path| executable_name(&path))
        .is_some_and(|name| is_component_executable(&name))
}

/// The summary and body of the notice for a power command that exited unsuccessfully (a refusal by
/// logind, for example). None for a successful exit.
#[must_use]
pub fn refusal_notice(action: ExitAction, status: ExitStatus) -> Option<(String, String)> {
    if status.success() {
        return None;
    }
    let how = match status.code() {
        Some(code) => format!("exit status {code}"),
        None => "a signal".to_owned(),
    };
    Some((
        format!("{} refused", action.label()),
        format!(
            "The system did not carry out the request ({how}). Check the session log for the reason."
        ),
    ))
}

/// Shows a notice through the notification service the shell hosts. Best effort: a notice that
/// cannot be sent is logged and dropped.
pub fn notify(summary: &str, body: &str) {
    let mut command = Command::new("dbus-send");
    command.args(crate::launch_watch::notification_args(summary, body));
    if let Err(error) = crate::spawn_reaped(&mut command) {
        eprintln!("flamewm: notice '{summary}' not shown: {error}");
    }
}

/// Starts a power command and reports its exit. The child is reaped on a detached thread, which
/// shows a notice when the command exits unsuccessfully. The call itself never waits.
pub fn spawn_power_command(command: &mut Command, action: ExitAction) -> FlameResult<()> {
    let mut child = command.spawn().map_err(|error| {
        FlameError::new(
            ErrorCode::IoFailure,
            format!("{} launch failed: {error}", action.label()),
        )
    })?;
    let reaper = std::thread::Builder::new()
        .name("flamewm-power-reaper".into())
        .spawn(move || match child.wait() {
            Ok(status) => {
                if let Some((summary, body)) = refusal_notice(action, status) {
                    eprintln!("flamewm: {summary}: {body}");
                    notify(&summary, &body);
                }
            }
            Err(error) => eprintln!("flamewm: waiting for {} failed: {error}", action.label()),
        });
    if let Err(error) = reaper {
        // The closure, and with it the child handle, was dropped: the command ran but is not reaped.
        eprintln!("flamewm: {} exit not reported: {error}", action.label());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn exit_waits_for_windows_then_proceeds_or_cancels_at_the_grace() {
        let grace = CLOSE_GRACE;
        assert_eq!(exit_step(0, Duration::ZERO), ExitStep::Proceed);
        assert_eq!(exit_step(0, grace * 2), ExitStep::Proceed);
        assert_eq!(exit_step(1, Duration::ZERO), ExitStep::Wait);
        assert_eq!(
            exit_step(3, grace.checked_sub(Duration::from_millis(1)).unwrap()),
            ExitStep::Wait
        );
        assert_eq!(exit_step(1, grace), ExitStep::Cancel);
        assert_eq!(exit_step(2, grace * 3), ExitStep::Cancel);
    }

    #[test]
    fn a_repeated_request_keeps_waiting_and_replaces_the_action() {
        let mut wait = ExitWait::new(ExitAction::Logout);
        assert_eq!(exit_step(2, Duration::ZERO), ExitStep::Wait);
        wait.request_again(ExitAction::Power(PowerVerb::Poweroff));
        assert_eq!(wait.action, ExitAction::Power(PowerVerb::Poweroff));
        // The request did not end the wait: the windows still decide.
        assert_eq!(exit_step(2, Duration::ZERO), ExitStep::Wait);
        assert_eq!(
            exit_step(
                2,
                CLOSE_GRACE.checked_sub(Duration::from_millis(1)).unwrap()
            ),
            ExitStep::Wait
        );
        assert_eq!(exit_step(2, CLOSE_GRACE), ExitStep::Cancel);
    }

    #[test]
    fn grace_matches_plasma_default_and_the_poll_is_short() {
        assert_eq!(CLOSE_GRACE, Duration::from_secs(15));
        assert!(CLOSE_POLL < CLOSE_GRACE);
    }

    #[test]
    fn cancelled_notice_names_the_windows_that_stayed_open() {
        let open = vec!["Notes".to_owned(), "Draft".to_owned()];
        let (summary, body) = cancelled_notice(ExitAction::Logout, &open);
        assert_eq!(summary, "Logout cancelled");
        assert_eq!(
            body,
            "Notes, Draft did not close. Save your work, then try again. \"Log out anyway\" ends it now without waiting; unsaved changes in open windows are lost."
        );
    }

    #[test]
    fn cancelled_notice_has_a_fallback_when_no_title_is_known() {
        let (summary, body) = cancelled_notice(ExitAction::Power(PowerVerb::Reboot), &[]);
        assert_eq!(summary, "Restart cancelled");
        assert!(body.starts_with("an application window did not close"));
        assert!(body.contains("\"Restart anyway\""), "{body}");
    }

    #[test]
    fn every_action_has_its_own_forced_label() {
        assert_eq!(ExitAction::Logout.force_label(), "Log out anyway");
        assert_eq!(
            ExitAction::Power(PowerVerb::Reboot).force_label(),
            "Restart anyway"
        );
        assert_eq!(
            ExitAction::Power(PowerVerb::Poweroff).force_label(),
            "Shut down anyway"
        );
        assert_eq!(
            ExitAction::Power(PowerVerb::Suspend).force_label(),
            "Suspend anyway"
        );
        assert_eq!(
            ExitAction::Power(PowerVerb::Hibernate).force_label(),
            "Hibernate anyway"
        );
    }

    #[test]
    fn a_forced_choice_counts_only_while_the_offer_is_live() {
        let live = FORCE_OFFER.checked_sub(Duration::from_millis(1)).unwrap();
        assert_eq!(offer_step(false, Duration::ZERO), OfferStep::Wait);
        assert_eq!(offer_step(false, live), OfferStep::Wait);
        assert_eq!(offer_step(true, Duration::ZERO), OfferStep::Force);
        assert_eq!(offer_step(true, live), OfferStep::Force);
        // A notice left on screen after its life never forces the exit.
        assert_eq!(offer_step(true, FORCE_OFFER), OfferStep::Expire);
        assert_eq!(offer_step(false, FORCE_OFFER * 4), OfferStep::Expire);
    }

    #[test]
    fn the_notice_expiry_matches_the_offer_life() {
        assert_eq!(
            Duration::from_millis(u64::try_from(FORCE_OFFER_EXPIRE_MS).unwrap_or(0)),
            FORCE_OFFER
        );
    }

    #[test]
    fn unclosable_notice_names_the_windows_and_asks_the_user_to_close_them() {
        let titles = vec!["Old tool".to_owned()];
        let (summary, body) = unclosable_notice(ExitAction::Logout, &titles);
        assert_eq!(summary, "Logout: some windows cannot be asked to close");
        assert!(body.contains("Old tool"), "{body}");
        assert!(
            body.ends_with("Save their work, then close them."),
            "{body}"
        );
    }

    #[test]
    fn windows_with_role_keeps_only_the_requested_role_in_order() {
        let windows = [
            (1_u32, WindowRole::Asked),
            (2, WindowRole::Unclosable),
            (3, WindowRole::Asked),
        ];
        assert_eq!(windows_with_role(&windows, WindowRole::Asked), vec![1, 3]);
        assert_eq!(windows_with_role(&windows, WindowRole::Unclosable), vec![2]);
        assert_eq!(windows_with_role::<u32>(&[], WindowRole::Asked).len(), 0);
    }

    #[test]
    fn power_labels_name_the_user_visible_action() {
        assert_eq!(ExitAction::Power(PowerVerb::Poweroff).label(), "Shut down");
        assert_eq!(ExitAction::Power(PowerVerb::Reboot).label(), "Restart");
        assert_eq!(ExitAction::Power(PowerVerb::Suspend).label(), "Suspend");
        assert_eq!(ExitAction::Power(PowerVerb::Hibernate).label(), "Hibernate");
        assert_eq!(ExitAction::Logout.label(), "Logout");
    }

    #[test]
    fn pending_notice_names_the_open_windows_and_never_offers_a_forced_exit() {
        let (summary, body) = pending_notice(
            ExitAction::Power(PowerVerb::Poweroff),
            &["Notes".to_owned()],
        );
        assert_eq!(summary, "Shut down waiting");
        assert_eq!(
            body,
            "Asking Notes to close. Save any open work. Shut down waits for them, and is cancelled if they are still open after 15 seconds."
        );
        let titles = ["Notes".to_owned(), "Draft".to_owned()];
        let (_, plural) = pending_notice(ExitAction::Logout, &titles);
        assert!(
            plural.starts_with("Asking Notes, Draft to close."),
            "{plural}"
        );
        assert!(!plural.contains("again"), "{plural}");
    }

    #[test]
    fn a_refused_suspend_is_named_in_its_notice() {
        let (summary, _) = refusal_notice(
            ExitAction::Power(PowerVerb::Suspend),
            ExitStatus::from_raw(1 << 8),
        )
        .expect("a failed suspend is reported");
        assert_eq!(summary, "Suspend refused");
    }

    #[test]
    fn only_flamewm_own_components_are_exempt_from_the_close_request() {
        assert!(is_component_executable("flamewm-desktop"));
        assert!(is_component_executable("flamewm-shell"));
        assert!(is_component_executable("flamewm-osk"));
        assert!(!is_component_executable("flamewm-explorer"));
        assert!(!is_component_executable("firefox"));
        assert!(!is_component_executable("flamewm-shell-helper"));
    }

    #[test]
    fn replaced_binaries_keep_their_component_name() {
        let path = Path::new("/usr/bin/flamewm-shell (deleted)");
        assert_eq!(executable_name(path).as_deref(), Some("flamewm-shell"));
        let plain = Path::new("/usr/bin/gedit");
        assert_eq!(executable_name(plain).as_deref(), Some("gedit"));
    }

    #[test]
    fn a_successful_power_command_is_not_reported() {
        assert_eq!(
            refusal_notice(ExitAction::Logout, ExitStatus::from_raw(0)),
            None
        );
    }

    #[test]
    fn a_refused_power_command_reports_its_exit_status() {
        // A raw wait status of `exit 1` is the code in the high byte.
        let refused = refusal_notice(
            ExitAction::Power(PowerVerb::Poweroff),
            ExitStatus::from_raw(1 << 8),
        );
        let (summary, body) = refused.expect("a failed exit is reported");
        assert_eq!(summary, "Shut down refused");
        assert!(body.contains("exit status 1"), "{body}");
    }

    #[test]
    fn a_power_command_killed_by_a_signal_is_reported_too() {
        let killed = refusal_notice(
            ExitAction::Power(PowerVerb::Reboot),
            ExitStatus::from_raw(9),
        );
        let (summary, body) = killed.expect("a signal exit is reported");
        assert_eq!(summary, "Restart refused");
        assert!(body.contains("a signal"), "{body}");
    }

    #[test]
    fn spawn_power_command_returns_before_the_command_exits() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        assert!(spawn_power_command(&mut command, ExitAction::Logout).is_ok());
    }

    #[test]
    fn spawn_power_command_reports_a_missing_program() {
        let mut command = Command::new("/nonexistent/flamewm-power-tool");
        assert!(spawn_power_command(&mut command, ExitAction::Power(PowerVerb::Reboot)).is_err());
    }
}
