//! Text selections outlive their client, as in `KWin`/`Klipper` and the smithay anvil example.
//!
//! When a client offers a text selection, the compositor reads the text once and re-publishes it as a
//! compositor-owned selection. The owner can then exit and paste still works. Smithay clears a dead
//! client's selection silently, so owner exit never reaches `SelectionHandler::new_selection`; only an
//! explicit clear (a focused client sending a null selection) does, which drops the cached text. A
//! selection larger than `MAX_TEXT_BYTES` or unreadable within `READ_TIMEOUT` is not kept.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use flamewm_api::clipboard::ClipboardHistoryEntry;
use rustix::event::{PollFd, PollFlags};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::Errno;
use smithay::input::Seat;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    request_primary_client_selection, set_primary_selection,
};

use crate::state::State;

/// Text mime types in preference order; the first one a source offers is the one read.
pub const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// Largest selection kept. Bigger selections are dropped and the selection is not re-published.
pub const MAX_TEXT_BYTES: usize = 1 << 20;
/// A source that has not finished sending within this time is not kept.
pub const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// Bytes one readiness turn may read before it yields the loop. Level-triggered, so the rest of a
/// large selection is read on the next turn.
const READ_TURN_BYTES: usize = 256 << 10;
/// Clipboard history length. Klipper's default (`klipper/historymodel.cpp`, `MaxClipItems`).
pub const HISTORY_LEN: usize = 20;
/// Total bytes across history entries. Entries are shared with the current selection, so this cap
/// bounds retained clipboard RAM without copying anything when an entry is kept or re-selected.
pub const MAX_HISTORY_BYTES: usize = 8 << 20;
/// Preview length in characters for one history entry.
pub const PREVIEW_CHARS: usize = 120;
/// KDE/KeePassXC convention (`x-kde-passwordManagerHint`): a source offering it holds a secret.
pub const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// True when a selection's offered mime types mark it as a password-manager secret.
pub fn is_sensitive(offered: &[String]) -> bool {
    offered.iter().any(|mime| mime == PASSWORD_HINT)
}

/// Single-line preview of a history entry: the first non-empty line, trimmed, at most
/// `PREVIEW_CHARS` characters (ellipsis when cut).
pub fn preview(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    // Count only past the cap: a long single-line selection is not scanned to its end.
    if line.chars().take(PREVIEW_CHARS + 1).count() <= PREVIEW_CHARS {
        return line.to_owned();
    }
    flamewm_api::format::truncate_chars(line, PREVIEW_CHARS - 1)
}

/// Newest-first history of distinct text entries on CLIPBOARD. Each entry has a stable id.
/// Pure memory: no I/O, no timers.
#[derive(Default)]
pub struct TextHistory {
    next_id: u64,
    items: VecDeque<HistoryItem>,
    bytes: usize,
    /// Advanced by every mutation (`push` that keeps text, `clear`), so a reader can tell whether
    /// the listed summaries changed since it last looked without rebuilding them.
    revision: u64,
}

/// One kept entry. The preview is computed once at push, so listing never rescans the text.
/// The bytes are shared with the selection slot, so keeping an entry copies no payload.
struct HistoryItem {
    id: u64,
    bytes: Arc<Vec<u8>>,
    preview: String,
}

impl Drop for HistoryItem {
    /// Overwrites the kept text and its preview when the entry is evicted, cleared or the history
    /// goes away, as the X11 keeper's history does, so a copied secret does not stay readable in
    /// freed memory. The payload is shared with the selection slot: it is wiped here only when
    /// this entry holds the last reference; a payload the selection slot still holds is only freed
    /// by its last holder, as before.
    fn drop(&mut self) {
        wipe_shared(&mut self.bytes);
        let mut preview = std::mem::take(&mut self.preview).into_bytes();
        preview.fill(0);
        let _ = std::hint::black_box(&preview);
    }
}

impl TextHistory {
    /// Adds `bytes` at the front, moving an equal entry there with a fresh id. Returns false for
    /// empty text, non-UTF-8 bytes, or text above `MAX_TEXT_BYTES`. The caller passes the slot's
    /// shared bytes, so history never duplicates the text.
    pub fn push(&mut self, bytes: Arc<Vec<u8>>) -> bool {
        if bytes.is_empty() || bytes.len() > MAX_TEXT_BYTES {
            return false;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return false;
        };
        if let Some(pos) = self.items.iter().position(|item| item.bytes == bytes) {
            self.bytes -= self.items[pos].bytes.len();
            self.items.remove(pos);
        }
        self.next_id += 1;
        let preview = preview(text);
        self.bytes += bytes.len();
        self.items.push_front(HistoryItem {
            id: self.next_id,
            bytes,
            preview,
        });
        while self.items.len() > HISTORY_LEN || self.bytes > MAX_HISTORY_BYTES {
            let Some(old) = self.items.pop_back() else {
                break;
            };
            self.bytes -= old.bytes.len();
        }
        self.revision += 1;
        true
    }

    /// Mutation counter for the listed summaries: unchanged means `summaries()` would return the
    /// same entries, previews and lengths.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Listed entries newest first: id, preview and byte length. Never the full text.
    pub fn summaries(&self) -> Vec<ClipboardHistoryEntry> {
        self.items
            .iter()
            .map(|item| ClipboardHistoryEntry {
                id: item.id,
                preview: item.preview.clone(),
                len: item.bytes.len(),
            })
            .collect()
    }

