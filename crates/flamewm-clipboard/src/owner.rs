//! Owner side: a background thread that holds CLIPBOARD and answers requests until
//! another client claims the selection (`SelectionClear`) or the connection dies.

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use x11rb::NONE;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::codec::{Payloads, Secret};
use crate::{err, intern, next_event};

const TICK_PROPERTY: &str = "_FLAMEWM_CLIPBOARD_TIME";
const MAX_CHUNK: usize = 64 * 1024;
/// Most INCR transfers in flight at once. A paste normally wants one or two (one per
/// target/window); past that, extra INCR requests are refused rather than queued, so
/// abandoned requestors cannot grow `pending` without bound. Small non-INCR payloads
/// and TARGETS/TIMESTAMP are unaffected.
const MAX_TRANSFERS: usize = 8;
/// An INCR transfer that makes no progress for this long is dropped and its property
/// deleted. Toolkit readers delete each chunk immediately, so a stall this long means
/// the requestor is gone or wedged — possibly a still-living window that abandoned
/// the read (our own reused requester window included).
const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// Absolute cap on one INCR transfer's lifetime, from creation, regardless of
/// progress: six times the idle timeout. Toolkit readers delete each chunk as
/// soon as it arrives, so even a multi-megabyte value at `MAX_CHUNK` chunks
/// finishes far inside this; only a requestor trickling deletes to keep
/// refreshing the idle deadline would hit it, and reaping it frees its slot
/// under `MAX_TRANSFERS` instead of letting it pin one (and its `Arc`
/// payload) indefinitely.
const TRANSFER_MAX_LIFETIME: Duration = Duration::from_secs(30);
/// Time allowed for the server timestamp round trip and the `SetSelectionOwner` check. A server that
/// never answers fails the claim instead of hanging the caller.
const SETUP_TIMEOUT: Duration = Duration::from_secs(2);

/// Starts the owner thread and returns once it owns `selection` (CLIPBOARD or PRIMARY), or failed.
pub(crate) fn spawn(
    display: Option<String>,
    selection: &'static str,
    payloads: Payloads,
) -> Result<(), String> {
    spawn_inner(display, selection, payloads, false).map(|_| ())
}

/// Takes `selection` only when nobody owns it again and returns the owner window id, so the
/// caller can recognise its own `XFixes` notification for the selection it just took. `Ok(None)`
/// means a newer owner is already in place, so the caller's re-serve was skipped instead of
/// displacing that owner's copy.
pub(crate) fn reserve_owned(
    display: Option<String>,
    selection: &'static str,
    payloads: Payloads,
) -> Result<Option<u32>, String> {
    spawn_inner(display, selection, payloads, true)
}

/// Takes `selection` even when another client owns it, and returns the owner window id. For a history
/// entry the user picked: unlike `reserve_owned`, it does not stand aside for the current owner.
pub(crate) fn take_owned(
    display: Option<String>,
    selection: &'static str,
    payloads: Payloads,
) -> Result<u32, String> {
    spawn_inner(display, selection, payloads, false)?
        .ok_or_else(|| "clipboard owner did not report its window".to_owned())
}

fn spawn_inner(
    display: Option<String>,
    selection: &'static str,
    payloads: Payloads,
    only_if_unowned: bool,
) -> Result<Option<u32>, String> {
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("flamewm-clipboard-owner".into())
        .spawn(move || {
            // Report a post-readiness failure once: no caller remains to see it.
            if let Err(error) = run(
                display.as_deref(),
                selection,
                payloads,
                only_if_unowned,
                &ready_tx,
            ) && ready_tx.send(Err(error.clone())).is_err()
            {
                eprintln!("flamewm: clipboard owner stopped: {error}");
            }
        })
        .map_err(err)?;
    let ready = ready_rx.recv().map_err(err)?;
    // Close the channel so a late failure is reported, not silently dropped.
    drop(ready_rx);
    ready
}

/// Serves `payloads` on the calling thread until another client takes `selection`.
pub(crate) fn serve(
    display: Option<&str>,
    selection: &'static str,
    payloads: Payloads,
) -> Result<(), String> {
    // `run` reports readiness on this channel; nobody waits here, so keep the receiver alive.
    let (ready_tx, _ready_rx) = mpsc::channel();
    run(display, selection, payloads, false, &ready_tx)
}

