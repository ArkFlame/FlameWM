//! `RandR`- and lid-driven display layout adaptation.
//!
//! The saved layout is keyed by the connected output set and the lid state, so the layout is
//! re-planned only when one of those changes. A rotation, mode or position changed on the same
//! set is the user's arrangement and is never overwritten, and events caused by this watcher's
//! own `xrandr` run compare equal to the key it just handled, so they cannot loop.
//!
//! The wait is one blocking `poll` over the session's X connection and the `UPower` bus. It times
//! out only at the provider's next deadline (a reconnect or a lost reply), never on a fixed tick.
//! The lid comes from `UPower` `LidIsClosed` alone, the same reader the window manager uses; only
//! its change signals wake this watcher.

use super::*;
use flamewm_api::ports::FdEvents;
use flamewm_integrations_linux::PowerProvider;
use flamewm_reactor::BorrowedRawFd;
use flamewm_session_core::display_layout::{self, DisplayQuery, LidState};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

/// Connected output set plus lid state: the key that selects a saved layout.
type TopologyKey = (Vec<String>, bool);

/// Starts the watcher once the window manager is ready and the login restore already ran.
pub(super) fn spawn() {
    if let Err(error) = thread::Builder::new()
        .name("display-layout".to_owned())
        .spawn(run)
    {
        flamewm_api::diag_eprintln!(
            "{SESSION_LOG_PREFIX}: display layout watcher not started: {error}"
        );
    }
}

fn run() {
    let (connection, screen_num) = match x11rb::connect(None) {
        Ok(pair) => pair,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "{SESSION_LOG_PREFIX}: display layout watcher has no X connection: {error}"
            );
            return;
        }
    };
    let Some(root) = connection
        .setup()
        .roots
        .get(screen_num)
        .map(|screen| screen.root)
    else {
        return;
    };
    let selected = connection
        .randr_select_input(
            root,
            randr::NotifyMask::SCREEN_CHANGE
                | randr::NotifyMask::OUTPUT_CHANGE
                | randr::NotifyMask::CRTC_CHANGE,
        )
        .map_err(|error| error.to_string())
        .and_then(|cookie| cookie.check().map_err(|error| error.to_string()));
    if let Err(error) = selected {
        flamewm_api::diag_eprintln!(
            "{SESSION_LOG_PREFIX}: display layout watcher cannot select RandR events: {error}"
        );
        return;
    }
    // Without a UPower connection the lid stays unknown and only RandR changes adapt the layout.
    let mut power = match PowerProvider::connect() {
        Ok(power) => Some(power),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "{SESSION_LOG_PREFIX}: display layout watcher has no lid source: {error}"
            );
            None
        }
    };
    if let Some(power) = power.as_mut() {
        power.start();
    }
    let mut lid = power.as_ref().and_then(PowerProvider::lid_closed);
    // The login restore already applied the current set and lid; only a later change adapts.
    let mut handled = topology_key(&current_state(lid));
    loop {
        // Events the X connection already buffered do not make its socket readable again, so they
        // are drained first. A change found here skips the wait and is applied at once.
        let Some(mut changed) = drain_randr(&connection) else {
            return;
        };
        if !changed {
            // Due reconnects and lost replies are acted on before the wait arms the next deadline.
            if let Some(power) = power.as_mut() {
                power.tick(std::time::Instant::now());
            }
            match wait_for_wake(&connection, power.as_ref()) {
                None => return,
                Some(BusWake::Quiet) => {}
                Some(BusWake::Ready) => {
                    if let Some(power) = power.as_mut() {
                        // A failed bus read is logged by the provider, which then drops its pump.
                        let _ = power.on_ready();
                    }
                }
                // A hung-up bus stays readable forever, so the provider drops it to the silent
                // dormant fd and re-arms its reconnect. The last lid reading is kept.
                Some(BusWake::Hangup) => {
                    if let Some(power) = power.as_mut() {
                        power.drop_bus();
                    }
                }
            }
            let Some(after_wait) = drain_randr(&connection) else {
                return;
            };
            changed = after_wait;
        }
        let now = power.as_ref().map_or(lid, PowerProvider::lid_closed);
        let lid_moved = now != lid;
        lid = now;
        if !changed && !lid_moved {
            continue;
        }
        let state = current_state(lid);
        let key = topology_key(&state);
        if key != handled {
            handled = key;
            apply(&state);
        }
    }
}

