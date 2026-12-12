//! XRes client-PID identity for managed client windows. Lookups run on one worker thread that owns
//! its own X connection, so the WM thread never waits for a reply. Results return over a channel
//! and are accepted only while their generation still matches a live entry. Every doubt is `None`.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::JoinHandle;

use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xproto::Window;
use x11rb::rust_connection::RustConnection;

use crate::resource_snapshot::{XRES_CACHE_CAP, XresPid};

/// XRes version that introduced `ClientIdSpec` lookups.
const REQUIRED_VERSION: (u16, u16) = (1, 2);
/// Client version announced during negotiation.
const CLIENT_VERSION: (u8, u8) = (1, 2);

/// Lookup state of one client window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// Queued or running; no answer yet.
    Pending,
    /// Transport error, malformed, zero, ambiguous or unsupported: never trusted.
    Failed,
    /// The server reports no local PID for this client.
    Remote,
    /// Local PID reported by XRes. Owner validation is still separate and pending.
    Valid(u32),
}

struct Request {
    window: Window,
    generation: u64,
}

struct Reply {
    window: Window,
    generation: u64,
    lookup: Lookup,
}

struct Entry {
    generation: u64,
    lookup: Lookup,
}

/// Handle to the running worker; its channel pair is the connection epoch.
struct Worker {
    requests: SyncSender<Request>,
    replies: Receiver<Reply>,
    _thread: JoinHandle<()>,
}

#[derive(Default)]
enum Link {
    #[default]
    Idle,
    Running(Worker),
    /// The lookup path cannot be used (non-local display or spawn failure): all lookups stay `None`.
    Disabled,
}

/// Bounded per-window XRes PID cache. Queued, running, cached and forgotten-in-flight work share
/// one cap of `XRES_CACHE_CAP`; overflow enqueues nothing and reads as `None`.
#[derive(Default)]
pub(crate) struct XresIdentity {
    link: Link,
    next_generation: u64,
    entries: HashMap<Window, Entry>,
    /// Requests whose window was forgotten before the reply; they still occupy the queue.
    stale: usize,
}

impl XresIdentity {
    /// Queues one asynchronous lookup for a client window. Does nothing when the window is
    /// already known, the shared cap is reached, or the lookup path is disabled.
    pub(crate) fn request(&mut self, window: Window) {
        if self.entries.contains_key(&window) || self.entries.len() + self.stale >= XRES_CACHE_CAP {
            return;
        }
        let generation = self.next_generation;
        let Some(next) = generation.checked_add(1) else {
            return;
        };
        let Some(worker) = ensure_worker(&mut self.link) else {
            return;
        };
        if worker.requests.try_send(Request { window, generation }).is_ok() {
            self.next_generation = next;
            self.entries.insert(
                window,
                Entry {
                    generation,
                    lookup: Lookup::Pending,
                },
            );
        }
    }

    /// Accepts completed lookups on the WM thread. Returns true when a cached answer changed, so
    /// the caller dirties the resource snapshot.
    pub(crate) fn drain(&mut self) -> bool {
        let Link::Running(worker) = &self.link else {
            return false;
        };
        let mut changed = false;
        while let Ok(reply) = worker.replies.try_recv() {
            match self.entries.get_mut(&reply.window) {
                Some(entry) if entry.generation == reply.generation => {
                    entry.lookup = reply.lookup;
                    changed = true;
                }
                _ => self.stale = self.stale.saturating_sub(1),
            }
        }
        changed
    }

    /// Ends a window's lifetime. A reply still in flight for it is ignored on arrival.
    pub(crate) fn forget(&mut self, window: Window) {
        if let Some(entry) = self.entries.remove(&window)
            && entry.lookup == Lookup::Pending
        {
            self.stale += 1;
        }
    }

    /// The XRes PID when a lookup proved one. Pending, failed, remote and unknown windows read as
    /// `None`. `local_owner_validated` stays false: UID, session and start-time checks are not
    /// implemented yet, so the consumer grants no unit from this PID.
    #[must_use]
    pub(crate) fn pid_for(&self, window: Window) -> Option<XresPid> {
        match self.entries.get(&window)?.lookup {
            Lookup::Valid(pid) => Some(XresPid {
                pid,
                local_owner_validated: false,
            }),
            Lookup::Pending | Lookup::Failed | Lookup::Remote => None,
        }
    }
}

fn ensure_worker(link: &mut Link) -> Option<&mut Worker> {
    if matches!(link, Link::Idle) {
        *link = match start_worker() {
            Some(worker) => Link::Running(worker),
            None => Link::Disabled,
        };
    }
    match link {
        Link::Running(worker) => Some(worker),
        Link::Idle | Link::Disabled => None,
    }
}

fn start_worker() -> Option<Worker> {
    if !local_display() {
        return None;
    }
    let (requests, request_rx) = mpsc::sync_channel::<Request>(XRES_CACHE_CAP);
    let (reply_tx, replies) = mpsc::channel::<Reply>();
    let thread = std::thread::Builder::new()
        .name("flamewm-xres".to_owned())
        .spawn(move || run_worker(&request_rx, &reply_tx))
        .ok()?;
    Some(Worker {
        requests,
        replies,
        _thread: thread,
    })
}

/// Only a local Unix-socket display (`:N` or `unix:N`) is eligible; TCP hosts are never queried.
fn local_display() -> bool {
    std::env::var("DISPLAY")
        .is_ok_and(|display| display.starts_with(':') || display.starts_with("unix:"))
}

/// Worker loop: one connection, negotiated once. A connection that cannot negotiate answers every
/// request `Failed`, so no entry is ever left pending forever.
fn run_worker(requests: &Receiver<Request>, replies: &Sender<Reply>) {
    let conn = x11rb::connect(None)
        .ok()
        .map(|(conn, _)| conn)
        .filter(|conn| supports_client_ids(conn));
    for request in requests {
        let lookup = conn
            .as_ref()
            .map_or(Lookup::Failed, |conn| lookup_pid(conn, request.window));
        let reply = Reply {
            window: request.window,
            generation: request.generation,
            lookup,
        };
        if replies.send(reply).is_err() {
            break;
        }
    }
}

fn supports_client_ids(conn: &RustConnection) -> bool {
    let Ok(cookie) = conn.res_query_version(CLIENT_VERSION.0, CLIENT_VERSION.1) else {
        return false;
    };
    let Ok(reply) = cookie.reply() else {
        return false;
    };
    (reply.server_major, reply.server_minor) >= REQUIRED_VERSION
}

fn lookup_pid(conn: &RustConnection, window: Window) -> Lookup {
    let specs = [ClientIdSpec {
        client: window,
        mask: ClientIdMask::LOCAL_CLIENT_PID,
    }];
    let Ok(cookie) = conn.res_query_client_ids(&specs) else {
        return Lookup::Failed;
    };
    let Ok(reply) = cookie.reply() else {
        return Lookup::Failed;
    };
    let mut found = None;
    for entry in reply.ids.iter().filter(|entry| {
        entry.spec.client == window && entry.spec.mask == ClientIdMask::LOCAL_CLIENT_PID
    }) {
        if found.is_some() {
            return Lookup::Failed;
        }
        found = Some(entry);
    }
    match found {
        None => Lookup::Remote,
        Some(entry) => match entry.value.as_slice() {
            &[pid] if pid != 0 => Lookup::Valid(pid),
            _ => Lookup::Failed,
        },
    }
}
