//! `XRes` client-PID identity for managed client windows. Lookups run on one worker thread that owns
//! its own X connection, so the WM thread never waits for a reply. Results return over a channel
//! and are accepted only while their generation still matches a live entry. Every doubt is `None`.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flamewm_api::resource_policy::UnitId;
use flamewm_integrations_linux::process_identity::{process_start_time, window_unit};
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xproto::Window;
use x11rb::rust_connection::RustConnection;

use crate::resource_snapshot::{XRES_CACHE_CAP, XresPid};

/// `XRes` version that introduced `ClientIdSpec` lookups.
const REQUIRED_VERSION: (u16, u16) = (1, 2);
/// Client version announced during negotiation.
const CLIENT_VERSION: (u8, u8) = (1, 2);
/// A queued lookup that has not answered within this span is failed, so a hung worker cannot keep
/// the reactor waking at 1 ms forever.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

/// Lookup state of one client window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// Queued or running; no answer yet.
    Pending,
    /// Transport error, malformed, zero, ambiguous or unsupported: never trusted.
    Failed,
    /// The server reports no local PID for this client.
    Remote,
    /// Local PID reported by `XRes`. `owner_start` holds the process start time only when the
    /// owner check passed.
    Valid { pid: u32, owner_start: Option<u64> },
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
    /// A request for this entry still occupies the worker queue (its reply has not arrived).
    in_flight: bool,
    queued_at: Instant,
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

/// A verified launcher unit, keyed by the process instance it was proven for. `unit` is `None`
/// when the proof failed, which is cached as well so an unproven process is not re-read per emit.
struct UnitSlot {
    pid: u32,
    start_time: u64,
    unit: Option<UnitId>,
}

/// Bounded per-window `XRes` PID cache. Queued, running, cached and forgotten-in-flight work share
/// one cap of `XRES_CACHE_CAP`; overflow enqueues nothing and reads as `None`. The unit cache holds
/// at most `XRES_CACHE_CAP` windows and is dropped per window in `forget`.
#[derive(Default)]
pub(crate) struct XresIdentity {
    link: Link,
    next_generation: u64,
    entries: HashMap<Window, Entry>,
    /// Requests whose window was forgotten before the reply; they still occupy the queue.
    stale: usize,
    units: HashMap<Window, UnitSlot>,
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
        if worker
            .requests
            .try_send(Request { window, generation })
            .is_ok()
        {
            self.next_generation = next;
            self.entries.insert(
                window,
                Entry {
                    generation,
                    lookup: Lookup::Pending,
                    in_flight: true,
                    queued_at: Instant::now(),
                },
            );
        }
    }

    /// Accepts completed lookups on the WM thread. Returns true when a cached answer changed, so
    /// the caller dirties the resource snapshot. A dead worker fails every in-flight lookup and
    /// disables the link; a queued lookup past `LOOKUP_TIMEOUT` is failed while its reply may
    /// still arrive later (the generation check accepts or ignores it).
    pub(crate) fn drain(&mut self) -> bool {
        let Link::Running(worker) = &self.link else {
            return false;
        };
        let mut changed = false;
        let mut dead = false;
        loop {
            match worker.replies.try_recv() {
                Ok(reply) => match self.entries.get_mut(&reply.window) {
                    Some(entry) if entry.generation == reply.generation => {
                        entry.lookup = reply.lookup;
                        entry.in_flight = false;
                        changed = true;
                    }
                    _ => self.stale = self.stale.saturating_sub(1),
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    dead = true;
                    break;
                }
            }
        }
        if dead {
            self.link = Link::Disabled;
            self.stale = 0;
            for entry in self.entries.values_mut() {
                if entry.in_flight {
                    entry.in_flight = false;
                    if entry.lookup != Lookup::Failed {
                        entry.lookup = Lookup::Failed;
                        changed = true;
                    }
                }
            }
            return changed;
        }
        let now = Instant::now();
        for entry in self.entries.values_mut() {
            if entry.lookup == Lookup::Pending
                && now.saturating_duration_since(entry.queued_at) >= LOOKUP_TIMEOUT
            {
                entry.lookup = Lookup::Failed;
                changed = true;
            }
        }
        changed
    }

    /// Ends a window's lifetime. A reply still in flight for it is ignored on arrival.
    pub(crate) fn forget(&mut self, window: Window) {
        self.units.remove(&window);
        if let Some(entry) = self.entries.remove(&window)
            && entry.in_flight
        {
            self.stale += 1;
        }
    }

    /// The verified launcher unit of a validated `XRes` PID. A hit costs one `stat` read to confirm
    /// the same process instance; a miss runs the full proof and is cached for the window. A
    /// process whose start time moved (a reused PID) yields `None` and drops its cache slot.
    pub(crate) fn unit_for(&mut self, window: Window, xres: XresPid) -> Option<UnitId> {
        if !xres.local_owner_validated || xres.pid == 0 {
            return None;
        }
        let raw = i32::try_from(xres.pid).ok()?;
        if let Some(slot) = self.units.get(&window)
            && slot.pid == xres.pid
            && slot.start_time == xres.start_time
            && process_start_time(raw) == Some(xres.start_time)
        {
            return slot.unit.clone();
        }
        let unit = window_unit(raw);
        if process_start_time(raw) != Some(xres.start_time) {
            self.units.remove(&window);
            return None;
        }
        if self.units.len() < XRES_CACHE_CAP || self.units.contains_key(&window) {
            self.units.insert(
                window,
                UnitSlot {
                    pid: xres.pid,
                    start_time: xres.start_time,
                    unit: unit.clone(),
                },
            );
        }
        unit
    }

    /// Caps the reactor wait at 1 ms while any lookup is queued, so its reply is drained promptly.
    /// Replies arrive on a channel, not the X fd, so nothing else wakes the reactor for them.
    pub(crate) fn cap_wait(&self, wait: Option<Duration>) -> Option<Duration> {
        if !self
            .entries
            .values()
            .any(|entry| entry.lookup == Lookup::Pending)
        {
            return wait;
        }
        let delay = Duration::from_millis(1);
        Some(wait.map_or(delay, |current| current.min(delay)))
    }

    /// The `XRes` PID when a lookup proved one. Pending, failed, remote and unknown windows read as
    /// `None`. `local_owner_validated` is true only when the same-uid and start-time bracket held.
    #[must_use]
    pub(crate) fn pid_for(&self, window: Window) -> Option<XresPid> {
        match self.entries.get(&window)?.lookup {
            Lookup::Valid { pid, owner_start } => Some(XresPid {
                pid,
                start_time: owner_start.unwrap_or(0),
                local_owner_validated: owner_start.is_some(),
            }),
            Lookup::Pending | Lookup::Failed | Lookup::Remote => None,
        }
    }
}