/// Helper window for selection traffic: input-only, with `PropertyNotify` for ICCCM INCR.
pub(crate) fn helper_window(conn: &RustConnection, screen: usize) -> Result<u32, String> {
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id().map_err(err)?;
    conn.create_window(
        0,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(err)?;
    Ok(window)
}

struct Served {
    targets: Atom,
    timestamp: Atom,
    incr: Atom,
    owner_time: u32,
    chunk: usize,
    payloads: Vec<(Atom, Arc<Secret>)>,
}

/// An INCR transfer in progress: the next chunk goes out when the requestor deletes the property.
struct Transfer {
    window: u32,
    property: Atom,
    ty: Atom,
    data: Arc<Secret>,
    offset: usize,
    /// Drop the transfer when no chunk delete arrives by this instant; each chunk
    /// sent refreshes it, so a slowly-read large value is bounded by idle time
    /// and by `absolute_deadline`, never by idle time alone.
    idle_deadline: Instant,
    /// Drop the transfer unconditionally at this instant (`creation +
    /// TRANSFER_MAX_LIFETIME`), even if chunks keep arriving; see that const.
    absolute_deadline: Instant,
}

impl Transfer {
    /// Earliest instant at which this transfer is reaped.
    fn deadline(&self) -> Instant {
        self.idle_deadline.min(self.absolute_deadline)
    }
}

fn run(
    display: Option<&str>,
    selection_name: &'static str,
    payloads: Payloads,
    only_if_unowned: bool,
    ready: &mpsc::Sender<Result<Option<u32>, String>>,
) -> Result<(), String> {
    let (conn, screen) = crate::connect::connect(display)?;
    let mut names = vec![
        selection_name,
        "TARGETS",
        "TIMESTAMP",
        "INCR",
        TICK_PROPERTY,
    ];
    names.extend(payloads.iter().map(|(name, _)| *name));
    let atoms = intern(&conn, &names)?;
    let (selection, tick) = (atoms[0], atoms[4]);
    let window = helper_window(&conn, screen)?;

    // ICCCM requires a server timestamp; a PropertyNotify on our own window provides one.
    conn.change_property8(PropMode::REPLACE, window, tick, AtomEnum::STRING, b"1")
        .map_err(err)?;
    conn.flush().map_err(err)?;
    let deadline = Instant::now() + SETUP_TIMEOUT;
    let owner_time = match next_event(
        &conn,
        deadline,
        |event| matches!(event, Event::PropertyNotify(p) if p.window == window && p.atom == tick),
    )? {
        Some(Event::PropertyNotify(note)) => note.time,
        _ => return Err("clipboard owner setup timed out".to_owned()),
    };
    // The keeper re-serves text after an owner vanished, but the user may have copied again in
    // the meantime. Claiming now would displace that newer copy, so check immediately before the
    // claim and report "not needed" when anyone already owns the selection.
    if only_if_unowned
        && conn
            .get_selection_owner(selection)
            .map_err(err)?
            .reply()
            .map_err(err)?
            .owner
            != NONE
    {
        ready.send(Ok(None)).map_err(err)?;
        return Ok(());
    }
    conn.set_selection_owner(window, selection, owner_time)
        .map_err(err)?
        .check()
        .map_err(err)?;
    conn.flush().map_err(err)?;
    let owner = conn
        .get_selection_owner(selection)
        .map_err(err)?
        .reply()
        .map_err(err)?
        .owner;
    if owner != window {
        return Err(format!("another client kept {selection_name}"));
    }
    ready.send(Ok(Some(window))).map_err(err)?;

    let served = Served {
        targets: atoms[1],
        timestamp: atoms[2],
        incr: atoms[3],
        owner_time,
        chunk: conn
            .maximum_request_bytes()
            .saturating_sub(128)
            .clamp(1024, MAX_CHUNK),
        payloads: atoms[5..]
            .iter()
            .zip(payloads)
            .map(|(atom, (_, bytes))| (*atom, bytes))
            .collect(),
    };
    let mut pending = Vec::new();
    // `Ok(true)` is the clean SelectionClear exit, which already aborted `pending`:
    // aborting again could delete a property a requestor has since reused. Every
    // other exit (wait/flush failure on a dying connection) drops `pending` here,
    // so abort best-effort first — the same signal as SelectionClear — instead of
    // leaving each requestor's INCR marker/last chunk in place until its own
    // reader deadline (bounded in-tree, unbounded for external requestors).
    let outcome: Result<bool, String> = (|| {
        loop {
            // Reap transfers whose requestor stopped deleting chunks (or outlived the
            // absolute lifetime) before waiting, so such a window cannot pin one forever. With nothing pending the
            // wait below blocks indefinitely, exactly as before.
            let mut expired = take_expired(&mut pending, Instant::now());
            if !expired.is_empty() {
                abort_transfers(&conn, &mut expired)?;
            }
            let wait = next_deadline(&pending).map(|d| d.saturating_duration_since(Instant::now()));
            let Some(event) = wait_event(&conn, wait)? else {
                continue;
            };
            match event {
                Event::SelectionClear(e) if e.selection == selection => {
                    // Losing the selection ends the owner: signal every in-flight INCR
                    // requestor the same abort reap sends, instead of dropping
                    // `pending` with the requestor's INCR marker/last chunk in place.
                    // Best effort: the selection is already gone, so a broken
                    // connection must not turn this clean exit into a failure.
                    let _ = abort_transfers(&conn, &mut pending);
                    return Ok(true);
                }
                Event::SelectionRequest(req) if req.selection == selection => {
                    // One bad requestor (vanished window, odd property) is refused alone; it must not end
                    // the owner and drop CLIPBOARD for everyone.
                    if let Err(error) = answer(&conn, &served, &req, &mut pending) {
                        eprintln!("flamewm: clipboard owner refused a request: {error}");
                        // Without a notify the requestor waits out its own timeout; answer it as refused.
                        let _ = refuse(&conn, &req);
                    }
                    conn.flush().map_err(err)?;
                }
                Event::DestroyNotify(e) => pending.retain(|t| t.window != e.window),
                Event::PropertyNotify(note) if note.state == Property::DELETE => {
                    if let Err(error) =
                        send_next_chunk(&conn, served.chunk, &mut pending, note.window, note.atom)
                    {
                        eprintln!("flamewm: clipboard owner INCR step failed: {error}");
                    }
                    conn.flush().map_err(err)?;
                }
                _ => {}
            }
        }
    })();
    if !matches!(outcome, Ok(true)) {
        let _ = abort_transfers(&conn, &mut pending);
    }
    outcome.map(|_| ())
}

/// Sends a `SelectionNotify` with property NONE, so a failed request is refused at once.
fn refuse(conn: &RustConnection, req: &SelectionRequestEvent) -> Result<(), String> {
    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: NONE,
    };
    conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify)
        .map(|_| ())
        .map_err(err)
}

