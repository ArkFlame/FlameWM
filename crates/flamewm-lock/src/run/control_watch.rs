//! Watches the session control bus for live settings and display snapshots.

use super::*;
use crate::session::{SERVICE_BUDGET, fetch_displays, within};
use flamewm_control_dbus::{IFACE_DISPLAYS, IFACE_SETTINGS};

pub(super) fn watch_control_signals(
    reactor: &mut Reactor,
    pending: Rc<RefCell<Vec<ControlSignal>>>,
) {
    let client = match ControlSignalClient::connect_session_scoped_signals(&[
        (IFACE_SETTINGS, "SettingsSnapshotChanged"),
        (IFACE_DISPLAYS, "DisplaysSnapshotChanged"),
    ]) {
        Ok(client) => Rc::new(client),
        Err(error) => {
            eprintln!("flamewm-lock: live settings/display updates unavailable: {error}");
            return;
        }
    };
    // Subscribed above, queried here: a display change emitted during this read is buffered on
    // the subscription and reaches `pending` after the snapshot. The reducer keeps the newest
    // generation, so an older snapshot never overwrites a newer signal.
    bootstrap_displays(&pending);
    let watch = client.watch();
    let interest = match (
        watch
            .events
            .contains(flamewm_api::ports::FdEvents::READABLE),
        watch
            .events
            .contains(flamewm_api::ports::FdEvents::WRITABLE),
    ) {
        (true, true) => calloop::Interest::BOTH,
        (false, true) => calloop::Interest::WRITE,
        _ => calloop::Interest::READ,
    };
    let result = reactor.register_raw_fd_with_action(watch.fd, interest, move |_, _| {
        let pending = Rc::clone(&pending);
        let ready = client.on_ready(|signal| {
            if let signal @ (ControlSignal::SettingsSnapshotChanged { .. }
            | ControlSignal::DisplaysSnapshotChanged { .. }) = signal
            {
                pending.borrow_mut().push(signal);
            }
        });
        if let Err(error) = &ready {
            eprintln!("flamewm-lock: read settings/display update failed: {error}");
        }
        if ready.is_err() || !client.is_connected() {
            // A dead connection stays readable, so keeping this registration would wake the
            // locked session's loop on every turn. Stop watching it.
            return FdAction::Remove;
        }
        FdAction::Continue
    });
    if let Err(error) = result {
        eprintln!("flamewm-lock: live settings/display watch unavailable: {error}");
    }
}

/// One bounded `GetDisplays` read for the state the lock missed before it subscribed. A timeout
/// or error queues nothing: the lock keeps the outputs it already has and stays locked.
fn bootstrap_displays(pending: &RefCell<Vec<ControlSignal>>) {
    if let Some(snapshot) = within(SERVICE_BUDGET, fetch_displays) {
        pending
            .borrow_mut()
            .push(ControlSignal::DisplaysSnapshotChanged { snapshot });
    }
}
