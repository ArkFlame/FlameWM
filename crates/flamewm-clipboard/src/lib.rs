//! The single owner of `FlameWM`'s X11 CLIPBOARD file selection.
//!
//! `set_files` publishes a file list from a background owner thread that serves
//! ICCCM requests until another client takes CLIPBOARD. `get_files` reads the
//! current owner with a bounded wait. Payload encoding lives in `codec`.
//!
//! Migration note: `crates/flamewm-screenshot/src/clipboard.rs` still carries its own
//! image/png owner. Move it onto `owner.rs` (a generic payload list) when that binary
//! is next touched; this crate does not edit the screenshot binary.

mod codec;
mod connect;
mod history;
mod keeper;
mod owner;

/// Starts the clipboard keeper (see `keeper.rs`): text, file lists and PNG images on CLIPBOARD survive
/// their owner window closing, in a history of up to 20 items and 32 MiB. Intended to be called once by
/// the window manager.
pub fn spawn_keeper(display: Option<&str>) -> Result<(), String> {
    keeper::spawn(display.map(str::to_owned))
}

/// Takes CLIPBOARD on `display` (or `$DISPLAY`) with `image/png` and serves it on the calling
/// thread until another client takes CLIPBOARD. For a short-lived helper process whose only job is
/// holding the selection: it blocks, so it must not run on a UI thread. The payload is validated
/// before any connection is made.
pub fn serve_png(display: Option<&str>, png: &[u8]) -> Result<(), String> {
    let payloads =
        codec::png_payloads(png).ok_or_else(|| "clipboard payload is not PNG".to_owned())?;
    owner::serve(display, "CLIPBOARD", payloads)
}

/// Like [`serve_png`], but takes ownership of the PNG bytes instead of copying them.
pub fn serve_png_owned(display: Option<&str>, png: Vec<u8>) -> Result<(), String> {
    let payloads =
        codec::png_payloads_owned(png).ok_or_else(|| "clipboard payload is not PNG".to_owned())?;
    owner::serve(display, "CLIPBOARD", payloads)
}

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, Property};
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

/// Upper bound for one `get_files` call to reach a target's answer (its
/// `SelectionNotify` and any non-INCR value), shared across fallback targets.
/// An INCR transfer that has answered may run past this: see
/// `INCR_IDLE_TIMEOUT`/`INCR_MAX_LIFETIME`.
const GET_TIMEOUT: Duration = Duration::from_millis(500);
/// How long an INCR transfer may go without a chunk before it is refused.
/// Each chunk read refreshes it, so a slowly-chunking owner making steady
/// progress is not cut off by `GET_TIMEOUT`. Mirrors `owner.rs`'s
/// `TRANSFER_IDLE_TIMEOUT`, so the reader gives up no later than the owner
/// itself would drop a stalled transfer.
const INCR_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// Absolute cap on one INCR transfer's lifetime, from its first chunk,
/// however steadily it progresses. Mirrors `owner.rs`'s
/// `TRANSFER_MAX_LIFETIME`: a trickling owner cannot pin the reader forever.
const INCR_MAX_LIFETIME: Duration = Duration::from_secs(30);
/// Largest text value the public `get_text`/`get_primary_text` read keeps, whole or summed across INCR
/// chunks. A bigger value is refused. The keeper reads text up to `MAX_ITEM_BYTES` instead.
const MAX_READ_BYTES: usize = 1 << 20;
/// Largest text, file list or PNG image the keeper reads and keeps, and the largest history item.
pub(crate) const MAX_ITEM_BYTES: usize = 16 << 20;
/// Request length in 32-bit units for a `limit`-byte cap: enough to see one byte past the cap, so an
/// oversize value is detected through `bytes_after` (or its length) instead of being pulled in full.
const fn read_units(limit: usize) -> u32 {
    (limit / 4 + 1) as u32
}
/// Number of data properties a requester rotates through, one per request. A request whose answer
/// arrives after its deadline leaves that answer on its own slot, so it cannot match a later request.
const DATA_SLOTS: usize = 4;
const DATA_PROPERTIES: [&str; DATA_SLOTS] = [
    "FLAMEWM_CLIPBOARD_DATA_0",
    "FLAMEWM_CLIPBOARD_DATA_1",
    "FLAMEWM_CLIPBOARD_DATA_2",
    "FLAMEWM_CLIPBOARD_DATA_3",
];
/// How long a timed-out request's late answer is still expected. Past this, a refusal for the same
/// target is taken as the current request's answer again.
const STALE_ANSWER_TTL: Duration = Duration::from_secs(5);
const UTF8_STRING: &str = "UTF8_STRING";
const STRING: &str = "STRING";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOp {
    Copy,
    Cut,
}