fn answer(
    conn: &RustConnection,
    served: &Served,
    req: &SelectionRequestEvent,
    pending: &mut Vec<Transfer>,
) -> Result<(), String> {
    let property = if req.property == NONE {
        req.target
    } else {
        req.property
    };
    let mut selected = NONE;
    if req.target == served.targets {
        let mut list = vec![served.targets, served.timestamp];
        list.extend(served.payloads.iter().map(|(atom, _)| *atom));
        conn.change_property32(
            PropMode::REPLACE,
            req.requestor,
            property,
            AtomEnum::ATOM,
            &list,
        )
        .map_err(err)?;
        selected = property;
    } else if req.target == served.timestamp {
        conn.change_property32(
            PropMode::REPLACE,
            req.requestor,
            property,
            AtomEnum::INTEGER,
            &[served.owner_time],
        )
        .map_err(err)?;
        selected = property;
    } else if let Some((ty, data)) = served.payloads.iter().find(|(atom, _)| *atom == req.target) {
        if data.len() <= served.chunk {
            conn.change_property8(PropMode::REPLACE, req.requestor, property, *ty, data)
                .map_err(err)?;
            selected = property;
        } else {
            // One live transfer per (window, property): a repeated request replaces the older one, so
            // the next chunk is never written to a stale transfer.
            pending.retain(|t| !(t.window == req.requestor && t.property == property));
            // Saturated: refuse this request (SelectionNotify property NONE) instead of
            // queuing it. The requestor may retry once a live transfer finishes or expires.
            if pending.len() < MAX_TRANSFERS {
                // Subscribe before announcing INCR so the requestor's delete cannot race us.
                conn.change_window_attributes(
                    req.requestor,
                    &ChangeWindowAttributesAux::new()
                        .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
                )
                .map_err(err)?;
                let size = u32::try_from(data.len()).map_err(err)?;
                conn.change_property32(
                    PropMode::REPLACE,
                    req.requestor,
                    property,
                    served.incr,
                    &[size],
                )
                .map_err(err)?;
                pending.push(Transfer {
                    window: req.requestor,
                    property,
                    ty: *ty,
                    data: Arc::clone(data),
                    offset: 0,
                    idle_deadline: Instant::now() + TRANSFER_IDLE_TIMEOUT,
                    absolute_deadline: Instant::now() + TRANSFER_MAX_LIFETIME,
                });
                selected = property;
            }
        }
    }
    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: selected,
    };
    conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify)
        .map_err(err)?;
    Ok(())
}

