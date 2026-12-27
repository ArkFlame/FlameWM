//! ICCCM INCR for XDND file payloads. A payload too large for one property write is sent in
//! chunks: the source announces INCR and writes the next chunk each time the requestor deletes
//! the previous one. A drop target reads a chunked value the same way. Both directions are bounded
//! by an idle timeout and an absolute lifetime, so a silent peer ends its transfer instead of
//! holding the drop session open. Ported from `flamewm-clipboard` (`owner.rs` serving,
//! `lib.rs` reading).

use std::mem::MaybeUninit;
use std::os::raw::{c_int, c_long};
use std::ptr;
use std::time::{Duration, Instant};

use super::*;
use crate::xlib_ext::{XGetWindowAttributes, XWindowAttributes};

/// A payload that fits one property write goes out directly; larger ones use INCR.
const DIRECT_PAYLOAD_BYTES: usize = 64 * 1024;
/// Largest chunk one INCR property write carries.
const CHUNK_BYTES: usize = 64 * 1024;
/// INCR transfers served at once. A request past this is refused rather than queued.
const MAX_OUTGOING_TRANSFERS: usize = 8;
/// A served transfer whose requestor deletes nothing for this long is aborted.
const SERVE_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// A served transfer is aborted at this age whatever its progress.
const SERVE_MAX_LIFETIME: Duration = Duration::from_secs(30);
/// A received transfer waits this long for its next chunk before it is abandoned.
const RECEIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// A received transfer is abandoned at this age. Receiving runs on the UI thread, so this stays short.
const RECEIVE_MAX_LIFETIME: Duration = Duration::from_secs(10);
/// Pause between queue checks while a received transfer waits for its owner.
const RECEIVE_POLL: Duration = Duration::from_millis(1);

pub(super) const PROPERTY_NOTIFY: c_int = 28;
pub(super) const PROPERTY_DELETE: c_int = 1;
const PROPERTY_NEW_VALUE: c_int = 0;
const PROPERTY_CHANGE_MASK: c_long = 1 << 22;

/// Layout of an Xlib `XPropertyEvent`, which `XEvent` has no variant for. Only `window`, `atom` and
/// `state` are read; the other fields keep the layout right.
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(super) struct PropertyNote {
    type_: c_int,
    serial: c_ulong,
    send_event: Bool,
    display: *mut Display,
    pub(super) window: Window,
    pub(super) atom: Atom,
    time: Time,
    pub(super) state: c_int,
}

/// Units for a property read that must hold `bytes`: one unit past the rounded-up length, so a
/// value one byte over `bytes` is seen (`bytes_after != 0`) instead of silently cut short.
const fn read_units(bytes: usize) -> c_long {
    (bytes / 4 + 1) as c_long
}

/// The payload one drag serves and the INCR transfers still running for it.
pub(super) struct Outgoing {
    payload: Vec<u8>,
    transfers: Vec<OutgoingTransfer>,
}

struct OutgoingTransfer {
    window: Window,
    property: Atom,
    /// Bytes of the payload already written.
    offset: usize,
    /// Abort when no delete arrives by this instant; each chunk written refreshes it.
    idle_deadline: Instant,
    /// Abort at this instant whatever the progress.
    absolute_deadline: Instant,
}

impl OutgoingTransfer {
    fn deadline(&self) -> Instant {
        self.idle_deadline.min(self.absolute_deadline)
    }
}

impl Outgoing {
    pub(super) fn new(payload: Vec<u8>) -> Self {
        Self {
            payload,
            transfers: Vec::new(),
        }
    }

    /// Whether any INCR transfer is still running.
    pub(super) fn busy(&self) -> bool {
        !self.transfers.is_empty()
    }
}

/// Serves the drag's `text/uri-list` to `requestor`: directly when it fits one write, otherwise
/// by INCR. Returns `false` when the request must be refused (payload over the protocol cap, or
/// too many transfers already running).
///
/// # Safety
///
/// `display` must be live and `requestor` a valid window id.
pub(super) unsafe fn serve_uri_list(
    display: *mut Display,
    atoms: XdndAtoms,
    outgoing: &mut Outgoing,
    requestor: Window,
    property: Atom,
) -> bool {
    let len = outgoing.payload.len();
    if len > protocol::MAX_DROP_PAYLOAD_BYTES {
        return false;
    }
    // One live transfer per (window, property): a repeated request replaces the older one, so its
    // next chunk can never be written over the new answer.
    outgoing
        .transfers
        .retain(|t| t.window != requestor || t.property != property);
    if len <= DIRECT_PAYLOAD_BYTES {
        // SAFETY: the payload outlives the call that reads it.
        unsafe {
            XChangeProperty(
                display,
                requestor,
                property,
                atoms.uri_list,
                8,
                PROP_MODE_REPLACE,
                outgoing.payload.as_ptr(),
                len as c_int,
            );
        }
        return true;
    }
    if outgoing.transfers.len() >= MAX_OUTGOING_TRANSFERS {
        return false;
    }
    let size: [c_long; 1] = [len as c_long];
    // SAFETY: the size buffer outlives the call; the requestor is a valid window.
    unsafe {
        // Subscribe before announcing INCR so the requestor's delete cannot race the first chunk.
        XSelectInput(display, requestor, PROPERTY_CHANGE_MASK);
        XChangeProperty(
            display,
            requestor,
            property,
            atoms.incr,
            32,
            PROP_MODE_REPLACE,
            size.as_ptr().cast(),
            1,
        );
    }
    let now = Instant::now();
    outgoing.transfers.push(OutgoingTransfer {
        window: requestor,
        property,
        offset: 0,
        idle_deadline: now + SERVE_IDLE_TIMEOUT,
        absolute_deadline: now + SERVE_MAX_LIFETIME,
    });
    true
}