    /// Shared bytes of entry `id`; re-selecting it copies a refcount, not the text.
    pub fn get(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map(|item| Arc::clone(&item.bytes))
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.bytes = 0;
        self.revision += 1;
    }
}

/// Whether clipboard history may be recorded, listed or re-selected. A held lock turns all three
/// off: text copied before or during the lock is not reachable by same-UID clients.
#[must_use]
pub const fn history_visible(session_locked: bool) -> bool {
    !session_locked
}

/// The preferred text mime type among those a selection offers, or None for a non-text selection.
pub fn pick_text_mime(offered: &[String]) -> Option<&'static str> {
    TEXT_MIMES
        .into_iter()
        .find(|mime| offered.iter().any(|o| o == mime))
}

/// Overwrites a payload when its last holder lets go, so a copied secret does not stay readable in
/// freed memory. A payload still shared (a history entry or the selection) is left for its last holder.
fn wipe_shared(bytes: &mut Arc<Vec<u8>>) {
    if let Some(bytes) = Arc::get_mut(bytes) {
        bytes.fill(0);
        // A plain dead store could be optimized away; observing the buffer keeps the overwrite.
        let _ = std::hint::black_box(&*bytes);
    }
}

/// Wipes the payload a slot held before it was replaced or cleared.
fn wipe_kept(previous: Option<Kept>) {
    if let Some(mut kept) = previous {
        wipe_shared(&mut kept.bytes);
    }
}

/// Bytes kept for one selection target, with the UTF-8 verdict cached at completion so serving a
/// paste never rescans a large payload on the compositor loop.
struct Kept {
    mime: &'static str,
    bytes: Arc<Vec<u8>>,
    utf8: bool,
}

fn kept_bytes(mime: &'static str, bytes: Arc<Vec<u8>>) -> Kept {
    let utf8 = std::str::from_utf8(&bytes).is_ok();
    Kept { mime, bytes, utf8 }
}

/// Text kept for one selection target. Generations invalidate reads that were started for an
/// earlier selection, so a late read cannot replace a newer one.
#[derive(Default)]
pub struct TextSlot {
    generation: u64,
    kept: Option<Kept>,
}

impl TextSlot {
    /// A new selection replaces the old text. Returns the generation the read must present.
    pub fn begin(&mut self) -> u64 {
        self.clear();
        self.generation
    }

    /// True while no newer selection or clear has happened since `generation` was issued.
    pub fn is_current(&self, generation: u64) -> bool {
        generation == self.generation
    }

    /// Explicit clear, or the start of a replacement. Invalidates any read in flight.
    pub fn clear(&mut self) {
        self.generation += 1;
        wipe_kept(self.kept.take());
    }

    /// Keeps the bytes of a finished read. Returns false, and keeps nothing, when the read is stale,
    /// the source was unreadable (`None`), empty, or larger than `MAX_TEXT_BYTES`.
    pub fn complete(
        &mut self,
        generation: u64,
        mime: &'static str,
        bytes: Option<Vec<u8>>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let kept = bytes
            .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_TEXT_BYTES)
            .map(|bytes| kept_bytes(mime, Arc::new(bytes)));
        let stored = kept.is_some();
        wipe_kept(std::mem::replace(&mut self.kept, kept));
        stored
    }

    /// Keeps shared bytes already known to be UTF-8 text (a history entry). No copy, no rescan.
    pub fn complete_utf8(
        &mut self,
        generation: u64,
        mime: &'static str,
        bytes: Arc<Vec<u8>>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let kept = (!bytes.is_empty() && bytes.len() <= MAX_TEXT_BYTES).then_some(Kept {
            mime,
            bytes,
            utf8: true,
        });
        let stored = kept.is_some();
        wipe_kept(std::mem::replace(&mut self.kept, kept));
        stored
    }

    /// The kept bytes as a slice. Only tests read a borrowed slice; serving uses `bytes`.
    #[cfg(test)]
    pub fn text(&self, mime: &str) -> Option<&[u8]> {
        self.matching(mime).map(|kept| kept.bytes.as_slice())
    }

    /// Shared handle to the kept bytes for a paste, so serving does not copy the payload on the loop.
    pub fn bytes(&self, mime: &str) -> Option<Arc<Vec<u8>>> {
        self.matching(mime).map(|kept| Arc::clone(&kept.bytes))
    }

    fn matching(&self, mime: &str) -> Option<&Kept> {
        self.kept.as_ref().filter(|kept| {
            kept.mime == mime
                || (kept.utf8 && TEXT_MIMES.contains(&kept.mime) && TEXT_MIMES.contains(&mime))
        })
    }

    /// Mime types a re-published selection offers. UTF-8 text advertises every text target, so a
    /// client that asks for `text/plain`, `UTF8_STRING` or `text/plain;charset=utf-8` finds it.
    pub fn offers(&self) -> Vec<String> {
        match self.kept.as_ref() {
            Some(kept) if kept.utf8 && TEXT_MIMES.contains(&kept.mime) => {
                TEXT_MIMES.iter().map(|m| (*m).to_owned()).collect()
            }
            Some(kept) => vec![kept.mime.to_owned()],
            None => Vec::new(),
        }
    }
}

