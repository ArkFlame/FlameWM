//! X11 side of the session inhibitions. The held set and the session-bus service live in
//! `flamewm-inhibit`, shared with the Wayland session. This module adds the X11 effect: while at
//! least one inhibition is held, this connection raises its MIT-SCREEN-SAVER suspend count, so the
//! X screen saver does not blank the outputs (see [`apply_suspend`]).

use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};

use x11rb::connection::RequestConnection;
use x11rb::protocol::screensaver::ConnectionExt as _;

pub(crate) use flamewm_inhibit::is_inhibited;

/// The MIT-SCREEN-SAVER suspend state last sent on the WM connection.
static SUSPENDED: AtomicBool = AtomicBool::new(false);

/// Sends the MIT-SCREEN-SAVER suspend that matches the held state, once per change. The server
/// counts suspends per connection and drops them with the connection, so none is left behind when
/// the WM exits. The state is recorded before the request, so a refused request is logged once per
/// change and is not retried on every turn.
pub(crate) fn apply_suspend(conn: &impl RequestConnection) {
    let want = is_inhibited();
    if SUSPENDED.load(Ordering::Relaxed) == want {
        return;
    }
    SUSPENDED.store(want, Ordering::Relaxed);
    if let Err(error) = send_suspend(conn, want) {
        eprintln!("flamewm: screen saver suspend not set: {error}");
    }
}

fn send_suspend(conn: &impl RequestConnection, suspend: bool) -> Result<(), Box<dyn Error>> {
    conn.screensaver_suspend(u32::from(suspend))?.check()?;
    Ok(())
}
