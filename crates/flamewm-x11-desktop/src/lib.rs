//! X11 helpers used by `flamewm-wm-x11`: lock and session plumbing, shortcut grabs, shared
//! EWMH/RandR bodies and the workspace plan writer. The window manager owns its `X11Desktop`.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(test)]
use flamewm_api::workspace::WorkspacePlanKind;
use flamewm_api::workspace::{WorkspacePlan, remapped_desktop};
use flamewm_api::{ErrorCode, FlameError, FlameResult};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, Atom, AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

mod session;
pub use session::*;
mod lock;
pub use lock::*;

#[cfg(test)]
mod bench_shortcuts;
pub mod shared;
pub mod shortcuts;

/// Longest atom or window list read from a client, in 32-bit words.
const LIST_PROPERTY_WORDS: u32 = 1024;

/// Root CARDINAL owned by the lock supervisor: 1 while the session is locked.
/// A dedicated connection keeps the channel usable from the supervisor thread,
/// which cannot borrow the WM's single-threaded connection.
pub const SESSION_LOCKED_PROPERTY: &str = "_FLAMEWM_SESSION_LOCKED";

pub(crate) trait LockStateWriter: Send + Sync {
    fn write(&self, locked: bool) -> FlameResult<()>;
}

pub(crate) struct SessionLockChannel {
    conn: RustConnection,
    root: Window,
    atom: Atom,
}

impl SessionLockChannel {
    pub(crate) fn connect() -> FlameResult<Self> {
        let (conn, screen) = x11rb::connect(None).map_err(FlameError::io)?;
        let root = conn.setup().roots[screen].root;
        let atom = conn
            .intern_atom(false, SESSION_LOCKED_PROPERTY.as_bytes())
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?
            .atom;
        Ok(Self { conn, root, atom })
    }
}

impl LockStateWriter for SessionLockChannel {
    /// Replace writes 1 before the lock child exists; on a clean unlock it writes
    /// 0 and removes the property so absence also reads as unlocked.
    fn write(&self, locked: bool) -> FlameResult<()> {
        self.conn
            .change_property32(
                xproto::PropMode::REPLACE,
                self.root,
                self.atom,
                AtomEnum::CARDINAL,
                &[u32::from(locked)],
            )
            .map_err(FlameError::io)?
            .check()
            .map_err(FlameError::io)?;
        if !locked {
            self.conn
                .delete_property(self.root, self.atom)
                .map_err(FlameError::io)?
                .check()
                .map_err(FlameError::io)?;
        }
        self.conn.flush().map_err(FlameError::io)
    }
}

