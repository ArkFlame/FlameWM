//! Selections outlive their client, as in `KWin`/`Klipper` and the smithay anvil example.
//!
//! When a client offers a selection, the compositor reads its targets once and re-publishes them as a
//! compositor-owned selection. Text, file lists (`text/uri-list`, `x-special/gnome-copied-files`, the KDE
//! cut flag) and `image/png` are kept, with the same caps as the X11 keeper (`flamewm-clipboard`'s
//! `history.rs`). The owner can then exit and paste still works. Smithay clears a dead client's selection
//! silently, so owner exit never reaches `SelectionHandler::new_selection`; only an explicit clear (a
//! focused client sending a null selection) does, which drops the cached targets. A target larger than
//! its cap, idle for `READ_IDLE_TIMEOUT`, or still arriving after its max lifetime is not kept.
//!
//! X11 owners (XWayland) are read the same way, through the XWM's transfer, from `XwmHandler::new_selection`.
//! An X11 owner that exits is an XFixes "owner gone" event that smithay reports as `cleared_selection`,
//! which cannot tell an exit from an explicit release: kept text survives both, and the X side claims
//! the selection again so X clients can still paste it. Only a compositor-owned Wayland selection is
//! treated as the X mirror, so that NONE never clears a newer Wayland copy, including the echo of our own
//! release.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::ops::Deref;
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
    clear_data_device_selection, request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, request_primary_client_selection, set_primary_selection,
};

use crate::state::State;

/// Text mime types in preference order; the first one a source offers is the one read.
pub const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];
/// Largest kept target (text, file list or PNG image) and largest history item. Same as the X11 keeper.
/// A bigger target is not kept; a selection keeps the targets that fit.
pub const MAX_ITEM_BYTES: usize = 16 << 20;
/// A source that sends nothing for this long is not kept. Every arriving chunk restarts it, so a
/// slow but steady source is not cut off.
pub const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(2);
/// Absolute cap on one target's read, from its request, however steadily the source sends. Matches the
/// X11 keeper's INCR transfer lifetime, so a `MAX_ITEM_BYTES` target has time to finish.
pub const READ_MAX_LIFETIME: Duration = Duration::from_secs(30);
/// Bytes one readiness turn may read before it yields the loop. Level-triggered, so the rest of a
/// large selection is read on the next turn.
const READ_TURN_BYTES: usize = 256 << 10;
/// Clipboard history length. Klipper's default (`klipper/historymodel.cpp`, `MaxClipItems`).
pub const HISTORY_LEN: usize = 20;
/// Total bytes across history items, the X11 keeper's cap. Items are shared with the current selection,
/// so this cap bounds retained clipboard RAM without copying anything when an item is kept or re-selected.
pub const MAX_HISTORY_BYTES: usize = 32 << 20;
// The history preview is shared with the X11 keeper (`flamewm-api`), so both backends list alike.
pub use flamewm_api::clipboard::{PREVIEW_CHARS, preview};
/// KDE/KeePassXC convention (`x-kde-passwordManagerHint`): a source offering it holds a secret.
pub const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";
/// Targets kept beside text, named as the X11 keeper's codec names them.
const URI_LIST: &str = "text/uri-list";
const GNOME_FILES: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";
const IMAGE_PNG: &str = "image/png";
/// First eight bytes of every PNG file.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// True when a selection's offered mime types mark it as a password-manager secret.
pub fn is_sensitive(offered: &[String]) -> bool {
    offered.iter().any(|mime| mime == PASSWORD_HINT)
}

/// Whether bytes read for `mime` are kept: non-empty, within `MAX_ITEM_BYTES`, and a PNG file when the
/// mime is `image/png`.
fn usable_target(mime: &str, bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes.len() <= MAX_ITEM_BYTES
        && (mime != IMAGE_PNG || bytes.starts_with(PNG_SIGNATURE))
}

/// The targets one offer is read for, in read order. Files (with the KDE cut flag and a text target)
/// beat an image, which beats text. The primary selection keeps text only.
fn wanted_targets(ty: SelectionTarget, offered: &[String]) -> Vec<&'static str> {
    let text = pick_text_mime(offered);
    if ty == SelectionTarget::Primary {
        return text.into_iter().collect();
    }
    let has = |mime: &str| offered.iter().any(|offer| offer == mime);
    if has(GNOME_FILES) || has(URI_LIST) {
        let mut wanted: Vec<&'static str> = [GNOME_FILES, URI_LIST, KDE_CUT]
            .into_iter()
            .filter(|mime| has(mime))
            .collect();
        wanted.extend(text);
        return wanted;
    }
    if has(IMAGE_PNG) {
        return vec![IMAGE_PNG];
    }
    text.into_iter().collect()
}

/// The targets to read for a client's new selection. Nothing is read while the session is locked, and
/// a password-manager secret is never read.
fn targets_to_read(
    ty: SelectionTarget,
    offered: &[String],
    session_locked: bool,
) -> Vec<&'static str> {
    if !history_visible(session_locked) || is_sensitive(offered) {
        return Vec::new();
    }
    wanted_targets(ty, offered)
}

/// Decodes the `%XX` escapes of a URI path. A malformed escape is kept as written.
fn decode_path(path: &[u8]) -> String {
    let mut out = Vec::with_capacity(path.len());
    let mut rest = path;
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%'
            && let [high, low, after @ ..] = tail
            && let (Some(high), Some(low)) = (hex_digit(*high), hex_digit(*low))
        {
            out.push(high * 16 + low);
            rest = after;
        } else {
            out.push(byte);
            rest = tail;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).map(|digit| digit as u8)
}

/// Most further paths a file-list preview counts. Past it the count reads `+N+`, so the scan on the loop
/// stays bounded however long the list is.
const FILE_COUNT_CAP: usize = 1000;
/// Raw bytes of the first path a preview decodes. Each decoded byte costs at most three raw bytes and a
/// character at most four bytes, so this many raw bytes always hold `PREVIEW_CHARS` characters or more.
const PREVIEW_PATH_SCAN: usize = 12 * PREVIEW_CHARS;