/// Clipboard and PRIMARY text slots, held by `CompatState`.
#[derive(Default)]
pub struct TextPersistence {
    clipboard: TextSlot,
    primary: TextSlot,
    /// Clipboard text history (PRIMARY is not recorded).
    pub history: TextHistory,
}

impl TextPersistence {
    pub fn slot(&self, ty: SelectionTarget) -> &TextSlot {
        match ty {
            SelectionTarget::Clipboard => &self.clipboard,
            SelectionTarget::Primary => &self.primary,
        }
    }

    pub fn slot_mut(&mut self, ty: SelectionTarget) -> &mut TextSlot {
        match ty {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        }
    }
}

impl State {
    /// A client offered `offered` on `ty`: read its text off the loop and keep it. Any other selection
    /// drops the previous text immediately.
    pub(crate) fn read_client_selection(
        &mut self,
        ty: SelectionTarget,
        offered: &[String],
        seat: Seat<Self>,
    ) {
        // Password-manager secrets are never kept, in the slot or in the history.
        let Some(mime) = pick_text_mime(offered).filter(|_| !is_sensitive(offered)) else {
            self.compat.clipboard.slot_mut(ty).clear();
            return;
        };
        let generation = self.compat.clipboard.slot_mut(ty).begin();
        // Smithay reports the new owner before it stores the selection, so the request waits for idle.
        self.loop_handle.insert_idle(move |state| {
            state.start_text_read(ty, generation, mime, seat);
        });
    }

    fn start_text_read(
        &mut self,
        ty: SelectionTarget,
        generation: u64,
        mime: &'static str,
        seat: Seat<Self>,
    ) {
        if !self.compat.clipboard.slot(ty).is_current(generation) {
            return;
        }
        let Ok((reader, writer)) = std::io::pipe() else {
            return;
        };
        // Nonblocking: a readiness event with nothing to read must never block the compositor loop.
        let reader = OwnedFd::from(reader);
        if set_nonblocking(&reader).is_err() {
            return;
        }
        let writer = OwnedFd::from(writer);
        let requested = match ty {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&seat, mime.to_owned(), writer)
                    .map_err(|error| error.to_string())
            }
            SelectionTarget::Primary => {
                request_primary_client_selection(&seat, mime.to_owned(), writer)
                    .map_err(|error| error.to_string())
            }
        };
        if let Err(error) = requested {
            flamewm_api::diag_eprintln!("flamewm-wayland: keep {ty:?} text: {error}");
            return;
        }

        // Both sources share their token so whichever finishes first removes the other.
        let timer_token = Rc::new(Cell::new(None::<RegistrationToken>));
        let read_token = Rc::new(Cell::new(None::<RegistrationToken>));
        let handle = self.loop_handle.clone();
        let timer = handle.insert_source(Timer::from_duration(READ_TIMEOUT), {
            let read_token = read_token.clone();
            move |_, (), state: &mut State| {
                if let Some(token) = read_token.take() {
                    state.loop_handle.remove(token);
                }
                state.finish_text_read(ty, generation, mime, None);
                TimeoutAction::Drop
            }
        });
        let Ok(timer) = timer else { return };
        timer_token.set(Some(timer));

        let mut bytes = Vec::new();
        // One buffer for the whole transfer: every read of every turn reuses it.
        let mut chunk = [0_u8; 16 * 1024];
        // The fd is nonblocking, so a read with nothing queued returns WouldBlock at once.
        let read = handle.insert_source(
            Generic::new(File::from(reader), Interest::READ, Mode::Level),
            move |_, reader, state: &mut State| {
                // A selection replaced or cleared since this request is not kept: stop reading now.
                if !state.compat.clipboard.slot(ty).is_current(generation) {
                    if let Some(token) = timer_token.take() {
                        state.loop_handle.remove(token);
                    }
                    return Ok(PostAction::Remove);
                }
                // `NoIoDrop` only derefs to the file; `&File` implements `Read`, so read through it.
                let mut source: &File = reader.as_ref();
                let kept = match read_turn(&mut source, &mut bytes, &mut chunk, READ_TURN_BYTES) {
                    // Drained for now, or this turn spent its budget: the source fires again.
                    Turn::Blocked | Turn::Yield => return Ok(PostAction::Continue),
                    Turn::Eof => Some(std::mem::take(&mut bytes)),
                    Turn::Abandon => None,
                };
                if let Some(token) = timer_token.take() {
                    state.loop_handle.remove(token);
                }
                state.finish_text_read(ty, generation, mime, kept);
                Ok(PostAction::Remove)
            },
        );
        if let Ok(token) = read {
            read_token.set(Some(token));
        }
    }

    /// Keeps a finished read and re-publishes its text as a compositor-owned selection.
    fn finish_text_read(
        &mut self,
        ty: SelectionTarget,
        generation: u64,
        mime: &'static str,
        bytes: Option<Vec<u8>>,
    ) {
        if !self
            .compat
            .clipboard
            .slot_mut(ty)
            .complete(generation, mime, bytes)
        {
            return;
        }
        if ty == SelectionTarget::Clipboard
            && history_visible(self.session_locked)
            && let Some(bytes) = self.compat.clipboard.slot(ty).bytes(mime)
        {
            // Shared with the slot: keeping history costs a refcount, not another copy of the text.
            self.compat.clipboard.history.push(bytes);
        }
        let seat = self.seat.clone();
        let offers = self.compat.clipboard.slot(ty).offers();
        match ty {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display, &seat, offers, ());
            }
            SelectionTarget::Primary => set_primary_selection(&self.display, &seat, offers, ()),
        }
    }
}