/// Drains every queued X event without blocking. `Some(true)` when a `RandR` change was among them;
/// `None` when the connection is gone.
fn drain_randr(connection: &RustConnection) -> Option<bool> {
    let mut randr = false;
    loop {
        match connection.poll_for_event() {
            Ok(Some(Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_))) => randr = true,
            Ok(Some(_)) => {}
            Ok(None) => return Some(randr),
            Err(_) => return None,
        }
    }
}

/// What woke the watcher on the `UPower` side of the wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BusWake {
    /// The bus was not among the ready descriptors.
    Quiet,
    /// The bus has traffic to read or room to write.
    Ready,
    /// The bus hung up or failed.
    Hangup,
}

/// Blocks until the X socket or the `UPower` bus is ready. `None` when the X connection is gone or
/// the wait itself fails.
fn wait_for_wake(connection: &RustConnection, power: Option<&PowerProvider>) -> Option<BusWake> {
    let bus = power.map(PowerProvider::watch);
    let bus_fd = bus.map(|watch| BorrowedRawFd(watch.fd));
    let bus_flags = if bus.is_some_and(|watch| watch.events.contains(FdEvents::WRITABLE)) {
        PollFlags::IN | PollFlags::OUT
    } else {
        PollFlags::IN
    };
    let mut fds = vec![PollFd::new(connection.stream(), PollFlags::IN)];
    if let Some(fd) = bus_fd.as_ref() {
        fds.push(PollFd::new(fd, bus_flags));
    }
    // Sleeps until the provider's next deadline; `None` (no bus, or nothing armed) waits for events.
    // The remaining time is recomputed on each attempt, so an interrupted poll does not restart the
    // full wait and push a due reconnect or reply timeout further out.
    let deadline = power.and_then(PowerProvider::next_deadline);
    loop {
        let timeout = deadline.map(|at| {
            let wait = at.saturating_duration_since(std::time::Instant::now());
            Timespec {
                tv_sec: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: wait.subsec_nanos().into(),
            }
        });
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) => break,
            Err(Errno::INTR) => {}
            Err(_) => return None,
        }
    }
    let failed = PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL;
    if fds[0].revents().intersects(failed) {
        return None;
    }
    let Some(bus_poll) = fds.get(1) else {
        return Some(BusWake::Quiet);
    };
    let revents = bus_poll.revents();
    Some(if revents.intersects(failed) {
        BusWake::Hangup
    } else if revents.intersects(PollFlags::IN | PollFlags::OUT) {
        BusWake::Ready
    } else {
        BusWake::Quiet
    })
}

fn topology_key((query, lid): &(DisplayQuery, LidState)) -> TopologyKey {
    (query.connected_connectors(), *lid == LidState::Closed)
}

fn current_state(lid: Option<bool>) -> (DisplayQuery, LidState) {
    (query_display(), display_layout::lid_state_from(lid))
}

fn query_display() -> DisplayQuery {
    let mut command = Command::new("xrandr");
    match output_bounded(&mut command, PRE_WM_COMMAND_LIMIT) {
        Ok(output) if output.status.success() => {
            DisplayQuery::parse(&String::from_utf8_lossy(&output.stdout))
        }
        Ok(_) => DisplayQuery::default(),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "{SESSION_LOG_PREFIX}: display layout query failed: {error}"
            );
            DisplayQuery::default()
        }
    }
}

/// Applies the saved layout for the new output set and lid. With no saved layout only the lid
/// rules act, and a plan that would change nothing does nothing.
fn apply((query, lid): &(DisplayQuery, LidState)) {
    let store = display_layout::load_store();
    let Some(arguments) = display_layout::restore_arguments(&store, query, *lid) else {
        return;
    };
    let mut command = Command::new("xrandr");
    command.args(&arguments);
    match output_bounded(&mut command, PRE_WM_COMMAND_LIMIT) {
        Ok(output) if output.status.success() => {}
        Ok(output) => flamewm_api::diag_eprintln!(
            "{SESSION_LOG_PREFIX}: display layout adaptation rejected: {}",
            output.status
        ),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "{SESSION_LOG_PREFIX}: display layout adaptation unavailable: {error}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_key_changes_with_the_output_set_or_the_lid_only() {
        let open = (DisplayQuery::default(), LidState::Open);
        let closed = (DisplayQuery::default(), LidState::Closed);
        assert_eq!(topology_key(&open), (Vec::new(), false));
        assert_eq!(topology_key(&closed), (Vec::new(), true));
    }
}