/// Thread-safe handle. Owners run on their own connections, so a handle can be
/// shared with `Arc` and used from several threads.
pub struct Clipboard {
    display: Option<String>,
    requester: Mutex<Requester>,
}

impl Clipboard {
    /// Connects using `$DISPLAY`.
    pub fn connect() -> Result<Self, String> {
        Self::connect_display(None)
    }

    /// Connects to `display`, or `$DISPLAY` when `None` (tests and multi-display tools).
    pub fn connect_display(display: Option<&str>) -> Result<Self, String> {
        Ok(Self {
            display: display.map(str::to_owned),
            requester: Mutex::new(Requester::connect(display)?),
        })
    }

    /// Takes CLIPBOARD and serves `paths` until another client replaces it. Returns once
    /// the selection is owned. Paths must be absolute.
    pub fn set_files(&self, paths: &[PathBuf], op: FileOp) -> Result<(), String> {
        if paths.is_empty() || !paths.iter().all(|path| path.is_absolute()) {
            return Err("clipboard files must be a non-empty list of absolute paths".into());
        }
        owner::spawn(
            self.display.clone(),
            "CLIPBOARD",
            codec::payloads(paths, op),
        )
    }

    /// Takes CLIPBOARD and serves `text` as UTF-8 text targets (`UTF8_STRING`, `text/plain;charset=utf-8`,
    /// `text/plain`, `TEXT`, and `STRING` for ASCII text) until another client replaces it. Returns once
    /// the selection is owned.
    pub fn set_text(&self, text: &str) -> Result<(), String> {
        owner::spawn(
            self.display.clone(),
            "CLIPBOARD",
            codec::text_payloads(text),
        )
    }

    /// Takes PRIMARY (the middle-click selection) and serves `text` like `set_text`.
    pub fn set_primary_text(&self, text: &str) -> Result<(), String> {
        owner::spawn(self.display.clone(), "PRIMARY", codec::text_payloads(text))
    }

    /// Reads text from PRIMARY with the same fallback and timeout as `get_text`.
    pub fn get_primary_text(&self) -> Result<Option<String>, String> {
        let deadline = Instant::now() + GET_TIMEOUT;
        let requester = self.requester.lock().map_err(err)?;
        requester.read_text(requester.primary, deadline, MAX_READ_BYTES)
    }

    /// Reads text from CLIPBOARD, preferring `UTF8_STRING` and falling back through
    /// `text/plain;charset=utf-8`, `text/plain`, `TEXT`, and `STRING`. Returns `Ok(None)` when the
    /// clipboard holds no text or the owner does not answer within 500 ms.
    pub fn get_text(&self) -> Result<Option<String>, String> {
        self.get_text_within(MAX_READ_BYTES)
    }

    /// `get_text` for a caller that keeps at most `limit` bytes. A value over `limit` is refused
    /// (`Ok(None)` for that target) and never truncated, so the result is always whole text. When
    /// a target is absent or over the limit, the next text target is requested under the same limit
    /// and deadline, so an oversize UTF-8 value with a small fallback value yields the fallback text.
    pub(crate) fn get_text_within(&self, limit: usize) -> Result<Option<String>, String> {
        let deadline = Instant::now() + GET_TIMEOUT;
        let requester = self.requester.lock().map_err(err)?;
        requester.read_text(requester.selection, deadline, limit)
    }