/// Answers a requestor's delete of an INCR property with the next chunk. The empty chunk after the
/// last data ends the transfer. Returns `false` when no transfer owns the property.
///
/// # Safety
///
/// `display` must be live and `window` a requestor this drag serves.
pub(super) unsafe fn serve_next_chunk(
    display: *mut Display,
    atoms: XdndAtoms,
    outgoing: &mut Outgoing,
    window: Window,
    property: Atom,
) -> bool {
    let Some(index) = outgoing
        .transfers
        .iter()
        .position(|t| t.window == window && t.property == property)
    else {
        return false;
    };
    let transfer = &mut outgoing.transfers[index];
    // Past its deadline the reap on the next loop turn aborts it; a late delete must not advance it.
    if Instant::now() >= transfer.deadline() {
        return true;
    }
    let start = transfer.offset;
    let end = (start + CHUNK_BYTES).min(outgoing.payload.len());
    let chunk = &outgoing.payload[start..end];
    // SAFETY: the chunk outlives the call; the window is a requestor of this drag.
    unsafe {
        XChangeProperty(
            display,
            window,
            property,
            atoms.uri_list,
            8,
            PROP_MODE_REPLACE,
            chunk.as_ptr(),
            chunk.len() as c_int,
        );
        XFlush(display);
    }
    transfer.offset = end;
    transfer.idle_deadline = Instant::now() + SERVE_IDLE_TIMEOUT;
    if start == outgoing.payload.len() {
        // That empty chunk was the terminator: the transfer is complete.
        // SAFETY: the display is live.
        unsafe { finish(display, &mut outgoing.transfers, index, false) };
    }
    true
}

/// Aborts every transfer past its deadline, whether idle or at its absolute lifetime.
///
/// # Safety
///
/// `display` must be live.
pub(super) unsafe fn reap_expired(display: *mut Display, outgoing: &mut Outgoing) {
    let now = Instant::now();
    let mut index = 0;
    while index < outgoing.transfers.len() {
        if outgoing.transfers[index].deadline() <= now {
            // SAFETY: the display is live.
            unsafe { finish(display, &mut outgoing.transfers, index, true) };
        } else {
            index += 1;
        }
    }
}

/// Aborts every transfer still running when the drag ends.
///
/// # Safety
///
/// `display` must be live.
pub(super) unsafe fn abort_all(display: *mut Display, outgoing: &mut Outgoing) {
    while let Some(index) = outgoing.transfers.len().checked_sub(1) {
        // SAFETY: the display is live.
        unsafe { finish(display, &mut outgoing.transfers, index, true) };
    }
}

/// Removes the transfer at `index`. An abort deletes its property, which is the signal to the
/// requestor (deleting, not an empty chunk, because an empty chunk reads as a complete value). The
/// PropertyNotify subscription on the requestor is dropped with its last transfer.
///
/// # Safety
///
/// `display` must be live.
unsafe fn finish(
    display: *mut Display,
    transfers: &mut Vec<OutgoingTransfer>,
    index: usize,
    abort: bool,
) {
    let transfer = transfers.swap_remove(index);
    // SAFETY: the display is live; the requestor's window id is only used in requests.
    unsafe {
        if abort {
            XDeleteProperty(display, transfer.window, transfer.property);
        }
        if transfers
            .iter()
            .all(|other| other.window != transfer.window)
        {
            XSelectInput(display, transfer.window, 0);
        }
    }
}