impl State {
    /// Clipboard history as the control surface lists it (ids and previews).
    /// Empty while locked: the control surface lists whatever this returns, so a locked session
    /// exposes no history to same-UID clients.
    pub(crate) fn clipboard_history(&self) -> Vec<ClipboardHistoryEntry> {
        if !history_visible(self.session_locked) {
            return Vec::new();
        }
        self.compat.clipboard.history.summaries()
    }

    /// Stamp for what `clipboard_history()` returns: the history revision, plus whether it is
    /// visible at all (a lock empties the list without touching the history). Equal stamps mean
    /// the same list, so a caller can skip rebuilding it.
    #[must_use]
    pub(crate) fn clipboard_history_revision(&self) -> (u64, bool) {
        (
            self.compat.clipboard.history.revision(),
            history_visible(self.session_locked),
        )
    }

    /// Makes history entry `id` the CLIPBOARD selection, served like a kept owner's text. False when
    /// the id is unknown or the session is locked.
    pub(crate) fn select_clipboard_history(&mut self, id: u64) -> bool {
        if !history_visible(self.session_locked) {
            return false;
        }
        let Some(bytes) = self.compat.clipboard.history.get(id) else {
            return false;
        };
        let slot = self.compat.clipboard.slot_mut(SelectionTarget::Clipboard);
        let generation = slot.begin();
        slot.complete_utf8(generation, TEXT_MIMES[0], bytes);
        let offers = history_offers(slot.offers());
        // Smithay does not forward a compositor-set selection to X11: without this an X client that
        // owned CLIPBOARD keeps serving its old text. Claiming it routes X paste reads to the slot.
        if let Some(xwm) = self.xwm.as_mut()
            && let Err(error) = xwm.new_selection(SelectionTarget::Clipboard, Some(offers.clone()))
        {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: clipboard history bridge to X11 failed: {error}"
            );
        }
        let seat = self.seat.clone();
        set_data_device_selection(&self.display, &seat, offers, ());
        true
    }

    /// Empties the clipboard history. The current selection is left as it is.
    pub(crate) fn clear_clipboard_history(&mut self) {
        self.compat.clipboard.history.clear();
    }
}

/// Offers for a history entry made CLIPBOARD: the slot's mime types, or `text/plain;charset=utf-8`
/// when the slot has none, so `text/plain` and `UTF8_STRING` clients paste it too.
fn history_offers(mut offers: Vec<String>) -> Vec<String> {
    if offers.is_empty() {
        offers.push(TEXT_MIMES[0].to_owned());
    }
    offers
}

/// Most paste writer threads alive at once. A paste past this is refused and its fd closed, so the
/// requesting client reads EOF instead of waiting on a thread that never comes.
pub const MAX_PASTE_WRITERS: usize = 8;
/// Overall time one paste writer may spend delivering its text before its fd is closed.
pub const PASTE_WRITE_DEADLINE: Duration = Duration::from_secs(5);
/// Paste writer threads currently alive.
static PASTE_WRITERS: AtomicUsize = AtomicUsize::new(0);

/// One live paste writer. Dropping it releases its place under the cap, on every exit path.
struct WriterSlot(&'static AtomicUsize);

impl WriterSlot {
    /// Takes a place when fewer than `max` writers are alive. The count rises only through a
    /// successful compare-and-swap, so concurrent pastes cannot overshoot the cap.
    fn acquire(counter: &'static AtomicUsize, max: usize) -> Option<Self> {
        let mut live = counter.load(Ordering::Acquire);
        loop {
            if live >= max {
                return None;
            }
            match counter.compare_exchange_weak(live, live + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(Self(counter)),
                Err(actual) => live = actual,
            }
        }
    }
}

impl Drop for WriterSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Why a bounded paste write stopped before every byte was delivered.
#[derive(Debug, PartialEq, Eq)]
enum WriteStop {
    /// The reader did not drain its pipe before the deadline.
    Deadline,
    /// The reader closed its end, or the fd cannot be written.
    Failed,
}

fn set_nonblocking(fd: &OwnedFd) -> rustix::io::Result<()> {
    let flags = fcntl_getfl(fd)?;
    fcntl_setfl(fd, flags | OFlags::NONBLOCK)
}

/// One nonblocking pass: writes `bytes[*written..]` until everything is out (`Ok(true)`) or the
/// pipe is full (`Ok(false)`). `*written` keeps the progress, so a later pass resumes at that
/// offset. The fd must already be nonblocking.
fn write_available(fd: &OwnedFd, bytes: &[u8], written: &mut usize) -> Result<bool, WriteStop> {
    while *written < bytes.len() {
        match rustix::io::write(fd, &bytes[*written..]) {
            Ok(0) => return Err(WriteStop::Failed),
            Ok(n) => *written += n,
            Err(error) if error == Errno::INTR => {}
            Err(error) if error == Errno::AGAIN => return Ok(false),
            Err(_) => return Err(WriteStop::Failed),
        }
    }
    Ok(true)
}

/// Writes the rest of `bytes` from `*written` to `fd`, waiting for writability while the reader's
/// pipe is full, bounded by the time left before `deadline`. The fd must already be nonblocking.
/// The caller owns the fd and closes it by dropping it.
fn write_rest(
    fd: &OwnedFd,
    bytes: &[u8],
    written: &mut usize,
    deadline: Instant,
) -> Result<(), WriteStop> {
    while !write_available(fd, bytes, written)? {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(WriteStop::Deadline);
        }
        wait_writable(fd, left).map_err(|_| WriteStop::Failed)?;
    }
    Ok(())
}