/// Writes the next INCR chunk. A final empty write terminates the transfer.
fn send_next_chunk(
    conn: &RustConnection,
    chunk: usize,
    pending: &mut Vec<Transfer>,
    window: u32,
    property: Atom,
) -> Result<(), String> {
    let Some(i) = pending
        .iter()
        .position(|t| t.window == window && t.property == property)
    else {
        return Ok(());
    };
    let transfer = &mut pending[i];
    // Past the effective deadline (`deadline()`: idle or absolute, whichever
    // is sooner) the next loop-top reap aborts this transfer; send no
    // further chunk meanwhile. The loop-top reap normally removes such a
    // transfer before dispatch, but an event buffered just before the
    // deadline can be handled in the same iteration after it passes, and a
    // trickling requestor must not advance the offset past either cap one
    // delete at a time.
    if Instant::now() >= transfer.deadline() {
        return Ok(());
    }
    let start = transfer.offset;
    let end = (start + chunk).min(transfer.data.len());
    conn.change_property8(
        PropMode::REPLACE,
        transfer.window,
        transfer.property,
        transfer.ty,
        &transfer.data[start..end],
    )
    .map_err(err)?;
    // No flush here: the caller flushes once after the event step, as for every other
    // request this loop answers. A chunk therefore costs one flush, not two.
    transfer.offset = end;
    transfer.idle_deadline = Instant::now() + TRANSFER_IDLE_TIMEOUT;
    if start == transfer.data.len() {
        pending.swap_remove(i);
    }
    Ok(())
}

/// Deletes each aborted transfer's property and flushes once. Deleting (not an
/// empty final chunk) is the abort signal: an empty chunk would look like a
/// complete, silently truncated value. `transfers` is drained before the
/// flush, so a repeat call (e.g. the serve-loop closure after a reap flush
/// failure already removed its transfers from `pending`) issues no second
/// delete — a property a requestor has since reused can never be deleted by
/// a stale abort list. The flush itself is unconditional, so that repeat
/// call still retries flushing deletes buffered by the failed first flush.
fn abort_transfers(conn: &RustConnection, transfers: &mut Vec<Transfer>) -> Result<(), String> {
    for transfer in transfers.drain(..) {
        let _ = conn.delete_property(transfer.window, transfer.property);
    }
    conn.flush().map_err(err)
}

/// Removes and returns every transfer past its effective deadline at `now`:
/// idle-expired, or past its absolute lifetime despite making progress.
fn take_expired(pending: &mut Vec<Transfer>, now: Instant) -> Vec<Transfer> {
    let mut expired = Vec::new();
    let mut i = 0;
    while i < pending.len() {
        if pending[i].deadline() <= now {
            expired.push(pending.swap_remove(i));
        } else {
            i += 1;
        }
    }
    expired
}

/// Earliest effective deadline among live transfers, if any. Taking the
/// absolute deadline too ensures the loop wakes to reap a still-progressing
/// transfer instead of blocking until its next chunk delete.
fn next_deadline(pending: &[Transfer]) -> Option<Instant> {
    pending.iter().map(Transfer::deadline).min()
}

/// Next event, waiting at most `timeout` (`None` blocks forever, as `wait_for_event`
/// did). `Some(0)` after the buffered queue drains returns `None` at once. Mirrors
/// `crate::next_event`'s poll-then-block shape over the raw stream.
fn wait_event(conn: &RustConnection, timeout: Option<Duration>) -> Result<Option<Event>, String> {
    let deadline = timeout.map(|wait| Instant::now() + wait);
    loop {
        if let Some(event) = conn.poll_for_event().map_err(err)? {
            return Ok(Some(event));
        }
        let Some(deadline) = deadline else {
            return conn.wait_for_event().map(Some).map_err(err);
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let timeout = rustix::time::Timespec::try_from(remaining).map_err(err)?;
        let mut fds = [rustix::event::PollFd::new(
            conn.stream(),
            rustix::event::PollFlags::IN,
        )];
        match rustix::event::poll(&mut fds, Some(&timeout)) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(err(error)),
        }
    }
}
