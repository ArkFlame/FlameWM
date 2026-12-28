//! Logout and power-off that first ask every application window to close (see
//! `flamewm_applications::session_exit`). The event loop polls the wait: while an exit is pending it
//! caps its sleep at `CLOSE_POLL`, so the WM keeps serving windows and handles their destroy events
//! in the meantime. Nothing sleeps here. A committed logout stops its launched applications on a
//! worker thread; the loop keeps serving until that worker reports them stopped.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use flamewm_api::session::PowerVerb;
use flamewm_applications::exit_offer::ExitOffer;
use flamewm_applications::session_exit::{
    self, ExitAction, ExitStep, ExitWait, OfferStep, WindowRole,
};
use flamewm_applications::session_teardown;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window};

use super::*;
use crate::classifier::WindowKind;

/// Where a logout or power request stands. `None` in `Wm::pending_exit` means no exit is in progress.
pub(super) enum PendingExit {
    /// Application windows were asked to close; the exit commits once they are gone or the wait ends.
    Closing(Closing),
    /// The wait was cancelled and its notice offers the forced exit while the offer lives.
    Offered(ExitOffer),
    /// A logout committed and its launched applications are stopping on a worker thread. The loop
    /// keeps serving until the receiver reports them stopped, then it ends.
    Stopping(Receiver<()>),
}

/// The waiting half of an exit: the request and the windows it waits on.
pub(super) struct Closing {
    wait: ExitWait,
    started: Instant,
    /// The role of each normal client in the exit, or None for a FlameWM component. Judged once per
    /// window, so a poll costs no round trip for a window it has already seen.
    judged: HashMap<Window, Option<WindowRole>>,
}