/// What one readiness turn of a text read ended with.
#[derive(Debug, PartialEq, Eq)]
enum Turn {
    /// The writer closed its end: the bytes are the whole selection.
    Eof,
    /// The pipe is empty for now: wait for the next readiness event.
    Blocked,
    /// The turn spent `READ_TURN_BYTES`: more may be queued, so yield the loop.
    Yield,
    /// A read failed, or the selection grew past `MAX_TEXT_BYTES`: it is not kept.
    Abandon,
}

/// Reads from `reader` into `bytes` until the reader is empty (`WouldBlock`), ends (`Ok(0)`),
/// fails, grows `bytes` past `MAX_TEXT_BYTES`, or this turn has read `turn_cap` bytes.
/// Interrupted reads are retried. `chunk` is the reusable read buffer.
fn read_turn<R: Read>(
    reader: &mut R,
    bytes: &mut Vec<u8>,
    chunk: &mut [u8],
    turn_cap: usize,
) -> Turn {
    let mut read_this_turn = 0;
    loop {
        if read_this_turn >= turn_cap {
            return Turn::Yield;
        }
        match reader.read(chunk) {
            Ok(0) => return Turn::Eof,
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
                if bytes.len() > MAX_TEXT_BYTES {
                    return Turn::Abandon;
                }
                read_this_turn += n;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Turn::Blocked,
            Err(_) => return Turn::Abandon,
        }
    }
}

/// Blocks until `fd` is writable or `budget` runs out. An interrupted poll counts as a wake-up; the
/// caller re-checks the deadline. A reader hang-up surfaces as `EPIPE` on the next write.
fn wait_writable(fd: &OwnedFd, budget: Duration) -> rustix::io::Result<()> {
    let timeout = poll_timeout(budget);
    let mut fds = [PollFd::new(fd, PollFlags::OUT)];
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(_) => Ok(()),
        Err(error) if error == Errno::INTR => Ok(()),
        Err(error) => Err(error),
    }
}

/// Converts a budget into the `Timespec` that `rustix::event::poll` takes.
fn poll_timeout(budget: Duration) -> rustix::time::Timespec {
    rustix::time::Timespec {
        tv_sec: budget.as_secs() as _,
        tv_nsec: i64::from(budget.subsec_nanos()),
    }
}