    /// Reads the file list on CLIPBOARD. Returns `Ok(None)` when the clipboard holds no
    /// file list, when the list is over `MAX_ITEM_BYTES`, or when the owner does not answer within 500 ms.
    pub fn get_files(&self) -> Result<Option<(Vec<PathBuf>, FileOp)>, String> {
        self.get_files_within(MAX_ITEM_BYTES)
    }

    /// `get_files` for a caller that keeps at most `limit` bytes of the list. A larger value is refused.
    pub(crate) fn get_files_within(
        &self,
        limit: usize,
    ) -> Result<Option<(Vec<PathBuf>, FileOp)>, String> {
        let deadline = Instant::now() + GET_TIMEOUT;
        let requester = self.requester.lock().map_err(err)?;
        if let Some(bytes) = requester.read_within(requester.gnome, deadline, limit)?
            && let Some((op, paths)) = codec::parse_gnome_files(&bytes)
            && !paths.is_empty()
        {
            return Ok(Some((paths, op)));
        }
        let Some(uri_list) = requester.read_within(requester.uri_list, deadline, limit)? else {
            return Ok(None);
        };
        let paths = codec::parse_uri_list(&uri_list);
        if paths.is_empty() {
            return Ok(None);
        }
        // The cut marker is optional. It gets its own deadline: a file list that used up the shared
        // one (a slow owner, or an INCR list that ran past it) must not leave the marker unread and
        // turn a cut into a copy.
        let cut_deadline = Instant::now() + GET_TIMEOUT;
        let op = match requester.read_within(requester.kde_cut, cut_deadline, limit)? {
            Some(bytes) => codec::parse_kde_cut(&bytes),
            None => FileOp::Copy,
        };
        Ok(Some((paths, op)))
    }

    /// Reads the `image/png` target of CLIPBOARD. `Ok(None)` when it is absent, over `limit` bytes,
    /// or unanswered within 500 ms.
    pub(crate) fn get_png_within(&self, limit: usize) -> Result<Option<Vec<u8>>, String> {
        let deadline = Instant::now() + GET_TIMEOUT;
        let requester = self.requester.lock().map_err(err)?;
        requester.read_within(requester.png, deadline, limit)
    }
}

/// Decodes a selection payload as text. Valid UTF-8 moves straight into the `String`; only bytes
/// that are not valid UTF-8 pay for the lossy replacement pass.
fn text_from_bytes(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| {
        let text = String::from_utf8_lossy(error.as_bytes()).into_owned();
        discard(error.into_bytes());
        text
    })
}

/// Overwrites a transient clipboard buffer before it is freed. `clear` and drop only deallocate, which
/// leaves the bytes readable in freed heap until a later allocation reuses the block.
fn discard(mut bytes: Vec<u8>) {
    codec::wipe_bytes(&mut bytes);
}

/// Decodes a `STRING` payload. ICCCM defines `STRING` as ISO-8859-1, so bytes that are not valid
/// UTF-8 are Latin-1 characters (one char per byte) instead of three-byte U+FFFD replacements;
/// valid UTF-8 (what many clients send in `STRING` anyway) is kept as is.
fn text_from_string_bytes(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => error
            .as_bytes()
            .iter()
            .map(|&byte| char::from(byte))
            .collect(),
    }
}

/// Requests that timed out while their owner's answer was still owed, per target. A later
/// `SelectionNotify` for such a target that is not the current request's answer belongs to one of
/// these and is dropped, so a late refusal is never read as the current one.
#[derive(Default)]
struct StaleAnswers {
    /// Target and time of each timed-out request whose answer may still arrive.
    pending: Vec<(Atom, Instant)>,
}

impl StaleAnswers {
    /// Notes that a request for `target` timed out at `now`.
    fn record(&mut self, target: Atom, now: Instant) {
        self.expire(now);
        self.pending.push((target, now));
    }