/// Reads the converted value of a drop from `property` on `window`, following ICCCM INCR. Returns
/// `None` when the value is absent, larger than the protocol cap, or abandoned by its owner.
///
/// # Safety
///
/// `display` must be live, and `window` and `atoms.data` must belong to this app.
pub(super) unsafe fn take_drop_value(
    display: *mut Display,
    window: Window,
    atoms: XdndAtoms,
) -> Option<Vec<u8>> {
    let property = atoms.data;
    // SAFETY: display and window are live; the property is this app's.
    let value = unsafe {
        get_property(
            display,
            window,
            property,
            read_units(protocol::MAX_DROP_PAYLOAD_BYTES),
            false,
        )
    }?;
    if value.type_ != atoms.incr {
        // SAFETY: as above. The value is consumed either way.
        unsafe { XDeleteProperty(display, window, property) };
        return (value.bytes_after == 0).then_some(value.bytes);
    }
    // The marker's first long is the announced size. Refuse one that cannot fit before waiting.
    let announced = first_long(&value.bytes).unwrap_or(u64::MAX);
    if announced > protocol::MAX_DROP_PAYLOAD_BYTES as u64 {
        // SAFETY: as above.
        unsafe { XDeleteProperty(display, window, property) };
        return None;
    }
    let mut attributes: XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: the attributes are a local out-parameter; the window is live.
    if unsafe { XGetWindowAttributes(display, window, &mut attributes) } == 0 {
        return None;
    }
    let mask = attributes.your_event_mask;
    // The marker is answered by deleting it, which asks the owner for chunk 1. Chunks arrive as
    // PropertyNotify on this window, so the window must select PropertyChange before that delete:
    // the owner writes chunk 1 only after it.
    // SAFETY: display and window are live.
    unsafe {
        XSelectInput(display, window, mask | PROPERTY_CHANGE_MASK);
        XDeleteProperty(display, window, property);
    }
    let mut deferred = Vec::new();
    // SAFETY: as above.
    let data = unsafe { read_chunks(display, window, property, &mut deferred) };
    // SAFETY: as above. Events this read does not own go back in their original order.
    unsafe {
        if data.is_none() {
            XDeleteProperty(display, window, property);
        }
        for event in deferred.iter_mut().rev() {
            XPutBackEvent(display, event);
        }
        XSelectInput(display, window, mask);
    }
    data
}

/// Collects the chunks of `property` on `window`. Each chunk is read by deleting it, which asks the
/// owner for the next one; an empty chunk ends the value.
///
/// # Safety
///
/// `display` must be live, and `window` and `property` must belong to this app.
unsafe fn read_chunks(
    display: *mut Display,
    window: Window,
    property: Atom,
    deferred: &mut Vec<XEvent>,
) -> Option<Vec<u8>> {
    let started = Instant::now();
    let absolute = started + RECEIVE_MAX_LIFETIME;
    let mut idle = started + RECEIVE_IDLE_TIMEOUT;
    let mut data = Vec::new();
    // Deletes of this read's own that are still queued as PropertyNotify. The marker's is first.
    let mut echoes = 1;
    loop {
        // SAFETY: as above.
        let announced = unsafe {
            await_new_value(
                display,
                window,
                property,
                idle.min(absolute),
                &mut echoes,
                deferred,
            )
        };
        if !announced {
            return None;
        }
        let remaining = protocol::MAX_DROP_PAYLOAD_BYTES - data.len();
        // SAFETY: as above.
        let chunk =
            unsafe { get_property(display, window, property, read_units(remaining), true) }?;
        if chunk.bytes_after != 0 {
            // Larger than the room left; the server kept it, so the caller deletes it.
            return None;
        }
        // Chunks are 8-bit file data. A 16- or 32-bit value would carry a different byte count.
        if !chunk.bytes.is_empty() && chunk.format != 8 {
            return None;
        }
        // The read deleted the chunk, so its delete echoes back as one more PropertyNotify.
        echoes += 1;
        idle = Instant::now() + RECEIVE_IDLE_TIMEOUT;
        if chunk.bytes.is_empty() {
            return Some(data);
        }
        if chunk.bytes.len() > remaining {
            return None;
        }
        data.extend_from_slice(&chunk.bytes);
    }
}

/// Waits until `property` on `window` announces a new value. Returns `false` at `deadline`, or
/// when the owner deleted the value (an abort: no delete of ours is outstanding). Our own delete
/// echoes are counted down in `echoes`. Other events are kept in `deferred` for the caller.
///
/// # Safety
///
/// `display` must be live.
unsafe fn await_new_value(
    display: *mut Display,
    window: Window,
    property: Atom,
    deadline: Instant,
    echoes: &mut usize,
    deferred: &mut Vec<XEvent>,
) -> bool {
    loop {
        if Instant::now() >= deadline {
            return false;
        }
        // SAFETY: the display is live; QUEUED_AFTER_FLUSH flushes and reads without blocking.
        if unsafe { XEventsQueued(display, QUEUED_AFTER_FLUSH) } == 0 {
            std::thread::sleep(RECEIVE_POLL);
            continue;
        }
        let mut raw = MaybeUninit::<XEvent>::uninit();
        // SAFETY: an event is queued, so XNextEvent returns without blocking.
        let event = unsafe {
            XNextEvent(display, raw.as_mut_ptr());
            raw.assume_init()
        };
        // SAFETY: type_ is the discriminator common to every XEvent arm.
        if unsafe { event.type_ } != PROPERTY_NOTIFY {
            deferred.push(event);
            continue;
        }
        // SAFETY: the discriminator selects PropertyNotify, whose layout PropertyNote mirrors.
        let note = unsafe { ptr::read(&event as *const XEvent as *const PropertyNote) };
        if note.window != window || note.atom != property {
            deferred.push(event);
            continue;
        }
        match note.state {
            PROPERTY_NEW_VALUE => return true,
            PROPERTY_DELETE if *echoes > 0 => *echoes -= 1,
            PROPERTY_DELETE => return false,
            _ => {}
        }
    }
}