/// Owner uid and start time of a live process, read from `/proc/<pid>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcIdentity {
    uid: u32,
    start_time: u64,
}

/// The WM's own uid: the owner of `/proc/self` is its effective uid.
fn wm_uid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

fn process_identity(pid: u32) -> Option<ProcIdentity> {
    let meta = std::fs::metadata(format!("/proc/{pid}")).ok()?;
    let start_time = process_start_time(i32::try_from(pid).ok()?)?;
    Some(ProcIdentity {
        uid: meta.uid(),
        start_time,
    })
}

/// Validates a PID as a same-uid local owner. The `XRes` answer is queried again and the process
/// identity sampled before and after it: a reused PID, a changed owner or a changed start time
/// fails the bracket. Returns the validated start time. A window that dies between the two reads
/// is handled by `forget`.
fn validated_owner(conn: &RustConnection, window: Window, pid: u32, own_uid: u32) -> Option<u64> {
    let before = process_identity(pid)?;
    if before.uid != own_uid {
        return None;
    }
    let same_answer =
        matches!(query_pid(conn, window), Lookup::Valid { pid: again, .. } if again == pid);
    (same_answer && process_identity(pid) == Some(before)).then_some(before.start_time)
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
    x11rb::reexports::x11rb_protocol::parse_display::parse_display(None).is_ok_and(|parsed| {
        parsed.host.is_empty() && parsed.protocol.as_deref().is_none_or(|p| p == "unix")
    })
}

/// Worker loop: one connection, negotiated once. A connection that cannot negotiate answers every
/// request `Failed`, so no entry is ever left pending forever.
fn run_worker(requests: &Receiver<Request>, replies: &Sender<Reply>) {
    let conn = x11rb::connect(None)
        .ok()
        .map(|(conn, _)| conn)
        .filter(supports_client_ids);
    let own_uid = wm_uid();
    for request in requests {
        let lookup = conn.as_ref().map_or(Lookup::Failed, |conn| {
            lookup_pid(conn, request.window, own_uid)
        });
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

/// One `XRes` answer for a window, then the owner check when this process's uid is known.
fn lookup_pid(conn: &RustConnection, window: Window, own_uid: Option<u32>) -> Lookup {
    let first = query_pid(conn, window);
    let Lookup::Valid { pid, .. } = first else {
        return first;
    };
    let owner_start = own_uid.and_then(|uid| validated_owner(conn, window, pid, uid));
    Lookup::Valid { pid, owner_start }
}

fn query_pid(conn: &RustConnection, window: Window) -> Lookup {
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
            &[pid] if pid != 0 => Lookup::Valid {
                pid,
                owner_start: None,
            },
            _ => Lookup::Failed,
        },
    }
}