/// Preview of a file list: its first path (decoded), then how many more follow. Reads the `file://`
/// lines of a `text/uri-list` or `x-special/gnome-copied-files` payload. Works on bytes and decodes
/// only what it shows, so a large list is not validated or copied whole on the loop.
fn file_preview(list: &[u8]) -> Option<String> {
    let mut paths = list
        .split(|byte| *byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"file://"));
    let raw = paths.next()?;
    let first = preview(&decode_path(&raw[..raw.len().min(PREVIEW_PATH_SCAN)]));
    if first.is_empty() {
        return None;
    }
    Some(match paths.take(FILE_COUNT_CAP).count() {
        0 => first,
        more if more < FILE_COUNT_CAP => format!("{first} (+{more})"),
        _ => format!("{first} (+{FILE_COUNT_CAP}+)"),
    })
}

/// The target kept for exactly `mime`, if any.
fn target<'a>(targets: &'a [Kept], mime: &str) -> Option<&'a Kept> {
    targets.iter().find(|kept| kept.mime == mime)
}

/// The entry's preview: its file list, its image size, or its text. None when there is nothing to show,
/// such as non-UTF-8 text, which history does not list.
fn preview_of(targets: &[Kept]) -> Option<String> {
    let list = target(targets, URI_LIST).or_else(|| target(targets, GNOME_FILES));
    if let Some(files) = list.and_then(|list| file_preview(list.bytes.as_slice())) {
        return Some(files);
    }
    if let Some(png) = target(targets, IMAGE_PNG) {
        return Some(flamewm_api::clipboard::image_preview(png.bytes.as_slice()));
    }
    let text = targets.iter().find(|kept| kept.utf8)?;
    Some(preview(std::str::from_utf8(text.bytes.as_slice()).ok()?))
}

/// The targets of a selection the history keeps, in read order: each usable target, skipping any that
/// would take the total past `MAX_ITEM_BYTES`. A target left out does not drop the others.
fn fitting_targets(targets: Vec<Kept>) -> Vec<Kept> {
    let mut total = 0;
    targets
        .into_iter()
        .filter(|kept| {
            let len = kept.bytes.len();
            if !usable_target(kept.mime, kept.bytes.as_slice()) || total + len > MAX_ITEM_BYTES {
                return false;
            }
            total += len;
            true
        })
        .collect()
}

/// The preview and total size of the targets a history entry keeps, or None: no targets, or nothing to
/// preview. The caller passes `fitting_targets`, so the total is within `MAX_ITEM_BYTES`.
fn admit(targets: &[Kept]) -> Option<(String, usize)> {
    if targets.is_empty() {
        return None;
    }
    let len: usize = targets.iter().map(|kept| kept.bytes.len()).sum();
    Some((preview_of(targets)?, len))
}

/// The bytes of one kept target, shared by `Arc` between the selection slot, history entries and any paste
/// writer still sending them. Its own `Drop` overwrites the bytes, and `Drop` runs exactly once, when the
/// last `Arc` clone goes, whichever holder that is. So a copied secret never stays readable in freed memory,
/// and no holder has to know whether it is the last one.
#[derive(PartialEq, Eq)]
pub struct Payload(Vec<u8>);

impl Deref for Payload {
    type Target = Vec<u8>;

    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl From<Vec<u8>> for Payload {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl Drop for Payload {
    fn drop(&mut self) {
        wipe_buffer(&mut self.0);
    }
}

/// One kept target: the bytes a client reads for `mime`. The selection slot and the history share its
/// payload, so keeping an item copies no bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Kept {
    mime: &'static str,
    bytes: Arc<Payload>,
    /// UTF-8 text, checked once when kept, so serving a paste never rescans it.
    utf8: bool,
}

impl Kept {
    /// Keeps `bytes` as the target for `mime`. The caller has checked `usable_target`.
    pub fn new(mime: &'static str, bytes: Vec<u8>) -> Self {
        let utf8 = TEXT_MIMES.contains(&mime) && std::str::from_utf8(&bytes).is_ok();
        Self {
            mime,
            bytes: Arc::new(Payload(bytes)),
            utf8,
        }
    }

    /// Whether this target answers a read for `mime`. UTF-8 text answers every text mime.
    fn serves(&self, mime: &str) -> bool {
        self.mime == mime
            || (self.utf8 && TEXT_MIMES.contains(&self.mime) && TEXT_MIMES.contains(&mime))
    }
}

/// Newest-first history of distinct selections on CLIPBOARD (text, file lists, PNG images). Each entry
/// has a stable id. Pure memory: no I/O, no timers.
#[derive(Default)]
pub struct ClipHistory {
    next_id: u64,
    items: VecDeque<HistoryItem>,
    bytes: usize,
    /// Advanced by every mutation (`push` that keeps an item, `clear`), so a reader can tell whether
    /// the listed summaries changed since it last looked without rebuilding them.
    revision: u64,
}

/// One kept entry. The preview is computed once at push, so listing never rescans the targets.
/// The targets are shared with the selection slot, so keeping an entry copies no payload.
struct HistoryItem {
    id: u64,
    targets: Vec<Kept>,
    preview: String,
    /// Total bytes of `targets`, which is what the byte cap counts.
    len: usize,
}

impl Drop for HistoryItem {
    /// Overwrites the preview when the entry is evicted, cleared or the history goes away, as the X11
    /// keeper's history does. Each target's `Payload` wipes its bytes once no other holder has them.
    fn drop(&mut self) {
        let mut preview = std::mem::take(&mut self.preview).into_bytes();
        preview.fill(0);
        let _ = std::hint::black_box(&preview);
    }
}

impl ClipHistory {
    /// Adds the selection's fitting targets at the front, moving an equal entry there with a fresh id.
    /// Returns false when none of them is kept. The targets share their bytes with the slot, so history
    /// never duplicates a payload.
    pub fn push(&mut self, targets: Vec<Kept>) -> bool {
        let targets = fitting_targets(targets);
        let Some((preview, len)) = admit(&targets) else {
            return false;
        };
        if let Some(pos) = self.items.iter().position(|item| item.targets == targets)
            && let Some(old) = self.items.remove(pos)
        {
            self.bytes -= old.len;
        }
        self.next_id += 1;
        self.bytes += len;
        self.items.push_front(HistoryItem {
            id: self.next_id,
            targets,
            preview,
            len,
        });
        while self.items.len() > HISTORY_LEN || self.bytes > MAX_HISTORY_BYTES {
            let Some(old) = self.items.pop_back() else {
                break;
            };
            self.bytes -= old.len;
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
                len: item.len,
            })
            .collect()
    }

