//! X11 adapter for [`ManagerPort`]. Owns one long-lived connection for the
//! lifetime of the manager; dropping the manager closes it and releases the
//! selection on the server.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use flamewm_api::{FlameError, FlameResult};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, PropMode, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::manager::{
    MANAGER_MESSAGE_ATOM, ManagerPort, SETTINGS_PROPERTY_ATOM, SelectionClear, XSettingsManager,
    acquire_manager,
};
use crate::{XSETTINGS_SELECTION, XSettingsValue};

const TIMESTAMP_ATOM: &str = "_FLAMEWM_XSETTINGS_TIMESTAMP";
const MAX_TIMESTAMP_EVENTS: usize = 64;
/// Upper bound on waiting for the server's `PropertyNotify`. A healthy server answers
/// in microseconds; without a bound a stalled server would hang the window manager.
const TIMESTAMP_TIMEOUT: Duration = Duration::from_secs(2);

/// Manager type returned by [`claim_x11_manager`].
pub type X11XSettingsManager = XSettingsManager<X11ManagerPort>;

/// Memoised `InternAtom` results for one connection. Atoms never change while the
/// connection lives, so each name costs one round trip for the manager's lifetime.
#[derive(Debug, Default)]
struct AtomCache {
    atoms: BTreeMap<String, u32>,
}

impl AtomCache {
    fn get_or_intern(
        &mut self,
        name: &str,
        intern: impl FnOnce() -> FlameResult<u32>,
    ) -> FlameResult<u32> {
        if let Some(&atom) = self.atoms.get(name) {
            return Ok(atom);
        }
        let atom = intern()?;
        self.atoms.insert(name.to_owned(), atom);
        Ok(atom)
    }
}

/// Real X11 connection implementing the manager side effects.
pub struct X11ManagerPort {
    conn: RustConnection,
    root: Window,
    atoms: AtomCache,
}

impl std::fmt::Debug for X11ManagerPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("X11ManagerPort")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl X11ManagerPort {
    fn connect() -> FlameResult<Self> {
        let (conn, screen_num) = x11rb::connect(None).map_err(x11_error)?;
        let root = conn
            .setup()
            .roots
            .get(screen_num)
            .map(|screen| screen.root)
            .ok_or_else(|| FlameError::unavailable("X11 screen missing from setup"))?;
        Ok(Self {
            conn,
            root,
            atoms: AtomCache::default(),
        })
    }

    fn atom(&mut self, name: &str) -> FlameResult<u32> {
        let conn = &self.conn;
        self.atoms.get_or_intern(name, || {
            Ok(conn
                .intern_atom(false, name.as_bytes())
                .map_err(x11_error)?
                .reply()
                .map_err(x11_error)?
                .atom)
        })
    }

    /// Blocks until the connection socket is readable or `deadline` passes. Events
    /// already queued inside the connection are not waited for: callers poll those first.
    fn wait_readable_until(&self, deadline: Instant) -> FlameResult<()> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timestamp_missing());
            }
            let timeout = Timespec::try_from(remaining).map_err(x11_error)?;
            let mut fds = [PollFd::new(self.conn.stream(), PollFlags::IN)];
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => return Ok(()),
                Err(error) => return Err(x11_error(error)),
            }
        }
    }
}

fn timestamp_missing() -> FlameError {
    FlameError::unavailable("X11 server did not report a timestamp for the XSettings window")
}

impl ManagerPort for X11ManagerPort {
    fn selection_owner(&mut self, selection: &str) -> FlameResult<u32> {
        let atom = self.atom(selection)?;
        Ok(self
            .conn
            .get_selection_owner(atom)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?
            .owner)
    }