    /// Consumes one pending late answer for `target` and reports whether there was one.
    fn consume(&mut self, target: Atom, now: Instant) -> bool {
        self.expire(now);
        match self.pending.iter().position(|&(owed, _)| owed == target) {
            Some(index) => {
                self.pending.swap_remove(index);
                true
            }
            None => false,
        }
    }

    /// Drops entries older than `STALE_ANSWER_TTL`.
    fn expire(&mut self, now: Instant) {
        self.pending
            .retain(|&(_, at)| now.saturating_duration_since(at) < STALE_ANSWER_TTL);
    }
}

/// Requesting side: one connection and one helper window reused for every read.
struct Requester {
    conn: RustConnection,
    window: u32,
    /// Data property per request slot, rotated through by `next_property`.
    data: Vec<Atom>,
    /// Next slot in `data` to use.
    slot: Cell<usize>,
    /// Timed-out requests whose late answers must not be taken for later requests.
    stale: RefCell<StaleAnswers>,
    selection: Atom,
    incr: Atom,
    uri_list: Atom,
    gnome: Atom,
    kde_cut: Atom,
    utf8_string: Atom,
    string: Atom,
    primary: Atom,
    text_plain_utf8: Atom,
    text_plain: Atom,
    text: Atom,
    png: Atom,
}

impl Requester {
    fn connect(display: Option<&str>) -> Result<Self, String> {
        let (conn, screen) = connect::connect(display)?;
        let atoms = intern(
            &conn,
            &[
                "CLIPBOARD",
                "INCR",
                codec::URI_LIST,
                codec::GNOME_FILES,
                codec::KDE_CUT,
                UTF8_STRING,
                STRING,
                "PRIMARY",
                codec::TEXT_PLAIN_CHARSET_UTF8,
                codec::TEXT_PLAIN,
                codec::TEXT,
                codec::IMAGE_PNG,
            ],
        )?;
        let data = intern(&conn, &DATA_PROPERTIES)?;
        let window = owner::helper_window(&conn, screen)?;
        Ok(Self {
            conn,
            window,
            data,
            slot: Cell::new(0),
            stale: RefCell::new(StaleAnswers::default()),
            selection: atoms[0],
            incr: atoms[1],
            uri_list: atoms[2],
            gnome: atoms[3],
            kde_cut: atoms[4],
            utf8_string: atoms[5],
            string: atoms[6],
            primary: atoms[7],
            text_plain_utf8: atoms[8],
            text_plain: atoms[9],
            text: atoms[10],
            png: atoms[11],
        })
    }

    /// The data property for the next request. Slots rotate, so a request's answer lands on its own
    /// property and a late answer to an earlier request is never taken for this one.
    fn next_property(&self) -> Atom {
        let slot = self.slot.get();
        self.slot.set((slot + 1) % self.data.len());
        self.data[slot]
    }

    /// Reads the best text target on `selection` within `deadline`. UTF-8 targets are
    /// decoded as UTF-8; `text/plain`, `TEXT`, and `STRING` keep valid UTF-8 and otherwise
    /// fall back to Latin-1 bytes.
    fn read_text(
        &self,
        selection: Atom,
        deadline: Instant,
        limit: usize,
    ) -> Result<Option<String>, String> {
        let targets = [
            (self.utf8_string, true),
            (self.text_plain_utf8, true),
            (self.text_plain, false),
            (self.text, false),
            (self.string, false),
        ];
        for (target, utf8_declared) in targets {
            if let Some(bytes) = self.read_selection(selection, target, deadline, limit)? {
                return Ok(Some(if utf8_declared {
                    text_from_bytes(bytes)
                } else {
                    text_from_string_bytes(bytes)
                }));
            }
        }
        Ok(None)
    }

    /// Requests `target` from CLIPBOARD; `None` when refused, absent, or past `deadline`.
    fn read(&self, target: Atom, deadline: Instant) -> Result<Option<Vec<u8>>, String> {
        self.read_within(target, deadline, MAX_READ_BYTES)
    }

    /// `read` that refuses any value larger than `limit` bytes.
    fn read_within(
        &self,
        target: Atom,
        deadline: Instant,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        self.read_selection(self.selection, target, deadline, limit)
    }

