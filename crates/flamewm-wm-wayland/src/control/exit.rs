//! Logout and power-off that first ask every application window to close (see
//! `flamewm_applications::session_exit`). The wait is a calloop timer that polls the windows, so the
//! compositor loop keeps serving clients while they answer. Nothing blocks here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use flamewm_applications::exit_offer::ExitOffer;
use flamewm_applications::session_exit::{
    self, ExitAction, ExitStep, ExitWait, OfferStep, WindowRole,
};
use smithay::reexports::calloop::LoopSignal;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::Resource;

use crate::model::WindowId;
use crate::state::State;

/// The exit in progress. At most one exists at a time: either application windows are being waited on,
/// or a cancelled wait's notice offers the forced exit until the offer ends.
#[derive(Debug)]
pub(crate) enum PendingExit {
    /// Application windows were asked to close; the exit commits once they are gone or the wait ends.
    Closing { wait: ExitWait, started: Instant },
    /// The wait was cancelled. The notice offers the forced exit while the offer lives.
    Offered(ExitOffer),
}

/// Set once a logout is committed. A later logout is ignored, as the stop guard that preceded this
/// module ignored it.
static LOGOUT_COMMITTED: AtomicBool = AtomicBool::new(false);

/// Asks every application window to close and arms the poll. A request made while an exit already
/// waits replaces its action and asks the windows still open again; the wait keeps its start and is
/// never ended early by the request. A request after a logout committed is ignored.
pub(crate) fn begin(state: &mut State, action: ExitAction) {
    if LOGOUT_COMMITTED.load(Ordering::SeqCst) {
        return;
    }
    // A request during a forced-exit offer starts a new wait. Replacing the offer drops it, so its
    // notice closes and its choice can no longer end the session.
    let first = !matches!(state.pending_exit, Some(PendingExit::Closing { .. }));
    if first {
        state.pending_exit = Some(PendingExit::Closing {
            wait: ExitWait::new(action),
            started: Instant::now(),
        });
    } else if let Some(PendingExit::Closing { wait, .. }) = state.pending_exit.as_mut() {
        wait.request_again(action);
    }
    let windows = exit_windows(state);
    let asked = session_exit::windows_with_role(&windows, WindowRole::Asked);
    let unclosable = session_exit::windows_with_role(&windows, WindowRole::Unclosable);
    announce(state, action, &asked, &unclosable);
    for id in asked {
        request_close(state, id);
    }
    if !first {
        return;
    }
    // The first poll runs on the next loop turn, so a window that closes at once is seen then.
    let armed = state.loop_handle.insert_source(
        Timer::from_duration(Duration::ZERO),
        |_, (), state: &mut State| poll(state),
    );
    if armed.is_err() {
        state.pending_exit = None;
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: {} not started: the exit poll could not be armed",
            action.label()
        );
    }
}

/// Shows the notices for an exit that starts or asks again: the windows asked to close, and the
/// windows that cannot be asked, which the session stops without a save prompt.
fn announce(state: &State, action: ExitAction, asked: &[WindowId], unclosable: &[WindowId]) {
    if !asked.is_empty() {
        let (summary, body) = session_exit::pending_notice(action, &window_titles(state, asked));
        session_exit::notify(&summary, &body);
    }
    if !unclosable.is_empty() {
        let (summary, body) =
            session_exit::unclosable_notice(action, &window_titles(state, unclosable));
        session_exit::notify(&summary, &body);
    }
}

/// The titles of `ids` for a notice, in the order given. A window without a title is named generically.
fn window_titles(state: &State, ids: &[WindowId]) -> Vec<String> {
    ids.iter()
        .map(|id| {
            state
                .titles
                .get(id)
                .cloned()
                .unwrap_or_else(|| "an untitled window".to_owned())
        })
        .collect()
}

/// One poll of the pending exit. Returns `Drop` once the exit committed or was cancelled.
fn poll(state: &mut State) -> TimeoutAction {
    let Some(PendingExit::Closing { wait, started }) = state.pending_exit.as_ref() else {
        return TimeoutAction::Drop;
    };
    let (action, elapsed) = (wait.action, started.elapsed());
    let open = exit_windows(state);
    match session_exit::exit_step(open.len(), elapsed) {
        ExitStep::Wait => TimeoutAction::ToDuration(session_exit::CLOSE_POLL),
        ExitStep::Proceed => {
            state.pending_exit = None;
            commit(state, action);
            TimeoutAction::Drop
        }
        ExitStep::Cancel => {
            state.pending_exit = None;
            let open: Vec<WindowId> = open.iter().map(|&(id, _)| id).collect();
            let titles = window_titles(state, &open);
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: {} cancelled with {} window(s) open",
                action.label(),
                titles.len()
            );
            if let Some(offer) = ExitOffer::show(action, &titles) {
                arm_offer(state, offer);
            }
            TimeoutAction::Drop
        }
    }
}