/// Applies an insert/remove plan as one server-grabbed batch: `_NET_WM_DESKTOP` of every
/// managed window is remapped first, then `_NET_NUMBER_OF_DESKTOPS`, `_NET_DESKTOP_NAMES`
/// and `_NET_CURRENT_DESKTOP` are rewritten. Called by the X11 window manager's workspace port.
pub fn apply_workspace_plan_to_root(
    conn: &RustConnection,
    root: Window,
    plan: &WorkspacePlan,
) -> FlameResult<()> {
    use x11rb::wrapper::ConnectionExt as _;
    // Send all six lookups before reading any reply: one round trip, not six.
    const NAMES: [&str; 6] = [
        "_NET_CLIENT_LIST",
        "_NET_WM_DESKTOP",
        "_NET_NUMBER_OF_DESKTOPS",
        "_NET_DESKTOP_NAMES",
        "_NET_CURRENT_DESKTOP",
        "UTF8_STRING",
    ];
    plan.validate()?;
    let cookies = NAMES
        .iter()
        .map(|name| conn.intern_atom(false, name.as_bytes()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(FlameError::io)?;
    let mut atoms: [Atom; 6] = [0; 6];
    for (slot, cookie) in atoms.iter_mut().zip(cookies) {
        *slot = cookie.reply().map_err(FlameError::io)?.atom;
    }
    let [client_list, desktop, count, names_atom, current, utf8] = atoms;

    let mut names = Vec::new();
    for name in &plan.new_names {
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }

    let writes = || -> FlameResult<()> {
        // Read the client list under the grab, so the scan and the rewrites see one server state.
        let windows = read_window_list(conn, root, client_list)?;
        // Pipeline every window's desktop read while the server is grabbed: one
        // round trip for the whole scan instead of one per managed window.
        let cookies = windows
            .iter()
            .map(|&window| conn.get_property(false, window, desktop, AtomEnum::CARDINAL, 0, 1))
            .collect::<Result<Vec<_>, _>>()
            .map_err(FlameError::io)?;
        let mut reads = Vec::with_capacity(windows.len());
        for (&window, cookie) in windows.iter().zip(cookies) {
            let value = cookie
                .reply()
                .map_err(FlameError::io)?
                .value32()
                .and_then(|mut values| values.next());
            reads.push((window, value));
        }
        for (window, next) in desktop_rewrites(plan, &reads) {
            conn.change_property32(
                xproto::PropMode::REPLACE,
                window,
                desktop,
                AtomEnum::CARDINAL,
                &[next],
            )
            .map_err(FlameError::io)?;
        }
        conn.change_property32(
            xproto::PropMode::REPLACE,
            root,
            count,
            AtomEnum::CARDINAL,
            &[plan.new_count as u32],
        )
        .map_err(FlameError::io)?;
        conn.change_property8(xproto::PropMode::REPLACE, root, names_atom, utf8, &names)
            .map_err(FlameError::io)?;
        conn.change_property32(
            xproto::PropMode::REPLACE,
            root,
            current,
            AtomEnum::CARDINAL,
            &[plan.new_active as u32],
        )
        .map_err(FlameError::io)?;
        Ok(())
    };
    conn.grab_server().map_err(FlameError::io)?;
    let result = writes();
    conn.ungrab_server().map_err(FlameError::io)?;
    result?;
    conn.flush().map_err(FlameError::io)
}

/// Upper bound on a client list read back, in 32-bit words. A hostile server cannot keep the paging loop going.
const LIST_PROPERTY_MAX_WORDS: u32 = 1 << 16;

/// Reads every window of a root `WINDOW` list. It pages past the first [`LIST_PROPERTY_WORDS`]
/// so a long `_NET_CLIENT_LIST` is not cut short, which would leave those windows unrewritten.
fn read_window_list(conn: &RustConnection, root: Window, list: Atom) -> FlameResult<Vec<Window>> {
    let mut windows = Vec::new();
    let mut offset = 0u32;
    while offset < LIST_PROPERTY_MAX_WORDS {
        let reply = conn
            .get_property(
                false,
                root,
                list,
                AtomEnum::WINDOW,
                offset,
                LIST_PROPERTY_WORDS,
            )
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?;
        let page: Vec<Window> = reply.value32().map_or_else(Vec::new, Iterator::collect);
        if page.is_empty() {
            break;
        }
        offset += u32::try_from(page.len()).unwrap_or(LIST_PROPERTY_WORDS);
        windows.extend(page);
        if reply.bytes_after == 0 {
            break;
        }
    }
    Ok(windows)
}

/// Pure core of the `_NET_WM_DESKTOP` rewrite: the new desktop for each window
/// whose current value moves under `plan`. Windows without the property are skipped.
fn desktop_rewrites(plan: &WorkspacePlan, reads: &[(Window, Option<u32>)]) -> Vec<(Window, u32)> {
    reads
        .iter()
        .filter_map(|&(window, value)| Some((window, remapped_desktop(plan, value?)?)))
        .collect()
}

#[cfg(test)]
mod desktop_rewrite_tests {
    use super::*;

    fn insert_plan() -> WorkspacePlan {
        // Old desktops 0,1 map to 0,2; desktop 1 shifts past the inserted slot.
        WorkspacePlan {
            kind: WorkspacePlanKind::Insert,
            expected_revision: 0,
            new_revision: 1,
            old_count: 2,
            new_count: 3,
            requested_index: 1,
            old_to_new: vec![0, 2],
            new_active: 0,
            new_last: None,
            new_names: Vec::new(),
        }
    }

    #[test]
    fn only_moved_windows_are_rewritten_and_missing_property_is_skipped() {
        let plan = insert_plan();
        let reads = [(10, Some(0)), (11, Some(1)), (12, None), (13, Some(9))];
        assert_eq!(desktop_rewrites(&plan, &reads), vec![(11, 2)]);
    }

    #[test]
    fn no_moves_produce_no_writes() {
        let plan = insert_plan();
        let reads = [(10, Some(0))];
        assert_eq!(desktop_rewrites(&plan, &reads).len(), 0);
    }
}