    /// Requests `target` from `selection`; `None` when refused, absent, or past `deadline`.
    /// `deadline` bounds reaching the owner's answer; once an INCR transfer is
    /// under way it is instead bounded by chunk idleness and the absolute cap
    /// in `INCR_IDLE_TIMEOUT`/`INCR_MAX_LIFETIME`, so steady chunk progress is
    /// not refused merely for passing `deadline`. A value larger than `limit`
    /// bytes is refused, and the transfer stops once it exceeds `limit`.
    fn read_selection(
        &self,
        selection: Atom,
        target: Atom,
        deadline: Instant,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        // Each request names its own data property. A timed-out read leaves its answer in flight on
        // that older property; its `SelectionNotify` names that property, so it is never accepted as
        // this request's answer (which would make every later read one generation behind).
        let property = self.next_property();
        self.discard_stale_answer(property)?;
        self.conn
            .convert_selection(self.window, selection, target, property, CURRENT_TIME)
            .map_err(err)?;
        self.conn.flush().map_err(err)?;
        let notify = next_event(&self.conn, deadline, |event| {
            let Event::SelectionNotify(n) = event else {
                return false;
            };
            if n.requestor != self.window {
                return false;
            }
            if n.property == property && n.target == target {
                return true;
            }
            // Any other answer on this window belongs to an earlier request that timed out, and
            // consumes the owed answer for its target. A refusal for this target is accepted only
            // when none is owed.
            let late = self.stale.borrow_mut().consume(n.target, Instant::now());
            !late && n.property == NONE && n.target == target
        })?;
        let Some(Event::SelectionNotify(notify)) = notify else {
            // The owner's answer is still owed; remember it so it is not taken for a later request.
            self.stale.borrow_mut().record(target, Instant::now());
            return Ok(None);
        };
        if notify.property == NONE {
            return Ok(None);
        }
        let units = read_units(limit);
        let reply = self.take_property(property, AtomEnum::ANY, units)?;
        // An absent property (already deleted by an aborting owner between the
        // notify and this read) replies with type NONE, an empty value, and
        // `bytes_after` 0 -- indistinguishable by length from a written empty
        // value, but a written value always carries its target type. Refuse a
        // deleted property instead of returning it as an empty value.
        if reply.type_ == NONE {
            return Ok(None);
        }
        // `bytes_after` catches a value past the request. The length check catches a value that
        // fits the rounded-up request yet is still over `limit` (up to 3 bytes over).
        if reply.bytes_after != 0 || reply.value.len() > limit {
            discard(reply.value);
            self.release(property)?;
            return Ok(None);
        }
        if reply.type_ != self.incr {
            return Ok(Some(reply.value));
        }
        // ICCCM INCR: each chunk is announced by NewValue; reading it deletes it, which
        // asks the owner for the next one. An empty chunk ends the transfer. Once a chunk is
        // refused, the rest is drained without being kept, so the owner reaches its empty chunk
        // (or the transfer deadline passes) instead of waiting on a property nobody deletes.
        // From here the caller's `deadline` no longer applies: `idle_deadline` is refreshed
        // by each chunk read, and `absolute_deadline` caps the transfer's total lifetime.
        let started = Instant::now();
        let mut idle_deadline = started + INCR_IDLE_TIMEOUT;
        let absolute_deadline = started + INCR_MAX_LIFETIME;
        // The marker announces the total size. A value that cannot fit `limit` is refused from the
        // start: its chunks are still drained, but never stored. Otherwise the buffer is sized once
        // instead of regrown by doubling, which briefly held up to 1.5x the value.
        let announced = incr_size(&reply.value);
        let mut refused = announced.is_some_and(|size| size > limit);
        let mut data = Vec::with_capacity(if refused {
            0
        } else {
            announced.unwrap_or(0).min(limit)
        });
        // Own-delete echoes still queued for this reader. The helper window
        // selects PROPERTY_CHANGE (`owner.rs::helper_window`), so every
        // `take_property(delete = true)` above/below that removed a present
        // property queues exactly one DELETE PropertyNotify here, and the
        // owner can only act on its own copy of that delete before writing
        // the next chunk: in this reader's queue the echo therefore always
        // precedes the NEW_VALUE it provokes. Starts at 1 for the INCR
        // marker deleted by the initial `take_property` above. A DELETE
        // arriving at zero outstanding cannot be such an echo, so it is an
        // owner abort-delete delivered while waiting: refuse at once
        // instead of idling to `INCR_IDLE_TIMEOUT`.
        let mut outstanding_deletes = 1;
        loop {
            let transfer_deadline = idle_deadline.min(absolute_deadline);
            // A stream whose chunks are always already buffered never reaches the deadline
            // check inside `next_event`, so a never-terminating owner could keep this loop
            // (in particular the refused drain below) running past its deadline forever:
            // the absolute cap bounds even that case, idle refresh notwithstanding.
            if Instant::now() >= transfer_deadline {
                self.release(property)?;
                return Ok(None);
            }
            let ready = next_event(&self.conn, transfer_deadline, |event| {
                self.account_late_answer(event);
                let Event::PropertyNotify(p) = event else {
                    return false;
                };
                if p.window != self.window || p.atom != property {
                    return false;
                }
                match p.state {
                    Property::NEW_VALUE => true,
                    // Own-delete echo: account for it and keep waiting through it.
                    Property::DELETE if outstanding_deletes > 0 => {
                        outstanding_deletes -= 1;
                        false
                    }
                    // DELETE with no echo outstanding: an abort-delete, not ours.
                    Property::DELETE => true,
                    _ => false,
                }
            })?;
            if ready.is_none() {
                self.release(property)?;
                return Ok(None);
            }
            if matches!(&ready, Some(Event::PropertyNotify(p)) if p.state == Property::DELETE) {
                return Ok(None);
            }
            // Ask only for what can still be kept: the bytes left under `limit` (none once
            // refused, so a refused tail is drained a few bytes at a time instead of a full
            // cap per chunk). `read_units` rounds up and asks one unit past, so a chunk past
            // the remainder is still caught by `bytes_after`/`accumulate` and never kept.
            let remaining = if refused {
                0
            } else {
                limit.saturating_sub(data.len())
            };
            let reply = self.take_property(property, AtomEnum::ANY, read_units(remaining))?;
            // A chunk announced by NewValue may be deleted before this read
            // lands when the owner aborts (`abort_transfers` in `owner.rs`
            // deletes, never writes an empty final chunk). The reader then
            // wakes on the already-queued NewValue, reads an absent property
            // (type NONE, empty, `bytes_after` 0) and would otherwise take
            // that empty read for the terminator chunk, returning the data
            // accumulated so far as a silently truncated complete value. The
            // real terminator is a written empty chunk carrying the target
            // type, so type NONE means aborted: refuse, never complete.
            if reply.type_ == NONE {
                return Ok(None);
            }
            // This take removed the present chunk (or, on the partial-read
            // path below, `release` deletes the remainder it left): exactly
            // one DELETE echo is now queued for this reader, counted before
            // the next wait so an owner abort-delete cannot be mistaken for it.
            outstanding_deletes += 1;
            // A chunk was read: the owner is making progress, so its idle
            // window restarts. `absolute_deadline` still caps the total.
            idle_deadline = Instant::now() + INCR_IDLE_TIMEOUT;
            if reply.bytes_after != 0 {
                // The chunk is past the request, so the server kept it: delete it to release the owner.
                refused = true;
                discard(std::mem::take(&mut data));
                self.release(property)?;
                continue;
            }
            let chunk = reply.value;
            if chunk.is_empty() {
                return Ok(if refused { None } else { Some(data) });
            }
            if !refused && !accumulate(&mut data, &chunk, limit) {
                refused = true;
                discard(std::mem::take(&mut data));
            }
            // The chunk's bytes were copied into `data` or are refused; wipe the transient copy too.
            discard(chunk);
        }
    }