impl<C: Connection> Wm<'_, C> {
    /// Starts a logout or power request made since the last turn, then commits a pending exit once
    /// no application window is left. Returns true when the loop must end: a logout whose applications
    /// have stopped, or one whose stop could not run off the loop.
    pub(super) fn service_session_exit(&mut self) -> Result<bool, ReplyError> {
        if let Some(PendingExit::Stopping(stopped)) = &self.pending_exit {
            // The logout is already committed; a later request has nothing to change.
            let _ = take_request();
            return Ok(stopping_finished(stopped));
        }
        if let Some(action) = take_request() {
            self.begin_session_exit(action)?;
        }
        match self.poll_session_exit() {
            Some(ExitAction::Logout) => {
                flamewm_x11_desktop::commit_session_logout();
                self.window_config.borrow_mut().flush_now();
                Ok(self.stop_applications())
            }
            Some(ExitAction::Power(verb)) => {
                self.launch_power(verb);
                Ok(false)
            }
            None => Ok(false),
        }
    }

    /// Starts stopping the launched applications off the loop. Returns true when the loop may end now,
    /// which happens only if no worker thread could start and the applications were stopped here.
    fn stop_applications(&mut self) -> bool {
        match session_teardown::stop_launched_apps_in_background() {
            Ok(stopped) => {
                self.pending_exit = Some(PendingExit::Stopping(stopped));
                false
            }
            Err(error) => {
                eprintln!(
                    "flamewm: logout worker not started, stopping applications on the loop: {error}"
                );
                session_teardown::stop_launched_apps();
                true
            }
        }
    }

    /// The reactor wait, capped at `CLOSE_POLL` while an exit waits on windows or stops applications.
    pub(super) fn session_exit_wait(&self, wait: Option<Duration>) -> Option<Duration> {
        capped_exit_wait(self.pending_exit.is_some(), wait)
    }

    /// Asks every application window to close. A request while an exit already waits replaces its
    /// action and asks the windows still open again; the wait keeps its start and is never ended early
    /// by the request.
    fn begin_session_exit(&mut self, action: ExitAction) -> Result<(), ReplyError> {
        // A request during a forced-exit offer starts a new wait; dropping the offer closes its notice.
        let mut closing = match self.pending_exit.take() {
            None | Some(PendingExit::Offered(_)) => Closing {
                wait: ExitWait::new(action),
                started: Instant::now(),
                judged: HashMap::new(),
            },
            Some(PendingExit::Closing(mut closing)) => {
                closing.wait.request_again(action);
                closing
            }
            Some(stopping @ PendingExit::Stopping(_)) => {
                self.pending_exit = Some(stopping);
                return Ok(());
            }
        };
        let windows = self.windows_in_exit(&mut closing.judged);
        let asked = session_exit::windows_with_role(&windows, WindowRole::Asked);
        let unclosable = session_exit::windows_with_role(&windows, WindowRole::Unclosable);
        self.announce_exit(action, &asked, &unclosable);
        self.pending_exit = Some(PendingExit::Closing(closing));
        for window in asked {
            self.send_protocol(window, self.atoms.wm_delete_window)?;
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Shows the notices for an exit that starts or asks again: the windows asked to close, and the
    /// windows that cannot be asked, which the session stops without a save prompt.
    fn announce_exit(&self, action: ExitAction, asked: &[Window], unclosable: &[Window]) {
        if !asked.is_empty() {
            let (summary, body) =
                session_exit::pending_notice(action, &self.window_titles(asked));
            session_exit::notify(&summary, &body);
        }
        if !unclosable.is_empty() {
            let (summary, body) =
                session_exit::unclosable_notice(action, &self.window_titles(unclosable));
            session_exit::notify(&summary, &body);
        }
    }

    /// The titles of `windows` for a notice, in the order given. A window without a client is named
    /// generically.
    fn window_titles(&self, windows: &[Window]) -> Vec<String> {
        windows
            .iter()
            .map(|window| {
                self.clients.get(window).map_or_else(
                    || "an untitled window".to_owned(),
                    |client| client.title.to_string(),
                )
            })
            .collect()
    }

    /// One poll of a waiting exit or of its forced-exit offer. Returns the action once it may commit. A
    /// cancelled wait becomes an offer, which its notice's action can still commit; an offer that ends
    /// without a choice leaves nothing pending, so the next request starts afresh.
    fn poll_session_exit(&mut self) -> Option<ExitAction> {
        let mut closing = match self.pending_exit.take() {
            Some(PendingExit::Closing(closing)) => closing,
            Some(PendingExit::Offered(offer)) => return self.poll_offer(offer),
            other => {
                self.pending_exit = other;
                return None;
            }
        };
        let open = self.windows_in_exit(&mut closing.judged);
        match session_exit::exit_step(open.len(), closing.started.elapsed()) {
            ExitStep::Wait => {
                self.pending_exit = Some(PendingExit::Closing(closing));
                None
            }
            ExitStep::Proceed => Some(closing.wait.action),
            ExitStep::Cancel => {
                let open: Vec<Window> = open.iter().map(|&(window, _)| window).collect();
                let titles = self.window_titles(&open);
                eprintln!(
                    "flamewm: {} cancelled with {} window(s) open",
                    closing.wait.action.label(),
                    titles.len()
                );
                // The cancel notice offers the forced exit; later polls decide on that offer.
                if let Some(offer) = ExitOffer::show(closing.wait.action, &titles) {
                    self.pending_exit = Some(PendingExit::Offered(offer));
                }
                None
            }
        }
    }

    /// One poll of a forced-exit offer. A choice made while it lives commits the exit with the windows
    /// still open; the end of the offer drops it, which closes its notice.
    fn poll_offer(&mut self, offer: ExitOffer) -> Option<ExitAction> {
        match offer.step() {
            OfferStep::Wait => {
                self.pending_exit = Some(PendingExit::Offered(offer));
                None
            }
            OfferStep::Expire => None,
            OfferStep::Force => {
                let action = offer.action();
                eprintln!(
                    "flamewm: {} forced from its notice with windows open",
                    action.label()
                );
                Some(action)
            }
        }
    }

    /// The normal windows that hold the exit, each with its role, in no particular order. Docks,
    /// desktops and popups are not part of the exit. A window that cannot take a close request is
    /// `Unclosable`: it is never sent one (a close would destroy it), but it still holds the exit.
    fn windows_in_exit(
        &self,
        judged: &mut HashMap<Window, Option<WindowRole>>,
    ) -> Vec<(Window, WindowRole)> {
        judged.retain(|window, _| self.clients.contains_key(window));
        self.clients
            .iter()
            .filter(|(_, client)| client.kind == WindowKind::Normal)
            .filter_map(|(&window, _)| {
                let judged_role = *judged
                    .entry(window)
                    .or_insert_with(|| self.window_role(window));
                Some((window, judged_role?))
            })
            .collect()
    }

    /// The role of a normal client in the exit, or None for a FlameWM component.
    fn window_role(&self, window: Window) -> Option<WindowRole> {
        if self.is_component_client(window) {
            return None;
        }
        let closable = self
            .supports_protocol(window, self.atoms.wm_delete_window)
            .unwrap_or(false);
        Some(if closable {
            WindowRole::Asked
        } else {
            WindowRole::Unclosable
        })
    }

    /// Whether the client is one of FlameWM's own components, judged by its `_NET_WM_PID`.
    fn is_component_client(&self, window: Window) -> bool {
        self.client_pid(window)
            .ok()
            .flatten()
            .is_some_and(session_exit::is_component_pid)
    }

    /// The `_NET_WM_PID` of `window`, when the client sets it.
    fn client_pid(&self, window: Window) -> Result<Option<u32>, ReplyError> {
        let atom = self
            .conn
            .intern_atom(false, b"_NET_WM_PID")?
            .reply()?
            .atom;
        let reply = self
            .conn
            .get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1)?
            .reply()?;
        Ok(reply.value32().and_then(|mut pids| pids.next()))
    }

    /// Starts a committed power transition. Its exit status is reported by the reaper thread.
    fn launch_power(&self, verb: PowerVerb) {
        let action = ExitAction::Power(verb);
        let Some(plan) = flamewm_api::session::power_command(verb) else {
            eprintln!("flamewm: {} has no power command", action.label());
            return;
        };
        let mut command = std::process::Command::new(&plan.program);
        command.args(&plan.args);
        if let Err(error) = session_exit::spawn_power_command(&mut command, action) {
            eprintln!("flamewm: {error}");
        }
    }
}