    /// The targets of entry `id`; re-selecting it copies refcounts, not the bytes.
    pub fn get(&self, id: u64) -> Option<Vec<Kept>> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.targets.clone())
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.bytes = 0;
        self.revision += 1;
    }

    /// Drops entry `id`; its preview is wiped on drop. False when no entry has that id. The other
    /// entries keep their ids and order. The CLIPBOARD selection is not a history entry, so it stays.
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(pos) = self.items.iter().position(|item| item.id == id) else {
            return false;
        };
        if let Some(old) = self.items.remove(pos) {
            self.bytes -= old.len;
            self.revision += 1;
        }
        true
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

/// Overwrites a read buffer that is being dropped unkept, such as a read abandoned past its cap.
fn wipe_buffer(bytes: &mut Vec<u8>) {
    bytes.fill(0);
    // A plain dead store could be optimized away; observing the buffer keeps the overwrite.
    let _ = std::hint::black_box(&*bytes);
}

/// Makes room for `extra` more bytes in a read buffer. A reallocation moves the bytes to a new allocation
/// and would otherwise leave the old one freed but unwiped, so the old buffer is wiped before it is dropped.
fn reserve_wiping(bytes: &mut Vec<u8>, extra: usize) {
    let needed = bytes.len() + extra;
    if needed <= bytes.capacity() {
        return;
    }
    // Doubling, like `Vec`'s own growth, so the capacity stays a power of two up to the caps.
    let mut grown = Vec::with_capacity(needed.max(bytes.capacity().saturating_mul(2)));
    grown.extend_from_slice(bytes.as_slice());
    wipe_buffer(bytes);
    *bytes = grown;
}

/// The bytes of one read in progress. Overwritten when dropped, so a read that ends without being kept
/// (a timer, a replaced or locked selection) leaves no readable copy behind.
struct ReadBuffer(Vec<u8>);

impl Drop for ReadBuffer {
    fn drop(&mut self) {
        wipe_buffer(&mut self.0);
    }
}

/// Targets kept for one selection slot. Generations invalidate reads that were started for an earlier
/// selection, so a late read cannot replace a newer one.
#[derive(Default)]
pub struct SelectionSlot {
    generation: u64,
    kept: Vec<Kept>,
}

impl SelectionSlot {
    /// A new selection replaces the old targets. Returns the generation the reads must present.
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
        self.kept.clear();
    }

    /// Keeps the targets of a finished read. Returns false, and keeps nothing, when the read is stale or
    /// no target was read. Targets were checked by `usable_target` when they were read.
    pub fn complete(&mut self, generation: u64, targets: Vec<Kept>) -> bool {
        if generation != self.generation {
            return false;
        }
        let stored = !targets.is_empty();
        self.kept = targets;
        stored
    }

    /// True when a finished read kept targets for the current selection.
    pub fn holds_targets(&self) -> bool {
        !self.kept.is_empty()
    }

    /// Shared handles to every kept target, for history. Copies refcounts, not bytes.
    pub fn targets(&self) -> Vec<Kept> {
        self.kept.clone()
    }

    /// The kept bytes as a slice. Only tests read a borrowed slice; serving uses `bytes`.
    #[cfg(test)]
    pub fn text(&self, mime: &str) -> Option<&[u8]> {
        self.matching(mime).map(|kept| kept.bytes.as_slice())
    }

    /// Shared handle to the kept bytes for a paste, so serving does not copy the payload on the loop.
    pub fn bytes(&self, mime: &str) -> Option<Arc<Payload>> {
        self.matching(mime).map(|kept| Arc::clone(&kept.bytes))
    }

    fn matching(&self, mime: &str) -> Option<&Kept> {
        self.kept.iter().find(|kept| kept.serves(mime))
    }

    /// Mime types a re-published selection offers: every kept target. UTF-8 text advertises every text
    /// target, so a client that asks for `text/plain`, `UTF8_STRING` or `text/plain;charset=utf-8` finds it.
    pub fn offers(&self) -> Vec<String> {
        let mut offers: Vec<String> = Vec::new();
        for kept in &self.kept {
            if kept.utf8 {
                for mime in TEXT_MIMES {
                    push_offer(&mut offers, mime);
                }
            } else {
                push_offer(&mut offers, kept.mime);
            }
        }
        offers
    }
}

fn push_offer(offers: &mut Vec<String>, mime: &str) {
    if !offers.iter().any(|offer| offer == mime) {
        offers.push(mime.to_owned());
    }
}

/// Clipboard and PRIMARY slots, held by `CompatState`.
#[derive(Default)]
pub struct TextPersistence {
    clipboard: SelectionSlot,
    primary: SelectionSlot,
    /// Clipboard history (PRIMARY is not recorded).
    pub history: ClipHistory,
}

impl TextPersistence {
    pub fn slot(&self, ty: SelectionTarget) -> &SelectionSlot {
        match ty {
            SelectionTarget::Clipboard => &self.clipboard,
            SelectionTarget::Primary => &self.primary,
        }
    }