    /// Clears the request's data property before it is requested: an answer left there by an earlier
    /// request in the same slot is deleted, and everything already queued on this connection is
    /// dropped. The drain is non-blocking; events still in flight are filtered by property instead.
    fn discard_stale_answer(&self, property: Atom) -> Result<(), String> {
        self.conn
            .delete_property(self.window, property)
            .map_err(err)?;
        while let Some(event) = self.conn.poll_for_event().map_err(err)? {
            self.account_late_answer(&event);
        }
        Ok(())
    }

    /// Accounts for a `SelectionNotify` on this window that no current request is waiting for. It is
    /// a late answer to a timed-out request, so it consumes the owed answer for its target. Every
    /// current request's answer is received by `read_selection`, so nothing else reaches here.
    fn account_late_answer(&self, event: &Event) {
        if let Event::SelectionNotify(n) = event
            && n.requestor == self.window
        {
            self.stale.borrow_mut().consume(n.target, Instant::now());
        }
    }

    /// Deletes `property`, so an owner waiting for its deletion (ICCCM INCR) is released.
    fn release(&self, property: Atom) -> Result<(), String> {
        self.conn
            .delete_property(self.window, property)
            .map_err(err)?;
        self.conn.flush().map_err(err)
    }

    /// Reads and deletes `property`. Asks for at most `units` 32-bit units; the caller refuses a
    /// reply whose `bytes_after` is nonzero, because that value is larger than the cap.
    fn take_property(
        &self,
        property: Atom,
        ty: impl Into<Atom>,
        units: u32,
    ) -> Result<x11rb::protocol::xproto::GetPropertyReply, String> {
        self.conn
            .get_property(true, self.window, property, ty, 0, units)
            .map_err(err)?
            .reply()
            .map_err(err)
    }
}

