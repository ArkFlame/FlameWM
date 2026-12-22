//! RandR-driven display layout adaptation.
//!
//! The saved layout is keyed by the connected output set, so the layout is re-planned only when
//! that set or the lid reading changes. A rotation, mode or position changed on the same set is
//! the user's arrangement and is never overwritten, and events caused by this watcher's own
//! `xrandr` run compare equal to the set it just handled, so they cannot loop.
//!
//! The wait is a blocking `RandR` event read on the session's own X connection; nothing polls.
//! The lid is read from ACPI only when a `RandR` event arrives. A lid change that raises no
//! `RandR` event is therefore seen at the next one; the WM's own UPower lid signal is the
//! event source for an immediate reaction and is not consumed here yet.

use super::*;
use flamewm_session_core::display_layout::{self, DisplayQuery, LidState};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};

/// Connected output set plus lid state: the key that selects a saved layout.
type TopologyKey = (Vec<String>, bool);

/// Starts the watcher once the window manager is ready and the login restore already ran.
pub(super) fn spawn() {
    if let Err(error) = thread::Builder::new()
        .name("display-layout".to_owned())
        .spawn(run)
    {
        eprintln!("{SESSION_LOG_PREFIX}: display layout watcher not started: {error}");
    }
}

fn run() {
    let (connection, screen_num) = match x11rb::connect(None) {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("{SESSION_LOG_PREFIX}: display layout watcher has no X connection: {error}");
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
        eprintln!(
            "{SESSION_LOG_PREFIX}: display layout watcher cannot select RandR events: {error}"
        );
        return;
    }
    // The login restore already applied the current set; only a later change adapts.
    let mut handled = topology_key(&current_state());
    loop {
        match connection.wait_for_event() {
            Ok(Event::RandrScreenChangeNotify(_)) | Ok(Event::RandrNotify(_)) => {
                let state = current_state();
                let key = topology_key(&state);
                if key != handled {
                    handled = key;
                    apply(&state);
                }
            }
            Ok(_) => {}
            Err(_) => return,
        }
    }
}

fn topology_key((query, lid): &(DisplayQuery, LidState)) -> TopologyKey {
    (query.connected_connectors(), *lid == LidState::Closed)
}

fn current_state() -> (DisplayQuery, LidState) {
    (query_display(), display_layout::read_lid_state())
}

fn query_display() -> DisplayQuery {
    let mut command = Command::new("xrandr");
    match output_bounded(&mut command, PRE_WM_COMMAND_LIMIT) {
        Ok(output) if output.status.success() => {
            DisplayQuery::parse(&String::from_utf8_lossy(&output.stdout))
        }
        Ok(_) => DisplayQuery::default(),
        Err(error) => {
            eprintln!("{SESSION_LOG_PREFIX}: display layout query failed: {error}");
            DisplayQuery::default()
        }
    }
}

/// Applies the saved layout for the new output set. A stale or absent layout changes nothing.
fn apply((query, lid): &(DisplayQuery, LidState)) {
    let store = display_layout::load_store();
    if store.is_empty() {
        return;
    }
    let Some(arguments) = display_layout::restore_arguments(&store, query, *lid) else {
        return;
    };
    let mut command = Command::new("xrandr");
    command.args(&arguments);
    match output_bounded(&mut command, PRE_WM_COMMAND_LIMIT) {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "{SESSION_LOG_PREFIX}: display layout adaptation rejected: {}",
            output.status
        ),
        Err(error) => {
            eprintln!("{SESSION_LOG_PREFIX}: display layout adaptation unavailable: {error}")
        }
    }
}