/// Writes kept text into a paste's fd on a worker thread, bounded in time and in live writers.
/// Takes the slot's shared bytes, so the compositor thread never copies the payload. A paste past
/// the writer cap is refused with a log line; the fd is dropped, so the reader sees EOF.
pub fn write_off_loop(bytes: Arc<Vec<u8>>, fd: OwnedFd) {
    let deadline = Instant::now() + PASTE_WRITE_DEADLINE;
    let mut written = 0;
    // Inline fast path: a paste the pipe takes at once never costs a thread. Only the unwritten
    // remainder moves to a worker, at the same offset and under the same deadline.
    let inline = set_nonblocking(&fd)
        .map_err(|_| WriteStop::Failed)
        .and_then(|()| write_available(&fd, &bytes, &mut written));
    match inline {
        Ok(true) => return,
        Ok(false) => {}
        Err(stop) => {
            flamewm_api::diag_eprintln!("flamewm-wayland: paste write stopped: {stop:?}");
            return;
        }
    }
    let Some(slot) = WriterSlot::acquire(&PASTE_WRITERS, MAX_PASTE_WRITERS) else {
        flamewm_api::diag_eprintln!(
            "flamewm-wayland: paste refused: {MAX_PASTE_WRITERS} writers already live"
        );
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("paste-writer".to_owned())
        .spawn(move || {
            let _slot = slot;
            let mut offset = written;
            if let Err(stop) = write_rest(&fd, &bytes, &mut offset, deadline) {
                flamewm_api::diag_eprintln!("flamewm-wayland: paste write stopped: {stop:?}");
            }
            // `fd` drops here, closing it on success, deadline or failure.
        });
    if let Err(error) = spawned {
        // The closure was dropped unrun: its slot and fd are released with it.
        flamewm_api::diag_eprintln!("flamewm-wayland: paste writer not started: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_timeout_splits_the_budget_into_seconds_and_nanoseconds() {
        let split = poll_timeout(Duration::from_millis(1500));
        assert_eq!(split.tv_sec, 1);
        assert_eq!(split.tv_nsec, 500_000_000);
        let sub_second = poll_timeout(Duration::from_micros(250));
        assert_eq!(sub_second.tv_sec, 0);
        assert_eq!(sub_second.tv_nsec, 250_000);
    }

    #[test]
    fn a_held_lock_hides_clipboard_history() {
        assert!(!history_visible(true));
        assert!(history_visible(false));
    }

    #[test]
    fn history_offers_keep_the_slot_types_and_fall_back_to_utf8_text() {
        assert_eq!(history_offers(Vec::new()), mimes(&[TEXT_MIMES[0]]));
        let kept = mimes(&["text/plain", "UTF8_STRING"]);
        assert_eq!(history_offers(kept.clone()), kept);
    }

    fn mimes(list: &[&str]) -> Vec<String> {
        list.iter().map(|m| (*m).to_owned()).collect()
    }

    #[test]
    fn utf8_mime_is_preferred_over_plain_and_utf8_string() {
        assert_eq!(
            pick_text_mime(&mimes(&[
                "UTF8_STRING",
                "text/plain",
                "text/plain;charset=utf-8"
            ])),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(
            pick_text_mime(&mimes(&["text/plain", "UTF8_STRING"])),
            Some("text/plain")
        );
        assert_eq!(
            pick_text_mime(&mimes(&["UTF8_STRING"])),
            Some("UTF8_STRING")
        );
        assert_eq!(pick_text_mime(&mimes(&["image/png", "text/html"])), None);
        assert_eq!(pick_text_mime(&[]), None);
    }

    #[test]
    fn selection_at_cap_is_kept_and_one_byte_over_is_dropped() {
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        assert!(slot.complete(generation, "text/plain", Some(vec![b'a'; MAX_TEXT_BYTES])));
        assert_eq!(
            slot.text("text/plain").map(<[u8]>::len),
            Some(MAX_TEXT_BYTES)
        );

        let generation = slot.begin();
        assert!(!slot.complete(
            generation,
            "text/plain",
            Some(vec![b'a'; MAX_TEXT_BYTES + 1])
        ));
        assert!(
            slot.text("text/plain").is_none(),
            "an oversize selection must not keep an older text"
        );
    }

    #[test]
    fn completed_selection_reuses_the_read_buffer() {
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        let bytes = b"kept".to_vec();
        let ptr = bytes.as_ptr();
        assert!(slot.complete(generation, "text/plain", Some(bytes)));
        assert_eq!(slot.bytes("text/plain").unwrap().as_ptr(), ptr);
    }

    #[test]
    fn unreadable_or_empty_source_keeps_nothing() {
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        assert!(
            !slot.complete(generation, "text/plain", None),
            "timeout or io error"
        );
        let generation = slot.begin();
        assert!(
            !slot.complete(generation, "text/plain", Some(Vec::new())),
            "empty text"
        );
    }

    #[test]
    fn owner_exit_keeps_text_while_explicit_clear_drops_it() {
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        assert!(slot.complete(
            generation,
            "text/plain;charset=utf-8",
            Some(b"kept".to_vec())
        ));
        // Owner exit delivers no event, so nothing touches the slot: the text stays available.
        assert_eq!(slot.text("text/plain;charset=utf-8"), Some(&b"kept"[..]));
        // An explicit clear from a focused client drops it, and a read started before the clear is stale.
        let in_flight = slot.begin();
        slot.clear();
        assert!(!slot.complete(in_flight, "text/plain", Some(b"late".to_vec())));
        assert!(slot.text("text/plain").is_none());
        assert!(slot.text("text/plain;charset=utf-8").is_none());
    }

    #[test]
    fn stale_read_cannot_replace_a_newer_selection() {
        let mut slot = TextSlot::default();
        let old = slot.begin();
        let new = slot.begin();
        assert!(!slot.complete(old, "text/plain", Some(b"old".to_vec())));
        assert!(slot.complete(new, "text/plain", Some(b"new".to_vec())));
        assert_eq!(slot.text("text/plain"), Some(&b"new"[..]));
    }

    #[test]
    fn writer_cap_refuses_past_max_and_frees_on_drop() {
        static LIVE: AtomicUsize = AtomicUsize::new(0);
        let held: Vec<WriterSlot> = (0..MAX_PASTE_WRITERS)
            .map(|_| WriterSlot::acquire(&LIVE, MAX_PASTE_WRITERS).expect("under the cap"))
            .collect();
        assert!(
            WriterSlot::acquire(&LIVE, MAX_PASTE_WRITERS).is_none(),
            "the writer past the cap is refused"
        );
        drop(held);
        assert_eq!(LIVE.load(Ordering::Acquire), 0);
        assert!(WriterSlot::acquire(&LIVE, MAX_PASTE_WRITERS).is_some());
    }

    #[test]
    fn nonblocking_reader_returns_again_instead_of_blocking() {
        let (reader, _writer) = std::io::pipe().expect("pipe");
        let reader = OwnedFd::from(reader);
        set_nonblocking(&reader).expect("nonblocking");
        let mut buf = [0_u8; 8];
        let error = rustix::io::read(&reader, &mut buf).expect_err("no data written yet");
        assert_eq!(error, Errno::AGAIN);
    }

    #[test]
    fn stalled_reader_hits_the_deadline_and_the_write_gives_up() {
        let (reader, writer) = std::io::pipe().expect("pipe");
        let fd = OwnedFd::from(writer);
        set_nonblocking(&fd).expect("nonblocking");
        // Far larger than a pipe buffer, and the reader never reads: the write cannot finish.
        let payload = vec![b'x'; 1 << 20];
        let started = Instant::now();
        let mut written = 0;
        let outcome = write_rest(
            &fd,
            &payload,
            &mut written,
            Instant::now() + Duration::from_millis(100),
        );
        assert_eq!(outcome, Err(WriteStop::Deadline));
        assert!(
            written < payload.len(),
            "a stalled pipe cannot take the whole payload"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "gave up near the deadline, not after the reader"
        );
        drop(fd);
        drop(reader);
    }

    #[test]
    fn draining_reader_gets_every_byte_within_the_deadline() {
        use std::io::Read;
        let (mut reader, writer) = std::io::pipe().expect("pipe");
        let fd = OwnedFd::from(writer);
        set_nonblocking(&fd).expect("nonblocking");
        let payload = vec![b'y'; 1 << 20];
        let expected = payload.len();
        let drain = std::thread::spawn(move || {
            let mut got = Vec::new();
            reader.read_to_end(&mut got).expect("read");
            got.len()
        });
        let mut written = 0;
        let outcome = write_rest(
            &fd,
            &payload,
            &mut written,
            Instant::now() + Duration::from_secs(5),
        );
        drop(fd);
        assert_eq!(outcome, Ok(()));
        assert_eq!(written, expected);
        assert_eq!(drain.join().expect("drain thread"), expected);
    }

    #[test]
    fn inline_pass_stops_on_a_full_pipe_and_the_remainder_resumes_at_its_offset() {
        let (mut reader, writer) = std::io::pipe().expect("pipe");
        let fd = OwnedFd::from(writer);
        set_nonblocking(&fd).expect("nonblocking");
        let payload: Vec<u8> = (0..1_usize << 20).map(|i| (i % 251) as u8).collect();
        let mut written = 0;
        assert_eq!(write_available(&fd, &payload, &mut written), Ok(false));
        assert!(
            written > 0 && written < payload.len(),
            "stopped partway: {written}"
        );
        let first = written;
        let expected = payload.clone();
        let drain = std::thread::spawn(move || {
            let mut got = Vec::new();
            reader.read_to_end(&mut got).expect("read");
            got
        });
        let outcome = write_rest(
            &fd,
            &payload,
            &mut written,
            Instant::now() + Duration::from_secs(10),
        );
        drop(fd);
        assert_eq!(outcome, Ok(()));
        assert!(written > first);
        let got = drain.join().expect("drain thread");
        assert!(got == expected, "the reader sees every byte once, in order");
    }

    /// Scripted reader: each step is data or an error; once exhausted it reports end of file.
    struct Script(VecDeque<std::io::Result<Vec<u8>>>);

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(Err(error)) => Err(error),
                Some(Ok(data)) => {
                    assert!(data.len() <= buf.len(), "a script step must fit the chunk");
                    buf[..data.len()].copy_from_slice(&data);
                    Ok(data.len())
                }
            }
        }
    }

    /// Reader that never runs dry.
    struct Endless;

    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf.fill(b'z');
            Ok(buf.len())
        }
    }

    #[test]
    fn a_turn_reads_until_the_pipe_is_empty_then_waits_for_the_next_event() {
        let mut reader = Script(
            vec![
                Ok(b"abc".to_vec()),
                Ok(b"def".to_vec()),
                Err(std::io::Error::from(ErrorKind::WouldBlock)),
            ]
            .into(),
        );
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        let turn = read_turn(&mut reader, &mut bytes, &mut chunk, usize::MAX);
        assert_eq!(turn, Turn::Blocked);
        assert_eq!(bytes, b"abcdef");
    }

    #[test]
    fn a_turn_ends_at_end_of_file_with_the_whole_selection() {
        let mut reader = Script(vec![Ok(b"done".to_vec())].into());
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        assert_eq!(
            read_turn(&mut reader, &mut bytes, &mut chunk, usize::MAX),
            Turn::Eof
        );
        assert_eq!(bytes, b"done");
    }

    #[test]
    fn a_turn_yields_after_its_byte_budget_and_keeps_what_it_read() {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 1024];
        let turn = read_turn(&mut Endless, &mut bytes, &mut chunk, 4096);
        assert_eq!(turn, Turn::Yield);
        assert_eq!(bytes.len(), 4096);
    }

    #[test]
    fn an_interrupted_read_is_retried_inside_the_turn() {
        let mut reader = Script(
            vec![
                Err(std::io::Error::from(ErrorKind::Interrupted)),
                Ok(b"hi".to_vec()),
                Err(std::io::Error::from(ErrorKind::WouldBlock)),
            ]
            .into(),
        );
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        assert_eq!(
            read_turn(&mut reader, &mut bytes, &mut chunk, usize::MAX),
            Turn::Blocked
        );
        assert_eq!(bytes, b"hi");
    }

    #[test]
    fn a_selection_past_the_cap_is_abandoned_mid_turn() {
        let steps: Vec<std::io::Result<Vec<u8>>> =
            (0..17).map(|_| Ok(vec![b'a'; 64 << 10])).collect();
        let mut reader = Script(steps.into());
        let mut bytes = Vec::new();
        let mut chunk = vec![0_u8; 64 << 10];
        assert_eq!(
            read_turn(&mut reader, &mut bytes, &mut chunk, usize::MAX),
            Turn::Abandon
        );
    }

    #[test]
    fn a_read_error_abandons_the_selection() {
        let mut reader = Script(vec![Err(std::io::Error::from(ErrorKind::BrokenPipe))].into());
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        assert_eq!(
            read_turn(&mut reader, &mut bytes, &mut chunk, usize::MAX),
            Turn::Abandon
        );
    }

    fn arc(text: &str) -> Arc<Vec<u8>> {
        Arc::new(text.as_bytes().to_vec())
    }

    fn text_entry(history: &TextHistory) -> Vec<String> {
        history
            .summaries()
            .into_iter()
            .map(|entry| entry.preview)
            .collect()
    }

    #[test]
    fn history_is_newest_first_and_dedupe_moves_to_front() {
        let mut history = TextHistory::default();
        assert!(history.push(arc("one")));
        assert!(history.push(arc("two")));
        assert!(history.push(arc("three")));
        assert_eq!(text_entry(&history), ["three", "two", "one"]);
        assert!(history.push(arc("one")));
        assert_eq!(text_entry(&history), ["one", "three", "two"]);
        let ids: Vec<u64> = history.summaries().iter().map(|entry| entry.id).collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            3
        );
    }

    #[test]
    fn history_keeps_twenty_entries_and_evicts_oldest() {
        let mut history = TextHistory::default();
        for tag in 0..=HISTORY_LEN {
            assert!(history.push(arc(&format!("item {tag}"))));
        }
        assert_eq!(history.summaries().len(), HISTORY_LEN);
        assert_eq!(
            history.summaries().first().map(|e| e.preview.as_str()),
            Some("item 20")
        );
        assert!(history.summaries().iter().all(|e| e.preview != "item 0"));
    }

    #[test]
    fn history_rejects_empty_and_oversize_and_clears() {
        let mut history = TextHistory::default();
        assert!(!history.push(arc("")));
        assert!(!history.push(Arc::new(vec![b'x'; MAX_TEXT_BYTES + 1])));
        assert!(history.push(Arc::new(vec![b'x'; MAX_TEXT_BYTES])));
        assert_eq!(history.summaries().len(), 1);
        history.clear();
        assert_eq!(history.summaries().len(), 0);
    }

    #[test]
    fn history_byte_cap_evicts_oldest_entries() {
        let mut history = TextHistory::default();
        let per_item = MAX_TEXT_BYTES;
        let keep = MAX_HISTORY_BYTES / per_item;
        for tag in 0..=keep {
            let mut bytes = vec![b'a' + (tag % 26) as u8; per_item];
            bytes[0] = b'0' + (tag % 10) as u8;
            assert!(history.push(Arc::new(bytes)));
        }
        assert_eq!(history.summaries().len(), keep);
    }

    #[test]
    fn history_select_by_id_and_unknown_id() {
        let mut history = TextHistory::default();
        history.push(arc("first"));
        history.push(arc("second"));
        let first_id = history.summaries().last().unwrap().id;
        assert_eq!(
            history.get(first_id).as_deref().map(Vec::as_slice),
            Some(&b"first"[..])
        );
        assert_eq!(history.get(u64::MAX), None);
    }

    #[test]
    fn sensitive_hint_marks_selection_secret() {
        assert!(is_sensitive(&mimes(&["text/plain", PASSWORD_HINT])));
        assert!(!is_sensitive(&mimes(&["text/plain;charset=utf-8"])));
    }

    #[test]
    fn preview_is_one_line_and_capped() {
        assert_eq!(preview("  first line \nsecond"), "first line");
        assert_eq!(preview("\n\n  \nreal"), "real");
        assert_eq!(preview(""), "");
        let long = "a".repeat(300);
        let shown = preview(&long);
        assert_eq!(shown.chars().count(), PREVIEW_CHARS);
        assert!(shown.ends_with('\u{2026}'));
    }

    #[test]
    fn utf8_text_is_served_and_offered_for_every_text_target() {
        // Browser-style owner offers only text/plain; the re-published selection must still satisfy
        // a terminal that asks for text/plain;charset=utf-8 (repro: scripts in .agents/runtime/paste).
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        slot.complete(generation, "text/plain", Some(b"x".to_vec()));
        assert_eq!(slot.text("text/plain"), Some(&b"x"[..]));
        assert_eq!(slot.text("UTF8_STRING"), Some(&b"x"[..]));
        assert_eq!(slot.text("text/plain;charset=utf-8"), Some(&b"x"[..]));
        assert_eq!(slot.offers(), TEXT_MIMES.map(str::to_owned).to_vec());
        assert!(slot.text("text/html").is_none());
    }

    #[test]
    fn non_utf8_text_is_served_and_offered_only_as_its_own_mime() {
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        slot.complete(generation, "text/plain", Some(vec![0xff, b'a']));
        assert_eq!(slot.offers(), vec!["text/plain".to_owned()]);
        assert_eq!(slot.text("text/plain"), Some(&[0xff, b'a'][..]));
        assert!(slot.text("UTF8_STRING").is_none());
    }

    #[test]
    fn replacing_kept_text_keeps_only_the_new_payload() {
        let mut slot = TextSlot::default();
        let generation = slot.begin();
        assert!(slot.complete(generation, "text/plain", Some(b"secret".to_vec())));
        let generation = slot.begin();
        assert!(slot.complete(generation, "text/plain", Some(b"next".to_vec())));
        assert_eq!(slot.text("text/plain"), Some(&b"next"[..]));
    }
}