/// The total size an INCR marker announces: one 32-bit value in the requestor's byte order (the same
/// order `advertised` reads TARGETS in). `None` when the marker is not 4 bytes.
fn incr_size(marker: &[u8]) -> Option<usize> {
    let bytes: [u8; 4] = marker.try_into().ok()?;
    usize::try_from(u32::from_ne_bytes(bytes)).ok()
}

/// Appends one INCR chunk unless the total would pass `limit`. False means refuse the value.
fn accumulate(data: &mut Vec<u8>, chunk: &[u8], limit: usize) -> bool {
    if data.len() + chunk.len() > limit {
        return false;
    }
    data.extend_from_slice(chunk);
    true
}

/// Waits for an event matching `wanted` or returns `None` at `deadline`. Never blocks forever.
fn next_event(
    conn: &RustConnection,
    deadline: Instant,
    mut wanted: impl FnMut(&Event) -> bool,
) -> Result<Option<Event>, String> {
    loop {
        while let Some(event) = conn.poll_for_event().map_err(err)? {
            if wanted(&event) {
                return Ok(Some(event));
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        // Block on the X socket until a reply arrives or the deadline passes, instead of a 2 ms poll.
        // Events already buffered by `poll_for_event` are drained at the top of the loop.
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

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Interns `names` with all requests pipelined before the first reply.
fn intern(conn: &RustConnection, names: &[&str]) -> Result<Vec<Atom>, String> {
    let cookies = names
        .iter()
        .map(|name| conn.intern_atom(false, name.as_bytes()).map_err(err))
        .collect::<Result<Vec<_>, _>>()?;
    cookies
        .into_iter()
        .map(|cookie| Ok(cookie.reply().map_err(err)?.atom))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nIHDR";

    #[test]
    fn non_png_payload_is_rejected_before_connecting() {
        // A bogus display proves no connection was attempted: the error is the payload check.
        assert_eq!(
            serve_png(Some(":no-such-display-999"), b"GIF89a").unwrap_err(),
            "clipboard payload is not PNG"
        );
        assert_eq!(
            serve_png(Some(":no-such-display-999"), b"").unwrap_err(),
            "clipboard payload is not PNG"
        );
    }

    #[test]
    fn unreachable_display_fails_instead_of_claiming_clipboard() {
        assert!(serve_png(Some(":no-such-display-999"), PNG).is_err());
    }

    #[test]
    fn accumulate_refuses_a_value_past_the_cap() {
        let mut data = vec![0_u8; MAX_READ_BYTES - 4];
        assert!(accumulate(&mut data, &[1, 2, 3, 4], MAX_READ_BYTES));
        assert_eq!(data.len(), MAX_READ_BYTES);
        assert!(!accumulate(&mut data, &[9], MAX_READ_BYTES));
        assert_eq!(data.len(), MAX_READ_BYTES, "a refused chunk is not kept");
    }

    #[test]
    fn incr_marker_announces_its_size_or_is_malformed() {
        assert_eq!(incr_size(&(1_u32 << 20).to_ne_bytes()), Some(1 << 20));
        assert_eq!(incr_size(&0_u32.to_ne_bytes()), Some(0));
        assert_eq!(incr_size(&[1, 2, 3]), None);
        assert_eq!(incr_size(&[0; 8]), None);
    }

    #[test]
    fn oversize_announcement_is_refused_before_any_chunk() {
        let refused =
            |announced: Option<usize>| announced.is_some_and(|size| size > MAX_READ_BYTES);
        assert!(refused(incr_size(
            &(MAX_READ_BYTES as u32 + 1).to_ne_bytes()
        )));
        assert!(!refused(incr_size(&(MAX_READ_BYTES as u32).to_ne_bytes())));
        assert!(
            !refused(incr_size(&[0; 2])),
            "a malformed marker is not an oversize one"
        );
    }

    #[test]
    fn read_request_asks_for_one_byte_past_the_cap() {
        let units = read_units(MAX_READ_BYTES) as usize;
        assert!(units * 4 > MAX_READ_BYTES);
        assert!((units - 1) * 4 <= MAX_READ_BYTES);
    }

    #[test]
    fn connect_to_missing_display_is_an_error() {
        assert!(Clipboard::connect_display(Some(":no-such-display-999")).is_err());
    }

    #[test]
    fn late_answer_is_dropped_only_for_a_recorded_target() {
        let base = Instant::now();
        let mut stale = StaleAnswers::default();
        assert!(!stale.consume(1, base), "nothing timed out yet");
        stale.record(1, base);
        assert!(
            !stale.consume(2, base),
            "another target is not owed this answer"
        );
        assert!(
            stale.consume(1, base),
            "the timed-out target's late answer is consumed"
        );
        assert!(
            !stale.consume(1, base),
            "one late answer per timed-out request"
        );
    }

    #[test]
    fn each_timed_out_request_owes_one_late_answer() {
        let base = Instant::now();
        let mut stale = StaleAnswers::default();
        stale.record(1, base);
        stale.record(1, base + Duration::from_millis(100));
        assert!(stale.consume(1, base + Duration::from_millis(200)));
        assert!(stale.consume(1, base + Duration::from_millis(200)));
        assert!(!stale.consume(1, base + Duration::from_millis(200)));
    }

    #[test]
    fn pending_answer_expires_after_the_ttl() {
        let base = Instant::now();
        let mut stale = StaleAnswers::default();
        stale.record(1, base);
        let just_before = base + STALE_ANSWER_TTL - Duration::from_millis(1);
        let at_ttl = base + STALE_ANSWER_TTL;
        assert!(
            stale.consume(1, just_before),
            "still owed just before the ttl"
        );
        stale.record(1, base);
        assert!(!stale.consume(1, at_ttl), "no longer owed at the ttl");
    }

    #[test]
    fn expired_entries_are_pruned_when_recording() {
        let base = Instant::now();
        let mut stale = StaleAnswers::default();
        stale.record(1, base);
        stale.record(2, base + STALE_ANSWER_TTL);
        assert_eq!(stale.pending.len(), 1, "the entry past the ttl is dropped");
        assert_eq!(stale.pending[0].0, 2);
    }
}