    pub fn slot_mut(&mut self, ty: SelectionTarget) -> &mut SelectionSlot {
        match ty {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        }
    }
}

/// Where a selection's targets are read from: a Wayland client's offer, or the X11 owner the XWM proxies.
enum ReadSource {
    Wayland(Seat<State>),
    X11,
}

/// One selection read in progress: the targets not yet requested, the targets already kept, and where
/// they are requested from. Targets are requested one at a time, each after the previous finished.
struct TargetRead {
    ty: SelectionTarget,
    generation: u64,
    rest: std::vec::IntoIter<&'static str>,
    kept: Vec<Kept>,
    source: ReadSource,
}

impl State {
    /// A client offered `offered` on `ty`: read its targets off the loop and keep them. Any other
    /// selection drops the previous targets immediately.
    pub(crate) fn read_client_selection(
        &mut self,
        ty: SelectionTarget,
        offered: &[String],
        seat: Seat<Self>,
    ) {
        self.read_selection(ty, offered, ReadSource::Wayland(seat));
    }

    /// An X11 owner of `ty` offered `offered`, proxied by the XWM: read its targets the same way, so the
    /// text outlives the X11 client that copied it.
    pub(crate) fn read_x11_selection(&mut self, ty: SelectionTarget, offered: &[String]) {
        self.read_selection(ty, offered, ReadSource::X11);
    }

    fn read_selection(&mut self, ty: SelectionTarget, offered: &[String], source: ReadSource) {
        let wanted = targets_to_read(ty, offered, self.session_locked);
        if wanted.is_empty() {
            self.compat.clipboard.slot_mut(ty).clear();
            if !history_visible(self.session_locked) {
                // Smithay stores the new owner after this call, so the withdrawal runs once it has settled.
                self.loop_handle
                    .insert_idle(move |state| state.withdraw_while_locked(ty));
            }
            return;
        }
        let generation = self.compat.clipboard.slot_mut(ty).begin();
        // Smithay reports the new owner before it stores the selection, so the request waits for idle.
        self.loop_handle.insert_idle(move |state| {
            state.start_target_read(TargetRead {
                ty,
                generation,
                rest: wanted.into_iter(),
                kept: Vec::new(),
                source,
            });
        });
    }

    /// Withdraws a selection a client set while the session is locked, so no client can paste it or
    /// read it through a data-control device. A no-op once the session is unlocked again.
    pub(crate) fn withdraw_while_locked(&mut self, ty: SelectionTarget) {
        if history_visible(self.session_locked) {
            return;
        }
        match ty {
            SelectionTarget::Clipboard => clear_data_device_selection(&self.display, &self.seat),
            SelectionTarget::Primary => clear_primary_selection(&self.display, &self.seat),
        }
    }

    /// Requests the next target of a selection read, or publishes the read once no target is left.
    fn start_target_read(&mut self, mut read: TargetRead) {
        if !self
            .compat
            .clipboard
            .slot(read.ty)
            .is_current(read.generation)
        {
            return;
        }
        let Some(mime) = read.rest.next() else {
            self.finish_selection_read(read);
            return;
        };
        let (ty, generation) = (read.ty, read.generation);
        let Ok((reader, writer)) = std::io::pipe() else {
            self.finish_target_read(read, mime, None);
            return;
        };
        // Nonblocking: a readiness event with nothing to read must never block the compositor loop.
        let reader = OwnedFd::from(reader);
        if set_nonblocking(&reader).is_err() {
            self.finish_target_read(read, mime, None);
            return;
        }
        let writer = OwnedFd::from(writer);
        let requested = match &read.source {
            ReadSource::Wayland(seat) => match ty {
                SelectionTarget::Clipboard => {
                    request_data_device_client_selection(seat, mime.to_owned(), writer)
                        .map_err(|error| error.to_string())
                }
                SelectionTarget::Primary => {
                    request_primary_client_selection(seat, mime.to_owned(), writer)
                        .map_err(|error| error.to_string())
                }
            },
            // The XWM asks the X11 owner for `mime` and streams its data into `writer`.
            ReadSource::X11 => match self.xwm.as_mut() {
                Some(xwm) => xwm
                    .send_selection(ty, mime.to_owned(), writer, self.loop_handle.clone())
                    .map_err(|error| error.to_string()),
                None => Err("no X11 owner bridge".to_owned()),
            },
        };
        if let Err(error) = requested {
            flamewm_api::diag_eprintln!("flamewm-wayland: keep {ty:?} {mime}: {error}");
            self.finish_target_read(read, mime, None);
            return;
        }

        // The pending read is shared by both sources: whichever finishes first takes it and removes the
        // other. Taking it out of the cell is what makes the finish happen exactly once.
        let pending = Rc::new(Cell::new(Some(read)));
        // Both sources share their token so whichever finishes first removes the other.
        let timer_token = Rc::new(Cell::new(None::<RegistrationToken>));
        let read_token = Rc::new(Cell::new(None::<RegistrationToken>));
        // When the source last delivered bytes. The timer checks this when it fires and re-arms
        // itself, so one timer covers the whole read without being recreated per chunk.
        let started = Instant::now();
        let progress = Rc::new(Cell::new(started));
        let handle = self.loop_handle.clone();
        let timer = handle.insert_source(Timer::from_duration(READ_IDLE_TIMEOUT), {
            let read_token = read_token.clone();
            let progress = progress.clone();
            let pending = pending.clone();
            move |_, (), state: &mut State| {
                let deadline =
                    (progress.get() + READ_IDLE_TIMEOUT).min(started + READ_MAX_LIFETIME);
                let now = Instant::now();
                if now < deadline {
                    return TimeoutAction::ToDuration(deadline - now);
                }
                if let Some(token) = read_token.take() {
                    state.loop_handle.remove(token);
                }
                if let Some(read) = pending.take() {
                    state.finish_target_read(read, mime, None);
                }
                TimeoutAction::Drop
            }
        });
        let Ok(timer) = timer else {
            if let Some(read) = pending.take() {
                self.finish_target_read(read, mime, None);
            }
            return;
        };
        timer_token.set(Some(timer));

        let mut bytes = ReadBuffer(Vec::new());
        // One buffer for the whole transfer: every read of every turn reuses it.
        // Wiped on drop: it holds the last bytes read and lives in the closure, past the read.
        let mut chunk = ReadBuffer(vec![0_u8; 16 * 1024]);
        // The fd is nonblocking, so a read with nothing queued returns WouldBlock at once.
        let read = handle.insert_source(
            Generic::new(File::from(reader), Interest::READ, Mode::Level),
            move |_, reader, state: &mut State| {
                // A selection replaced or cleared since this request is not kept: stop reading now.
                if !state.compat.clipboard.slot(ty).is_current(generation) {
                    if let Some(token) = timer_token.take() {
                        state.loop_handle.remove(token);
                    }
                    drop(pending.take());
                    return Ok(PostAction::Remove);
                }
                // `NoIoDrop` only derefs to the file; `&File` implements `Read`, so read through it.
                let mut source: &File = reader.as_ref();
                let before = bytes.0.len();
                let turn = read_turn(
                    &mut source,
                    &mut bytes.0,
                    &mut chunk.0,
                    READ_TURN_BYTES,
                    MAX_ITEM_BYTES,
                );
                if bytes.0.len() != before {
                    progress.set(Instant::now());
                }
                let kept = match turn {
                    // Drained for now, or this turn spent its budget: the source fires again.
                    Turn::Blocked | Turn::Yield => return Ok(PostAction::Continue),
                    Turn::Eof => Some(std::mem::take(&mut bytes.0)),
                    Turn::Abandon => {
                        wipe_buffer(&mut bytes.0);
                        None
                    }
                };
                if let Some(token) = timer_token.take() {
                    state.loop_handle.remove(token);
                }
                if let Some(read) = pending.take() {
                    state.finish_target_read(read, mime, kept);
                }
                Ok(PostAction::Remove)
            },
        );
        if let Ok(token) = read {
            read_token.set(Some(token));
        }
    }