/// The pending logout request, or else the pending power request.
fn take_request() -> Option<ExitAction> {
    if flamewm_x11_desktop::take_session_logout_request() {
        return Some(ExitAction::Logout);
    }
    flamewm_x11_desktop::take_session_power_request().map(ExitAction::Power)
}

/// Whether the worker that stops the applications has finished. It has when it reported, and also
/// when it ended without reporting (a panic drops its sender). Only an open, empty channel waits.
fn stopping_finished(stopped: &Receiver<()>) -> bool {
    !matches!(stopped.try_recv(), Err(TryRecvError::Empty))
}

/// Caps the reactor wait at `CLOSE_POLL` while an exit waits on windows, so its poll runs on time
/// even when no X event arrives. Without an exit the wait is returned unchanged.
fn capped_exit_wait(exit_pending: bool, wait: Option<Duration>) -> Option<Duration> {
    if !exit_pending {
        return wait;
    }
    Some(wait.map_or(session_exit::CLOSE_POLL, |wait| {
        wait.min(session_exit::CLOSE_POLL)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_exit_leaves_the_wait_alone() {
        assert_eq!(capped_exit_wait(false, None), None);
        assert_eq!(
            capped_exit_wait(false, Some(Duration::from_secs(5))),
            Some(Duration::from_secs(5))
        );
    }

    #[test]
    fn pending_exit_caps_an_unbounded_or_long_wait_at_the_poll_interval() {
        assert_eq!(capped_exit_wait(true, None), Some(session_exit::CLOSE_POLL));
        assert_eq!(
            capped_exit_wait(true, Some(Duration::from_secs(5))),
            Some(session_exit::CLOSE_POLL)
        );
    }

    #[test]
    fn pending_exit_keeps_a_shorter_wait() {
        let short = Duration::from_millis(10);
        assert_eq!(capped_exit_wait(true, Some(short)), Some(short));
    }

    #[test]
    fn stopping_waits_while_the_worker_runs_and_ends_when_it_reports_or_dies() {
        let (done, stopped) = std::sync::mpsc::channel::<()>();
        assert!(!stopping_finished(&stopped));
        done.send(()).expect("worker reports");
        assert!(stopping_finished(&stopped));

        let (dropped, gone) = std::sync::mpsc::channel::<()>();
        drop(dropped);
        assert!(stopping_finished(&gone));
    }
}