/// Holds a forced-exit offer and arms the poll that decides it. The poll carries the offer's serial, so
/// a timer left over from an earlier offer ends without acting.
fn arm_offer(state: &mut State, offer: ExitOffer) {
    let serial = offer.serial();
    state.pending_exit = Some(PendingExit::Offered(offer));
    let armed = state.loop_handle.insert_source(
        Timer::from_duration(session_exit::CLOSE_POLL),
        move |_, (), state: &mut State| poll_offer(state, serial),
    );
    if armed.is_err() {
        // Dropping the offer ends it, and its reader closes the notice.
        state.pending_exit = None;
        flamewm_api::diag_eprintln!("flamewm-wayland: forced exit offer not armed");
    }
}

/// One poll of the forced-exit offer. A choice made while the offer lives commits the exit with the
/// windows still open; the end of the offer drops it without an exit.
fn poll_offer(state: &mut State, serial: u64) -> TimeoutAction {
    let Some(PendingExit::Offered(offer)) = state.pending_exit.as_ref() else {
        return TimeoutAction::Drop;
    };
    if offer.serial() != serial {
        return TimeoutAction::Drop;
    }
    match offer.step() {
        OfferStep::Wait => TimeoutAction::ToDuration(session_exit::CLOSE_POLL),
        OfferStep::Expire => {
            state.pending_exit = None;
            TimeoutAction::Drop
        }
        OfferStep::Force => {
            let action = offer.action();
            state.pending_exit = None;
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: {} forced from its notice with windows open",
                action.label()
            );
            commit(state, action);
            TimeoutAction::Drop
        }
    }
}

/// Commits an exit whose windows are gone. A logout stops the launched applications off the
/// compositor thread and then ends the loop; a power transition runs its command.
fn commit(state: &mut State, action: ExitAction) {
    match action {
        ExitAction::Logout => {
            if LOGOUT_COMMITTED.swap(true, Ordering::SeqCst) {
                return;
            }
            // The marker is written only now, so a cancelled logout leaves no sign for the wrapper.
            super::session::record_intentional_logout();
            stop_apps_then_loop(state.loop_signal.clone());
        }
        ExitAction::Power(verb) => {
            let Some(plan) = flamewm_api::session::power_command(verb) else {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: {} has no power command",
                    action.label()
                );
                return;
            };
            let mut command = std::process::Command::new(&plan.program);
            command.args(&plan.args);
            if let Err(error) = session_exit::spawn_power_command(&mut command, action) {
                flamewm_api::diag_eprintln!("flamewm-wayland: {error}");
            }
        }
    }
}

/// Stops launched apps off the compositor thread, then ends the loop. The loop keeps serving
/// Wayland and `XWayland` meanwhile, so apps can exit at once and the watchdog stays fed.
fn stop_apps_then_loop(signal: LoopSignal) {
    let done = signal.clone();
    let worker = std::thread::Builder::new()
        .name("flamewm-logout".into())
        .spawn(move || {
            flamewm_applications::session_teardown::stop_launched_apps();
            done.stop();
            done.wakeup();
        });
    if let Err(error) = worker {
        flamewm_api::diag_eprintln!("flamewm-wayland: logout worker failed: {error}");
        signal.stop();
    }
}

/// The managed windows that hold the exit, each with its role: every window a close request reaches
/// (`Asked`), and every X11 window that cannot take one (`Unclosable`). `FlameWM`'s own components are
/// in neither.
fn exit_windows(state: &State) -> Vec<(WindowId, WindowRole)> {
    state
        .model
        .managed()
        .iter()
        .filter_map(|window| exit_role(state, window.id).map(|role| (window.id, role)))
        .collect()
}

/// How a managed window takes the exit, or None for a `FlameWM` component, which the exit leaves alone.
/// An X11 window that does not list `WM_DELETE_WINDOW` is `Unclosable`: smithay destroys such a window
/// on close, so it is never sent one, but it still holds the exit until it closes or the grace cancels.
fn exit_role(state: &State, id: WindowId) -> Option<WindowRole> {
    if let Some(top) = state.toplevel(id) {
        let component = top
            .wl_surface()
            .client()
            .and_then(|client| client.get_credentials(&state.display).ok())
            .and_then(|credentials| u32::try_from(credentials.pid).ok())
            .is_some_and(session_exit::is_component_pid);
        return (!component).then_some(WindowRole::Asked);
    }
    let window = state.x11_window(id)?;
    if window.pid().is_some_and(session_exit::is_component_pid) {
        return None;
    }
    Some(if window.supports_delete_window() {
        WindowRole::Asked
    } else {
        WindowRole::Unclosable
    })
}

/// Sends the close request to an `Asked` window: `xdg_toplevel.close`, or `WM_DELETE_WINDOW` for an
/// X11 window that lists it.
fn request_close(state: &State, id: WindowId) {
    if let Some(top) = state.toplevel(id) {
        top.send_close();
    } else if let Some(window) = state.x11_window(id) {
        let _ = window.close();
    }
}