    /// Keeps what one target read produced, when it is usable, then requests the next target on the loop.
    fn finish_target_read(
        &mut self,
        mut read: TargetRead,
        mime: &'static str,
        bytes: Option<Vec<u8>>,
    ) {
        match bytes {
            Some(bytes) if usable_target(mime, &bytes) => {
                read.kept.push(Kept::new(mime, bytes));
            }
            // Refused (empty, over its cap, or not a PNG): overwrite it, as every unkept read is.
            Some(mut bytes) => wipe_buffer(&mut bytes),
            None => {}
        }
        // On the loop, not inline: the finished read's fd and timer are gone before the next request.
        self.loop_handle
            .insert_idle(move |state| state.start_target_read(read));
    }

    /// Keeps a finished read's targets and re-publishes them as a compositor-owned selection.
    fn finish_selection_read(&mut self, read: TargetRead) {
        let TargetRead {
            ty,
            generation,
            kept,
            ..
        } = read;
        if !self
            .compat
            .clipboard
            .slot_mut(ty)
            .complete(generation, kept)
        {
            return;
        }
        if ty == SelectionTarget::Clipboard && history_visible(self.session_locked) {
            // Shared with the slot: keeping history costs refcounts, not another copy of the bytes.
            let targets = self.compat.clipboard.slot(ty).targets();
            self.compat.clipboard.history.push(targets);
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

    /// Makes history entry `id` the CLIPBOARD selection, served like a kept owner's targets. False when
    /// the id is unknown or the session is locked.
    pub(crate) fn select_clipboard_history(&mut self, id: u64) -> bool {
        if !history_visible(self.session_locked) {
            return false;
        }
        let Some(targets) = self.compat.clipboard.history.get(id) else {
            return false;
        };
        let slot = self.compat.clipboard.slot_mut(SelectionTarget::Clipboard);
        let generation = slot.begin();
        slot.complete(generation, targets);
        let offers = slot.offers();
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

    /// Drops one history entry, as the shell asked. The current selection is left as it is. False when
    /// the id is unknown or the session is locked.
    pub(crate) fn remove_clipboard_history(&mut self, id: u64) -> bool {
        if !history_visible(self.session_locked) {
            return false;
        }
        self.compat.clipboard.history.remove(id)
    }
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
    /// A read failed, or the target grew past its cap: it is not kept.
    Abandon,
}

/// Reads from `reader` into `bytes` until the reader is empty (`WouldBlock`), ends (`Ok(0)`),
/// fails, grows `bytes` past `limit`, or this turn has read `turn_cap` bytes.
/// Interrupted reads are retried. `chunk` is the reusable read buffer.
fn read_turn<R: Read>(
    reader: &mut R,
    bytes: &mut Vec<u8>,
    chunk: &mut [u8],
    turn_cap: usize,
    limit: usize,
) -> Turn {
    let mut read_this_turn = 0;
    loop {
        if read_this_turn >= turn_cap {
            return Turn::Yield;
        }
        match reader.read(chunk) {
            Ok(0) => return Turn::Eof,
            Ok(n) => {
                // Checked before the append: the buffer never grows past `limit`, so its capacity
                // (a power of two, like every cap) never doubles beyond it.
                if bytes.len() + n > limit {
                    return Turn::Abandon;
                }
                reserve_wiping(bytes, n);
                bytes.extend_from_slice(&chunk[..n]);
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
/// Takes the slot's shared bytes, so the compositor thread never copies the payload. The writer's clone
/// may be the last one: its drop then wipes the payload, as `Payload`'s drop does for every holder.
/// A paste past the writer cap is refused with a log line; the fd is dropped, so the reader sees EOF.
pub fn write_off_loop(bytes: Arc<Payload>, fd: OwnedFd) {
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

    fn mimes(list: &[&str]) -> Vec<String> {
        list.iter().map(|m| (*m).to_owned()).collect()
    }

    #[test]
    fn files_beat_images_beat_text_and_primary_keeps_text_only() {
        let all = mimes(&[GNOME_FILES, URI_LIST, KDE_CUT, IMAGE_PNG, "text/plain"]);
        assert_eq!(
            wanted_targets(SelectionTarget::Clipboard, &all),
            vec![GNOME_FILES, URI_LIST, KDE_CUT, "text/plain"]
        );
        assert_eq!(
            wanted_targets(
                SelectionTarget::Clipboard,
                &mimes(&[IMAGE_PNG, "text/plain"])
            ),
            vec![IMAGE_PNG]
        );
        assert_eq!(
            wanted_targets(SelectionTarget::Clipboard, &mimes(&["text/html"])),
            [] as [&str; 0]
        );
        assert_eq!(
            wanted_targets(SelectionTarget::Primary, &all),
            vec!["text/plain"]
        );
    }

    #[test]
    fn file_preview_decodes_the_first_path_and_counts_the_rest() {
        let list = b"# comment\nfile:///home/u/My%20File.txt\nfile:///tmp/b\n";
        assert_eq!(
            file_preview(list),
            Some("/home/u/My File.txt (+1)".to_owned())
        );
        assert_eq!(
            file_preview(b"cut\nfile:///tmp/only\n"),
            Some("/tmp/only".to_owned())
        );
        assert_eq!(file_preview(b"text only"), None);
        assert_eq!(decode_path(b"a%zzb%4"), "a%zzb%4");
    }

    #[test]
    fn file_preview_of_a_huge_first_path_shows_its_head_only() {
        let mut list = b"file:///".to_vec();
        list.extend_from_slice(&vec![b'a'; 1 << 20]);
        list.push(b'\n');
        let shown = file_preview(&list).expect("a preview");
        assert_eq!(shown.chars().count(), PREVIEW_CHARS);
        assert!(shown.ends_with('\u{2026}'));
    }

    #[test]
    fn file_count_is_capped_past_the_scan_limit() {
        let mut list = b"file:///a\n".to_vec();
        for _ in 0..FILE_COUNT_CAP + 5 {
            list.extend_from_slice(b"file:///b\n");
        }
        assert_eq!(
            file_preview(&list),
            Some(format!("/a (+{FILE_COUNT_CAP}+)"))
        );
    }

    #[test]
    fn a_locked_session_reads_no_client_selection() {
        let plain = mimes(&["text/plain"]);
        assert_eq!(
            targets_to_read(SelectionTarget::Clipboard, &plain, true),
            [] as [&str; 0]
        );
        assert_eq!(
            targets_to_read(SelectionTarget::Primary, &plain, true),
            [] as [&str; 0]
        );
        assert_eq!(
            targets_to_read(SelectionTarget::Clipboard, &plain, false),
            vec!["text/plain"]
        );
        assert_eq!(
            targets_to_read(SelectionTarget::Primary, &plain, false),
            vec!["text/plain"]
        );
    }

    #[test]
    fn a_secret_is_never_read_even_unlocked() {
        let secret = mimes(&["text/plain", PASSWORD_HINT]);
        assert_eq!(
            targets_to_read(SelectionTarget::Clipboard, &secret, false),
            [] as [&str; 0]
        );
    }

    #[test]
    fn file_list_and_image_are_kept_as_typed_history_items() {
        let mut history = ClipHistory::default();
        let list = Kept::new(URI_LIST, b"file:///a\n".to_vec());
        assert!(history.push(vec![list]));
        assert_eq!(history.summaries()[0].preview, "/a");
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(&[0; 16]);
        assert!(history.push(vec![Kept::new(IMAGE_PNG, png.clone())]));
        assert_eq!(history.summaries()[0].len, png.len());
        assert!(history.summaries()[0].preview.starts_with("Image (PNG,"));
        assert!(!history.push(vec![Kept::new(IMAGE_PNG, b"not png".to_vec())]));
        assert_eq!(history.summaries().len(), 2);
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

    fn text_kept(text: &[u8]) -> Kept {
        Kept::new("text/plain", text.to_vec())
    }

    #[test]
    fn target_at_cap_is_usable_and_one_byte_over_is_not() {
        assert!(usable_target("text/plain", &vec![b'a'; MAX_ITEM_BYTES]));
        assert!(!usable_target(
            "text/plain",
            &vec![b'a'; MAX_ITEM_BYTES + 1]
        ));
        assert!(usable_target(URI_LIST, &vec![b'a'; MAX_ITEM_BYTES]));
        assert!(!usable_target(URI_LIST, &vec![b'a'; MAX_ITEM_BYTES + 1]));
        assert!(
            usable_target("text/plain", &vec![b'a'; 2 << 20]),
            "text past the old 1 MiB cap is kept"
        );
        assert!(!usable_target("text/plain", &[]), "empty text");
        assert!(
            !usable_target(IMAGE_PNG, b"GIF89a"),
            "image/png must be a PNG"
        );
    }

    #[test]
    fn completed_selection_reuses_the_read_buffer() {
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        let bytes = b"kept".to_vec();
        let ptr = bytes.as_ptr();
        assert!(slot.complete(generation, vec![Kept::new("text/plain", bytes)]));
        assert_eq!(slot.bytes("text/plain").unwrap().as_ptr(), ptr);
    }

    #[test]
    fn a_read_that_kept_nothing_leaves_the_slot_empty() {
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        assert!(
            !slot.complete(generation, Vec::new()),
            "every target unreadable"
        );
        assert_eq!(slot.offers(), [] as [std::string::String; 0]);
    }

    #[test]
    fn owner_exit_keeps_text_while_explicit_clear_drops_it() {
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        assert!(slot.complete(generation, vec![text_kept(b"kept")]));
        // Owner exit delivers no event, so nothing touches the slot: the text stays available.
        assert_eq!(slot.text("text/plain;charset=utf-8"), Some(&b"kept"[..]));
        // An explicit clear from a focused client drops it, and a read started before the clear is stale.
        let in_flight = slot.begin();
        slot.clear();
        assert!(!slot.complete(in_flight, vec![text_kept(b"late")]));
        assert!(slot.text("text/plain").is_none());
        assert!(slot.text("text/plain;charset=utf-8").is_none());
    }

    #[test]
    fn kept_targets_are_served_per_mime_and_offered_together() {
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        let uri = Kept::new(URI_LIST, b"file:///a\n".to_vec());
        let cut = Kept::new(KDE_CUT, b"1".to_vec());
        assert!(slot.complete(generation, vec![uri, cut]));
        assert_eq!(slot.text(URI_LIST), Some(&b"file:///a\n"[..]));
        assert_eq!(slot.text(KDE_CUT), Some(&b"1"[..]));
        assert!(slot.text(GNOME_FILES).is_none());
        assert_eq!(slot.offers(), mimes(&[URI_LIST, KDE_CUT]));
    }

    #[test]
    fn stale_read_cannot_replace_a_newer_selection() {
        let mut slot = SelectionSlot::default();
        let old = slot.begin();
        let new = slot.begin();
        assert!(!slot.complete(old, vec![text_kept(b"old")]));
        assert!(slot.complete(new, vec![text_kept(b"new")]));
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
        let turn = read_turn(
            &mut reader,
            &mut bytes,
            &mut chunk,
            usize::MAX,
            MAX_ITEM_BYTES,
        );
        assert_eq!(turn, Turn::Blocked);
        assert_eq!(bytes, b"abcdef");
    }

    #[test]
    fn reserve_wiping_keeps_the_bytes_and_grows_by_doubling() {
        let mut bytes = b"kept".to_vec();
        reserve_wiping(&mut bytes, 1);
        assert_eq!(bytes, b"kept");
        assert!(
            bytes.capacity() >= 8,
            "a full buffer doubles, not grows by one"
        );
        reserve_wiping(&mut bytes, 1000);
        assert_eq!(bytes, b"kept");
        assert!(bytes.capacity() >= 1004);
    }

    #[test]
    fn a_turn_ends_at_end_of_file_with_the_whole_selection() {
        let mut reader = Script(vec![Ok(b"done".to_vec())].into());
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        assert_eq!(
            read_turn(
                &mut reader,
                &mut bytes,
                &mut chunk,
                usize::MAX,
                MAX_ITEM_BYTES
            ),
            Turn::Eof
        );
        assert_eq!(bytes, b"done");
    }

    #[test]
    fn a_turn_yields_after_its_byte_budget_and_keeps_what_it_read() {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 1024];
        let turn = read_turn(&mut Endless, &mut bytes, &mut chunk, 4096, MAX_ITEM_BYTES);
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
            read_turn(
                &mut reader,
                &mut bytes,
                &mut chunk,
                usize::MAX,
                MAX_ITEM_BYTES
            ),
            Turn::Blocked
        );
        assert_eq!(bytes, b"hi");
    }

    #[test]
    fn a_selection_past_the_cap_is_abandoned_mid_turn() {
        // Exactly `MAX_ITEM_BYTES` in 64 KiB chunks, then one more chunk past the cap.
        let steps: Vec<std::io::Result<Vec<u8>>> = (0..=(MAX_ITEM_BYTES >> 16))
            .map(|_| Ok(vec![b'a'; 64 << 10]))
            .collect();
        let mut reader = Script(steps.into());
        let mut bytes = Vec::new();
        let mut chunk = vec![0_u8; 64 << 10];
        assert_eq!(
            read_turn(
                &mut reader,
                &mut bytes,
                &mut chunk,
                usize::MAX,
                MAX_ITEM_BYTES
            ),
            Turn::Abandon
        );
    }

    #[test]
    fn a_buffer_at_its_cap_takes_no_more_bytes() {
        let mut reader = Script(vec![Ok(vec![b'a'; 8]), Ok(vec![b'b'; 8]), Ok(vec![b'c'])].into());
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        assert_eq!(
            read_turn(&mut reader, &mut bytes, &mut chunk, usize::MAX, 16),
            Turn::Abandon
        );
        assert_eq!(
            bytes.len(),
            16,
            "exactly the cap is kept, the byte past it is not"
        );
    }

    #[test]
    fn a_read_error_abandons_the_selection() {
        let mut reader = Script(vec![Err(std::io::Error::from(ErrorKind::BrokenPipe))].into());
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8];
        assert_eq!(
            read_turn(
                &mut reader,
                &mut bytes,
                &mut chunk,
                usize::MAX,
                MAX_ITEM_BYTES
            ),
            Turn::Abandon
        );
    }

    /// Targets of one UTF-8 text selection.
    fn text_targets(text: &str) -> Vec<Kept> {
        vec![Kept::new("text/plain", text.as_bytes().to_vec())]
    }

    /// A PNG-typed selection of `MAX_ITEM_BYTES`, tagged by the byte after its signature.
    fn png_item(tag: u8) -> Vec<Kept> {
        let mut bytes = vec![0_u8; MAX_ITEM_BYTES];
        bytes[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
        bytes[PNG_SIGNATURE.len()] = tag;
        vec![Kept::new(IMAGE_PNG, bytes)]
    }

    fn text_entry(history: &ClipHistory) -> Vec<String> {
        history
            .summaries()
            .into_iter()
            .map(|entry| entry.preview)
            .collect()
    }

    #[test]
    fn history_is_newest_first_and_dedupe_moves_to_front() {
        let mut history = ClipHistory::default();
        assert!(history.push(text_targets("one")));
        assert!(history.push(text_targets("two")));
        assert!(history.push(text_targets("three")));
        assert_eq!(text_entry(&history), ["three", "two", "one"]);
        assert!(history.push(text_targets("one")));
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
        let mut history = ClipHistory::default();
        for tag in 0..=HISTORY_LEN {
            assert!(history.push(text_targets(&format!("item {tag}"))));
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
        let mut history = ClipHistory::default();
        assert!(!history.push(text_targets("")));
        assert!(!history.push(vec![Kept::new(
            "text/plain",
            vec![b'x'; MAX_ITEM_BYTES + 1],
        )]));
        assert!(history.push(vec![Kept::new("text/plain", vec![b'x'; MAX_ITEM_BYTES])]));
        assert_eq!(history.summaries().len(), 1);
        history.clear();
        assert_eq!(history.summaries().len(), 0);
    }

    #[test]
    fn history_keeps_the_targets_that_fit_beside_one_too_big_for_the_total() {
        let mut history = ClipHistory::default();
        let list = Kept::new(URI_LIST, b"file:///tmp/a".to_vec());
        let text = Kept::new("text/plain", vec![b'a'; MAX_ITEM_BYTES]);
        assert!(history.push(vec![list, text]), "the file list still fits");
        let item = history.items.front().unwrap();
        assert_eq!(item.targets.len(), 1);
        assert_eq!(item.targets[0].mime, URI_LIST);
        assert_eq!(item.preview, "/tmp/a");
        assert_eq!(history.bytes, b"file:///tmp/a".len());
    }

    #[test]
    fn an_unusable_target_is_left_out_and_the_rest_kept() {
        let mut history = ClipHistory::default();
        let text = Kept::new("text/plain", b"hello".to_vec());
        let bad_png = Kept::new(IMAGE_PNG, b"not png".to_vec());
        assert!(history.push(vec![text, bad_png]));
        let item = history.items.front().unwrap();
        assert_eq!(item.targets.len(), 1);
        assert_eq!(item.preview, "hello");
    }

    #[test]
    fn a_target_that_would_pass_the_total_is_skipped_not_the_selection() {
        let mut history = ClipHistory::default();
        // The text fills the cap but 8 bytes; the 16-byte list would take the total past it.
        let text = Kept::new("text/plain", vec![b'a'; MAX_ITEM_BYTES - 8]);
        let list = Kept::new(URI_LIST, b"file:///abcdefgh".to_vec());
        assert!(history.push(vec![text, list]));
        let item = history.items.front().unwrap();
        assert_eq!(item.targets.len(), 1);
        assert_eq!(item.targets[0].mime, "text/plain");
        assert_eq!(history.bytes, MAX_ITEM_BYTES - 8);
    }

    #[test]
    fn a_selection_with_no_fitting_target_is_refused() {
        let mut history = ClipHistory::default();
        assert!(!history.push(vec![
            Kept::new(IMAGE_PNG, b"not png".to_vec()),
            Kept::new("text/plain", vec![b'x'; MAX_ITEM_BYTES + 1]),
        ]));
        assert!(history.summaries().is_empty());
        assert_eq!(history.bytes, 0);
    }

    #[test]
    fn history_byte_cap_evicts_oldest_entries() {
        let mut history = ClipHistory::default();
        // Two items of `MAX_ITEM_BYTES` fill the byte cap; a third evicts the oldest.
        let keep = MAX_HISTORY_BYTES / MAX_ITEM_BYTES;
        for tag in 0..=keep as u8 {
            assert!(history.push(png_item(tag)));
        }
        assert_eq!(history.summaries().len(), keep);
        assert!(history.bytes <= MAX_HISTORY_BYTES);
    }

    #[test]
    fn history_select_by_id_and_unknown_id() {
        let mut history = ClipHistory::default();
        history.push(text_targets("first"));
        history.push(text_targets("second"));
        let first_id = history.summaries().last().unwrap().id;
        let targets = history.get(first_id).unwrap();
        assert_eq!(targets[0].bytes.as_slice(), &b"first"[..]);
        assert_eq!(history.get(u64::MAX).map(|targets| targets.len()), None);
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
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        slot.complete(generation, vec![text_kept(b"x")]);
        assert_eq!(slot.text("text/plain"), Some(&b"x"[..]));
        assert_eq!(slot.text("UTF8_STRING"), Some(&b"x"[..]));
        assert_eq!(slot.text("text/plain;charset=utf-8"), Some(&b"x"[..]));
        assert_eq!(slot.offers(), TEXT_MIMES.map(str::to_owned).to_vec());
        assert!(slot.text("text/html").is_none());
    }

    #[test]
    fn non_utf8_text_is_served_and_offered_only_as_its_own_mime() {
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        slot.complete(generation, vec![Kept::new("text/plain", vec![0xff, b'a'])]);
        assert_eq!(slot.offers(), vec!["text/plain".to_owned()]);
        assert_eq!(slot.text("text/plain"), Some(&[0xff, b'a'][..]));
        assert!(slot.text("UTF8_STRING").is_none());
    }

    #[test]
    fn replacing_kept_text_keeps_only_the_new_payload() {
        let mut slot = SelectionSlot::default();
        let generation = slot.begin();
        assert!(slot.complete(generation, vec![text_kept(b"secret")]));
        let generation = slot.begin();
        assert!(slot.complete(generation, vec![text_kept(b"next")]));
        assert_eq!(slot.text("text/plain"), Some(&b"next"[..]));
    }

    #[test]
    fn a_slot_holds_targets_only_between_a_kept_read_and_the_next_clear() {
        let mut slot = SelectionSlot::default();
        assert!(!slot.holds_targets());
        let generation = slot.begin();
        // A read still in flight keeps nothing yet, so an owner that exits now has nothing to keep.
        assert!(!slot.holds_targets());
        assert!(slot.complete(generation, vec![text_kept(b"copied")]));
        assert!(slot.holds_targets());
        slot.clear();
        assert!(!slot.holds_targets());
    }
}