    fn create_manager_window(&mut self) -> FlameResult<u32> {
        let window = self.conn.generate_id().map_err(x11_error)?;
        // Unmapped 1x1 window far off-screen; it exists only to own the selection.
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        self.conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                self.root,
                -100,
                -100,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &aux,
            )
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        Ok(window)
    }

    fn destroy_manager_window(&mut self, window: u32) -> FlameResult<()> {
        self.conn
            .destroy_window(window)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)
    }

    fn acquire_timestamp(&mut self, window: u32) -> FlameResult<u32> {
        let atom = self.atom(TIMESTAMP_ATOM)?;
        // A zero-length append still generates a PropertyNotify carrying the
        // current server time, which is the canonical way to obtain one.
        self.conn
            .change_property(PropMode::APPEND, window, atom, AtomEnum::STRING, 8, 0, &[])
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        let deadline = Instant::now() + TIMESTAMP_TIMEOUT;
        let mut unrelated = 0;
        while unrelated < MAX_TIMESTAMP_EVENTS {
            match self.conn.poll_for_event().map_err(x11_error)? {
                Some(Event::PropertyNotify(event)) if event.window == window => {
                    return Ok(event.time);
                }
                Some(_) => unrelated += 1,
                None => self.wait_readable_until(deadline)?,
            }
        }
        Err(timestamp_missing())
    }

    fn set_selection_owner(
        &mut self,
        selection: &str,
        window: u32,
        timestamp: u32,
    ) -> FlameResult<()> {
        let atom = self.atom(selection)?;
        self.conn
            .set_selection_owner(window, atom, timestamp)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)
    }

    fn announce_manager(
        &mut self,
        timestamp: u32,
        selection: &str,
        window: u32,
    ) -> FlameResult<()> {
        let manager = self.atom(MANAGER_MESSAGE_ATOM)?;
        let selection_atom = self.atom(selection)?;
        let event = ClientMessageEvent::new(
            32,
            self.root,
            manager,
            [timestamp, selection_atom, window, 0, 0],
        );
        self.conn
            .send_event(false, self.root, EventMask::STRUCTURE_NOTIFY, event)
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        self.conn.flush().map_err(x11_error)
    }

    fn write_settings(&mut self, window: u32, blob: &[u8]) -> FlameResult<()> {
        let property = self.atom(SETTINGS_PROPERTY_ATOM)?;
        let length = u32::try_from(blob.len())
            .map_err(|_| FlameError::unavailable("XSettings blob too large"))?;
        self.conn
            .change_property(
                PropMode::REPLACE,
                window,
                property,
                property,
                8,
                length,
                blob,
            )
            .map_err(x11_error)?
            .check()
            .map_err(x11_error)?;
        self.conn.flush().map_err(x11_error)
    }

    fn wake_fd(&self) -> Option<RawFd> {
        // The connection socket becomes readable when the server queues events
        // (including SelectionClear). The reactor registers it; it is not owned here.
        Some(self.conn.stream().as_raw_fd())
    }

    fn next_selection_clear(&mut self) -> FlameResult<Option<SelectionClear>> {
        // Non-blocking: drain whatever the server already queued on this
        // connection. Non-clear events are discarded; only SelectionClear matters.
        while let Some(event) = self.conn.poll_for_event().map_err(x11_error)? {
            if let Event::SelectionClear(clear) = event {
                let name = self
                    .conn
                    .get_atom_name(clear.selection)
                    .map_err(x11_error)?
                    .reply()
                    .map_err(x11_error)?
                    .name;
                return Ok(Some(SelectionClear {
                    window: clear.owner,
                    selection: String::from_utf8_lossy(&name).into_owned(),
                }));
            }
        }
        Ok(None)
    }
}

/// Claim `_XSETTINGS_S0` on the default display and publish `desired`.
///
/// Returns an error (and leaves any foreign owner untouched) when the selection
/// is already owned or the server cannot be queried.
pub fn claim_x11_manager(
    desired: &BTreeMap<String, XSettingsValue>,
) -> FlameResult<X11XSettingsManager> {
    let port = X11ManagerPort::connect()?;
    acquire_manager(port, XSETTINGS_SELECTION, desired)
}

fn x11_error(error: impl std::fmt::Display) -> FlameError {
    FlameError::unavailable(format!("XSettings X11 request failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn each_atom_name_is_interned_once_per_connection() {
        let mut cache = AtomCache::default();
        let round_trips = Cell::new(0_u32);
        let mut intern = |name: &str| {
            cache.get_or_intern(name, || {
                round_trips.set(round_trips.get() + 1);
                Ok(name.len() as u32 + 100)
            })
        };
        // The manager touches SELECTION and MANAGER several times per claim.
        for name in [
            XSETTINGS_SELECTION,
            "MANAGER",
            XSETTINGS_SELECTION,
            "MANAGER",
            XSETTINGS_SELECTION,
            SETTINGS_PROPERTY_ATOM,
            SETTINGS_PROPERTY_ATOM,
        ] {
            intern(name).expect("cached atom");
        }
        assert_eq!(round_trips.get(), 3);
    }

    #[test]
    fn intern_failure_is_reported_and_not_cached() {
        let mut cache = AtomCache::default();
        let error = cache
            .get_or_intern("MANAGER", || Err(FlameError::unavailable("gone")))
            .expect_err("failed intern must surface");
        assert!(format!("{error:?}").contains("gone"));
        assert_eq!(cache.get_or_intern("MANAGER", || Ok(7)).expect("retry"), 7);
    }
}
