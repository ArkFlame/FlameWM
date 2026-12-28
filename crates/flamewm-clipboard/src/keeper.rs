//! Clipboard keeper: keeps the last CLIPBOARD text after its owner goes away.
//!
//! A background thread watches CLIPBOARD owner changes through `XFixes`. For each new owner it reads
//! the best content the owner advertises: a file list (`text/uri-list` or `x-special/gnome-copied-files`,
//! with `application/x-kde-cutselection`), then `image/png`, then text (`UTF8_STRING`, the `text/plain`
//! family, `TEXT`, and `STRING`). It pushes the result into a bounded [`ClipHistory`]. Owners that
//! advertise `x-kde-passwordManagerHint` in TARGETS, or that do not answer TARGETS, are never kept. When
//! the owner window or client closes, it re-serves the newest kept item on CLIPBOARD. An explicit clear
//! (`SetSelectionOwner` with no owner) empties the history, and so does a root-property write by the
//! window manager when the session locks. A lock is handled by a watcher on its own connection, which
//! takes CLIPBOARD and PRIMARY away at once, so it never waits behind a value read in progress. The main
//! loop then drops its kept text and gives up its own re-served selection, and a lock epoch stops any
//! read or queued re-serve from keeping or re-taking pre-lock text. The window manager's pick and clear
//! requests come in-process (`crate::HistoryRequest`), rung by a root-property write whose value is never
//! read: any X client may write that property, so it cannot carry a request. Without `XFixes` the keeper
//! reports once and ends.
//!
//! PRIMARY is followed too, with the same reads, password-hint rule and lock handling, but with one kept
//! item (`Pinned`) instead of a history. Its re-serve goes through `owner::reserve_owned`, which claims the
//! selection only while nobody owns it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{
    ConnectionExt as _, SelectionEvent, SelectionEventMask, SelectionNotifyEvent,
};
use x11rb::protocol::xproto::{
    Atom, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Property, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::{CURRENT_TIME, NONE};

use crate::history::{ClipHistory, Item, wipe};
use crate::{
    Clipboard, HistoryRequest, LOCK_COUNT, MAX_ITEM_BYTES, MAX_READ_BYTES, WAKE_PROPERTY, codec,
    err, intern, owner, take_requests,
};

/// KDE/KeePassXC convention: owners advertising this target hold a password.
const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// Deadline for the owner's TARGETS answer. Larger than `GET_TIMEOUT`, which bounds one value read.
const TARGETS_TIMEOUT: Duration = Duration::from_secs(2);

/// Root property the window manager writes when the session locks: any change clears the history.
const CLEAR_PROPERTY: &str = "_FLAMEWM_CLIPBOARD_CLEAR";

/// Starts the keeper thread on `display` (or `$DISPLAY`). Returns once the thread is spawned.
pub fn spawn(display: Option<String>) -> Result<(), String> {
    std::thread::Builder::new()
        .name("flamewm-clipboard-keeper".into())
        .spawn(move || {
            if let Err(error) = run(display.as_deref()) {
                eprintln!("flamewm: clipboard keeper stopped: {error}");
            }
        })
        .map(|_| ())
        .map_err(err)
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// A new foreign owner: read its text (or clear the kept text when it has none).
    Fetch,
    /// The owner cleared the selection on purpose: forget the kept text.
    Forget,
    /// The owner window or client went away: serve the kept text again.
    Reserve,
}

/// `XFixes` reports `owner=None` when a selection vanishes, but a server may also report the
/// destroyed/closing window itself in `owner`. Only a genuinely different live window is a new
/// owner; the vanished window must still resolve to `Reserve`.
fn step(note: &SelectionNotifyEvent) -> Step {
    if note.subtype == SelectionEvent::SET_SELECTION_OWNER {
        return if note.owner == NONE {
            Step::Forget
        } else {
            Step::Fetch
        };
    }
    if note.owner != NONE && note.owner != note.window {
        Step::Fetch
    } else {
        Step::Reserve
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Repeated notification for the already-kept generation: no reads and no state change.
    Skip,
    /// Query the owner and record its text.
    Fetch,
    /// Explicit clear: drop history and the kept generation.
    Forget,
    /// Owner gone: drop the generation and re-serve the newest kept text.
    Reserve,
}

/// What `run` must do for `note`, after classifying the event and before any fetch.
fn action(note: &SelectionNotifyEvent, kept: Option<(Window, u32)>, live: bool) -> Action {
    match step(note) {
        Step::Fetch if already_kept(note, kept, live) => Action::Skip,
        Step::Fetch => Action::Fetch,
        Step::Forget => Action::Forget,
        Step::Reserve => Action::Reserve,
    }
}

/// Keeper state shared by `run` and its unit tests. `advance` applies every non-fetch state
/// change up front so a stale generation cannot survive into a coalescing decision.
struct Keeper {
    history: ClipHistory,
    live: bool,
    kept: Option<(Window, u32)>,
    /// Owner window of the text this keeper last re-served. Its `XFixes` notification is the
    /// keeper's own echo, so it is adopted instead of re-reading the text it already holds.
    own: Option<Window>,
    /// PRIMARY's own state, kept apart from the CLIPBOARD history and generation above.
    primary: Pinned,
}

/// PRIMARY's single kept item. PRIMARY keeps no history: the text its last foreign owner held is re-served
/// when that owner goes away, and it is dropped as soon as another owner, a clear or a lock replaces it.
#[derive(Default)]
struct Pinned {
    /// Kept text. It is live (may be re-served) exactly while it is `Some`.
    item: Option<Item>,
    /// Owner window and selection timestamp of the generation `item` was read from.
    kept: Option<(Window, u32)>,
    /// The keeper's own re-serve window while it holds PRIMARY for `item`.
    own: Option<Window>,
}

impl Pinned {
    /// The same decisions as `Keeper::advance`, on PRIMARY's one item.
    fn advance(&mut self, note: &SelectionNotifyEvent) -> Action {
        let pending = action(note, self.kept, self.item.is_some());
        match pending {
            Action::Forget => {
                self.clear();
            }
            // The owner is gone, so the keeper's own window can no longer be the owner either.
            Action::Reserve => {
                self.kept = None;
                self.own = None;
            }
            Action::Skip | Action::Fetch => {}
        }
        pending
    }

    /// Drops the kept text, wiping it, and its generation. Returns the keeper's own re-serve window.
    fn clear(&mut self) -> Option<Window> {
        if let Some(item) = self.item.take() {
            wipe(item);
        }
        self.kept = None;
        self.own.take()
    }

    /// Whether `owner` is the keeper's own re-serve of the kept item, so its notification is an echo.
    fn is_echo(&self, owner: Window) -> bool {
        self.item.is_some() && self.own == Some(owner)
    }

    /// Replaces the kept item with one read from a new foreign owner. The previous text is wiped.
    fn replace(&mut self, item: Option<Item>, kept: Option<(Window, u32)>) {
        if let Some(old) = self.item.take() {
            wipe(old);
        }
        self.item = item;
        self.kept = kept;
        self.own = None;
    }
}

impl Keeper {
    fn new() -> Self {
        Self {
            history: ClipHistory::new(),
            live: false,
            kept: None,
            own: None,
            primary: Pinned::default(),
        }
    }

    fn advance(&mut self, note: &SelectionNotifyEvent) -> Action {
        let pending = action(note, self.kept, self.live);
        match pending {
            Action::Forget => {
                self.clear();
            }
            // The owner is gone, so the keeper's own window can no longer be the owner either.
            Action::Reserve => {
                self.kept = None;
                self.own = None;
            }
            Action::Skip | Action::Fetch => {}
        }
        pending
    }

    /// Forgets every kept text and the generation it belongs to. The session locked, or the
    /// owner cleared the selection: neither may re-serve or keep pre-lock text. Returns the
    /// keeper's own re-serve window, whose ownership the caller must give up.
    fn clear(&mut self) -> Option<Window> {
        self.history.clear();
        self.live = false;
        self.kept = None;
        self.own.take()
    }

    /// The user emptied the history. The selection stays as it is, so nothing is re-served from the
    /// emptied history, and the kept generation is forgotten.
    fn clear_history(&mut self) {
        self.history.clear();
        self.live = false;
        self.kept = None;
    }

    /// The user dropped one entry. When it was the live content (the newest item that is still on
    /// CLIPBOARD), the live state ends the same way a clear ends it: an owner exit then re-serves
    /// nothing, and the same generation is not kept again. Other entries leave the selection alone.
    fn remove_history(&mut self, id: u64) {
        let was_live_newest = self.live && self.history.newest_id() == Some(id);
        self.history.remove(id);
        if was_live_newest {
            self.live = false;
            self.kept = None;
        }
    }
}

/// Lock bookkeeping as a pure state machine. The lock watcher thread and the main loop both advance
/// the shared lock count; the main loop `sync`s its view before each decision, so every rule here is
/// a function of plain integers and is unit tested without X.
#[derive(Debug, Default, PartialEq, Eq)]
struct LockGate {
    /// Newest lock count seen. Only moves forward.
    epoch: u64,
    /// Lock count under which the newest kept item was read.
    kept_at: u64,
    /// Lock count under which PRIMARY's kept item was read. Kept apart from `kept_at`, so a CLIPBOARD
    /// copy taken after a lock never makes older PRIMARY text re-servable.
    primary_kept_at: u64,
}

impl LockGate {
    /// Adopts a lock count published by another thread. A stale publish never moves the count back.
    fn sync(&mut self, published: u64) {
        self.epoch = self.epoch.max(published);
    }

    /// Lock count a read starts under. Pass it to [`Self::may_keep`] once the read has ended.
    fn begin(&self) -> u64 {
        self.epoch
    }

    /// Whether text read under lock count `begun` may still be kept: no lock arrived meanwhile.
    /// The caller must `sync` first.
    fn may_keep(&self, begun: u64) -> bool {
        begun == self.epoch
    }

    /// Records that the newest kept item was read under lock count `begun`.
    fn kept(&mut self, begun: u64) {
        self.kept_at = begun;
    }

    /// Whether the newest kept item may still be re-served: it was read in the current lock count.
    /// The caller must `sync` first.
    fn may_reserve(&self) -> bool {
        self.kept_at == self.epoch
    }

    /// Records that PRIMARY's kept item was read under lock count `begun`.
    fn kept_primary(&mut self, begun: u64) {
        self.primary_kept_at = begun;
    }

    /// Whether PRIMARY's kept item may still be re-served. The caller must `sync` first.
    fn may_reserve_primary(&self) -> bool {
        self.primary_kept_at == self.epoch
    }
}

/// Whether `note` repeats the selection generation whose text is already the newest history
/// item. The owner window plus selection timestamp identify one generation: a second owner, or
/// new text from the same owner, has a different generation and must still be fetched.
fn already_kept(note: &SelectionNotifyEvent, kept: Option<(Window, u32)>, live: bool) -> bool {
    live && kept == Some((note.owner, note.selection_timestamp))
}

/// Whether an owner's text may be kept. `targets` is `None` when the owner did not answer
/// TARGETS; that and the password-manager hint both forbid keeping.
fn keepable(targets: Option<&[Atom]>, hint: Atom) -> bool {
    targets.is_some_and(|targets| !targets.contains(&hint))
}

/// Reads the atoms the CLIPBOARD owner advertises in TARGETS; `None` when it does not answer.
/// TARGETS gets a longer deadline than a value read, because busy owners (Electron, Chromium) answer
/// it late, and one retry covers a single slow answer before the copy is given up.
fn advertised(clipboard: &Clipboard, selection: Atom, targets: Atom) -> Option<Vec<Atom>> {
    (0..2).find_map(|_| advertised_once(clipboard, selection, targets))
}

fn advertised_once(clipboard: &Clipboard, selection: Atom, targets: Atom) -> Option<Vec<Atom>> {
    let requester = clipboard.requester.lock().ok()?;
    let bytes = requester
        .read_selection(
            selection,
            targets,
            Instant::now() + TARGETS_TIMEOUT,
            MAX_READ_BYTES,
        )
        .ok()??;
    Some(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_ne_bytes(*c))
            .collect(),
    )
}

/// Atoms the keeper reads from a new owner: the targets it advertises, the password hint that forbids
/// keeping, and the non-text kinds it keeps in preference to text.
#[derive(Clone, Copy)]
struct Offer {
    targets: Atom,
    hint: Atom,
    uri_list: Atom,
    gnome: Atom,
    png: Atom,
}

/// Reads what a new owner of `selection` offers, file lists first, then `image/png`, then text. A kind is
/// read only when the owner advertised it, and a kind that is refused, empty or over its cap falls through
/// to the next one, so an owner that offers the same content as text and as files keeps the files.
fn fetch(clipboard: &Clipboard, selection: Atom, offered: &[Atom], offer: Offer) -> Option<Item> {
    let files = (offered.contains(&offer.uri_list) || offered.contains(&offer.gnome))
        .then(|| {
            clipboard
                .get_files_within(selection, MAX_ITEM_BYTES)
                .ok()
                .flatten()
        })
        .flatten()
        .filter(|(paths, _)| !paths.is_empty())
        .map(|(paths, op)| Item::Files { paths, op });
    files
        .or_else(|| {
            offered
                .contains(&offer.png)
                .then(|| {
                    clipboard
                        .get_png_within(selection, MAX_ITEM_BYTES)
                        .ok()
                        .flatten()
                })
                .flatten()
                .filter(|bytes| codec::is_png(bytes))
                .map(|bytes| Item::Png(codec::shared(bytes)))
        })
        .or_else(|| {
            // Kept text uses the same cap as every other history item: a copy the history can hold
            // must survive its owner's exit, not be refused at the 1 MiB public read cap.
            clipboard
                .get_text_within(selection, MAX_ITEM_BYTES)
                .ok()
                .flatten()
                .map(Item::Text)
        })
}

/// Reads what the new owner `owner` of `selection` offers and returns the item when it may be kept, with the
/// lock count the read began under for the caller's `LockGate` record. Content is dropped when the owner
/// changed during the reads, or when a lock came during them: it would be pre-lock text.
fn acquire(
    clipboard: &Clipboard,
    conn: &RustConnection,
    selection: Atom,
    offer: Offer,
    gate: &mut LockGate,
    owner: Window,
) -> (Option<Item>, u64) {
    let begun = gate.begin();
    let owner_targets = advertised(clipboard, selection, offer.targets);
    let item = match owner_targets.as_deref() {
        None => {
            eprintln!(
                "flamewm: clipboard keeper did not keep a copy: its owner did not answer TARGETS"
            );
            None
        }
        // Only content the history can hold is transferred; a larger value is refused early.
        Some(offered) if keepable(Some(offered), offer.hint) => {
            fetch(clipboard, selection, offered, offer)
        }
        Some(_) => None,
    };
    // TARGETS and the content were read from whoever owns `selection` at that moment. If the owner changed
    // meanwhile, the content may belong to a newer owner whose targets were never checked (a password
    // manager's secret, say). Drop it; that owner's own notification follows.
    gate.sync(LOCK_COUNT.load(Ordering::Acquire));
    let item = match item {
        Some(item)
            if gate.may_keep(begun) && still_owned(current_owner(conn, selection), owner) =>
        {
            Some(item)
        }
        Some(item) => {
            wipe(item);
            None
        }
        None => None,
    };
    (item, begun)
}

/// Current owner window of `selection`; `None` when the request fails.
fn current_owner(conn: &RustConnection, selection: Atom) -> Option<Window> {
    conn.get_selection_owner(selection)
        .ok()?
        .reply()
        .ok()
        .map(|reply| reply.owner)
}

/// Whether the owner read now is still the owner that announced the content being kept.
fn still_owned(current: Option<Window>, announced: Window) -> bool {
    current == Some(announced)
}

/// Whether the keeper's own re-serve window still owns the selection. A selection owned by
/// another client must never be relinquished.
fn keeper_owns(owner: Window, own: Option<Window>) -> bool {
    own.is_some_and(|own| owner == own)
}

/// Gives up the keeper's own `selection` ownership after a clear, so its serve thread receives
/// `SelectionClear` and exits through its normal path.
fn relinquish(conn: &RustConnection, selection: Atom, own: Option<Window>) -> Result<(), String> {
    let owner = conn
        .get_selection_owner(selection)
        .map_err(err)?
        .reply()
        .map_err(err)?
        .owner;
    if !keeper_owns(owner, own) {
        return Ok(());
    }
    conn.set_selection_owner(NONE, selection, CURRENT_TIME)
        .map_err(err)?
        .check()
        .map_err(err)
}

/// Takes `selection` away from whichever client owns it. The displaced owner receives
/// `SelectionClear` and later requesters are refused. Used on lock only: no pre-lock text may be served.
fn evict(conn: &RustConnection, selection: Atom) -> Result<(), String> {
    conn.set_selection_owner(NONE, selection, CURRENT_TIME)
        .map_err(err)?
        .check()
        .map_err(err)
}

/// Gives up the keeper's own re-serve on `selection`, logging a failure. `own` is the window from `clear`.
fn give_up(conn: &RustConnection, selection: Atom, own: Option<Window>) {
    if let Err(error) = relinquish(conn, selection, own) {
        eprintln!("flamewm: clipboard keeper could not relinquish: {error}");
    }
}

/// Keeps a selection the keeper just claimed only when no lock was counted since `begun`, the count the
/// claim was checked under. The watcher counts a lock before it evicts. So if the count read here still
/// shows `begun`, any later lock is counted after this read and evicted after the claim; if it moved, the
/// claim is given up here.
fn keep_claim(
    conn: &RustConnection,
    selection: Atom,
    gate: &mut LockGate,
    begun: u64,
    window: Window,
) -> bool {
    gate.sync(LOCK_COUNT.load(Ordering::Acquire));
    if gate.may_keep(begun) {
        return true;
    }
    give_up(conn, selection, Some(window));
    false
}

/// Drops every kept text and gives up the keeper's own re-serve of it, so its serve thread exits.
fn forget_kept(conn: &RustConnection, selection: Atom, state: &mut Keeper) {
    let own = state.clear();
    give_up(conn, selection, own);
}

/// Drops PRIMARY's kept text and gives up the keeper's own re-serve of it, so its serve thread exits.
fn forget_primary(conn: &RustConnection, selection: Atom, pinned: &mut Pinned) {
    let own = pinned.clear();
    give_up(conn, selection, own);
}

/// Follows one PRIMARY notification: the CLIPBOARD steps on PRIMARY's single kept item, with no history.
/// Ownership is only ever claimed through `owner::reserve_owned`, which declines while anyone owns PRIMARY.
fn follow_primary(
    clipboard: &Clipboard,
    conn: &RustConnection,
    selection: Atom,
    offer: Offer,
    gate: &mut LockGate,
    pinned: &mut Pinned,
    note: &SelectionNotifyEvent,
) {
    match pinned.advance(note) {
        Action::Skip | Action::Forget => {}
        // The keeper's own re-serve echoes back: the kept item is that exact text, so adopt its generation.
        Action::Fetch if pinned.is_echo(note.owner) => {
            if gate.may_reserve_primary() {
                pinned.kept = Some((note.owner, note.selection_timestamp));
            } else {
                forget_primary(conn, selection, pinned);
            }
        }
        Action::Fetch => {
            let (item, begun) = acquire(clipboard, conn, selection, offer, gate, note.owner);
            let kept = item
                .as_ref()
                .map(|_| (note.owner, note.selection_timestamp));
            pinned.replace(item, kept);
            gate.kept_primary(begun);
        }
        // A lock since the kept item was read: its text is dropped rather than taken back.
        Action::Reserve if !gate.may_reserve_primary() => {
            forget_primary(conn, selection, pinned);
        }
        Action::Reserve => {
            if let Some(payloads) = pinned.item.as_ref().map(Item::payloads) {
                let begun = gate.begin();
                match owner::reserve_owned(clipboard.display.clone(), "PRIMARY", payloads) {
                    Ok(Some(window)) => {
                        if keep_claim(conn, selection, gate, begun, window) {
                            pinned.own = Some(window);
                        }
                    }
                    // A newer owner already holds PRIMARY; its own notification replaces the item.
                    Ok(None) => {}
                    Err(error) => {
                        eprintln!(
                            "flamewm: clipboard keeper could not re-serve primary text: {error}"
                        );
                    }
                }
            }
        }
    }
}

/// Publishes the history listing when it or the applied lock count moved since `published` was set. The
/// listing is tagged with `applied`, so the snapshot hides it as soon as a newer lock is counted.
fn publish(history: &ClipHistory, applied: u64, published: &mut Option<(u64, u64)>) {
    let mark = (history.revision(), applied);
    if *published != Some(mark) {
        crate::publish_history(applied, history.listing());
        *published = Some(mark);
    }
}

/// Applies a session lock counted as `count`: drops every pre-lock text, gives up the keeper's re-serve,
/// and takes CLIPBOARD and PRIMARY away from whoever owns them. X has no selection access control, so a
/// remaining owner would serve pre-lock text to any client. Marks `count` as applied.
fn apply_lock(
    conn: &RustConnection,
    selections: [Atom; 2],
    count: u64,
    gate: &mut LockGate,
    state: &mut Keeper,
    applied: &mut u64,
) {
    *applied = count;
    gate.sync(count);
    forget_kept(conn, selections[0], state);
    forget_primary(conn, selections[1], &mut state.primary);
    for target in selections {
        if let Err(error) = evict(conn, target) {
            eprintln!("flamewm: clipboard keeper could not evict the owner: {error}");
        }
    }
}

/// Puts history entry `id` on CLIPBOARD as the newest item, taking the selection from its holder. The
/// entry moves to the top only once the take succeeds. An id the history does not hold does nothing.
/// The take's own `XFixes` echo is adopted like a re-serve, so the text is not read back. A lock counted
/// during the take gives the claim up again (see `keep_claim`), and the entry stays where it was.
fn reselect(
    clipboard: &Clipboard,
    conn: &RustConnection,
    selection: Atom,
    state: &mut Keeper,
    gate: &mut LockGate,
    id: u64,
) {
    let Some(payloads) = state.history.payloads_of(id) else {
        return;
    };
    let begun = gate.begin();
    match owner::take_owned(clipboard.display.clone(), "CLIPBOARD", payloads) {
        Ok(window) => {
            if keep_claim(conn, selection, gate, begun, window) {
                state.history.promote(id);
                state.own = Some(window);
                state.live = true;
                state.kept = None;
                gate.kept(begun);
            }
        }
        Err(error) => {
            eprintln!("flamewm: clipboard keeper could not select a history entry: {error}");
        }
    }
}

/// Starts the lock watcher. Its own connection keeps eviction off the main loop, which can block for
/// seconds in a value read behind an unresponsive owner. Failure is reported and the main loop still
/// handles the lock clear, just later.
fn spawn_lock_watcher(display: Option<String>, atoms: (Atom, Atom, Atom)) -> Result<(), String> {
    std::thread::Builder::new()
        .name("flamewm-clipboard-lock".into())
        .spawn(move || {
            if let Err(error) = watch_lock(display.as_deref(), atoms) {
                eprintln!("flamewm: clipboard lock watcher stopped: {error}");
            }
        })
        .map(|_| ())
        .map_err(err)
}

/// Waits for the lock property on the root window and, on each write, advances `LOCK_COUNT` and evicts
/// `selection` and `primary`. The count advances before the eviction, so a reader that sees the
/// eviction also sees the new count.
fn watch_lock(
    display: Option<&str>,
    (selection, primary, clear): (Atom, Atom, Atom),
) -> Result<(), String> {
    let (conn, screen) = crate::connect::connect(display)?;
    let root = conn.setup().roots[screen].root;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(err)?;
    conn.flush().map_err(err)?;
    loop {
        let Event::PropertyNotify(event) = conn.wait_for_event().map_err(err)? else {
            continue;
        };
        if event.window != root || event.atom != clear {
            continue;
        }
        LOCK_COUNT.fetch_add(1, Ordering::AcqRel);
        for target in [selection, primary] {
            if let Err(error) = evict(&conn, target) {
                eprintln!("flamewm: clipboard keeper could not evict the owner: {error}");
            }
        }
    }
}

fn run(display: Option<&str>) -> Result<(), String> {
    let (conn, screen) = crate::connect::connect(display)?;
    conn.xfixes_query_version(5, 0)
        .map_err(err)?
        .reply()
        .map_err(err)?;
    let atoms = intern(
        &conn,
        &[
            "CLIPBOARD",
            "TARGETS",
            PASSWORD_HINT,
            CLEAR_PROPERTY,
            "PRIMARY",
            codec::URI_LIST,
            codec::GNOME_FILES,
            codec::IMAGE_PNG,
            WAKE_PROPERTY,
        ],
    )?;
    let (selection, targets, hint, clear, primary) =
        (atoms[0], atoms[1], atoms[2], atoms[3], atoms[4]);
    let offer = Offer {
        targets,
        hint,
        uri_list: atoms[5],
        gnome: atoms[6],
        png: atoms[7],
    };
    let wake = atoms[8];
    let root = conn.setup().roots[screen].root;
    let mask = SelectionEventMask::SET_SELECTION_OWNER
        | SelectionEventMask::SELECTION_WINDOW_DESTROY
        | SelectionEventMask::SELECTION_CLIENT_CLOSE;
    for watched in [selection, primary] {
        conn.xfixes_select_selection_input(root, watched, mask)
            .map_err(err)?;
    }
    // Per-connection mask: the WM's lock-time write is the keeper's wake-up for a history clear.
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(err)?;
    conn.flush().map_err(err)?;
    let clipboard = Clipboard::connect_display(display)?;

    // Counts locks. A read that started before a lock, or a re-serve queued before it, must not keep or
    // re-take the pre-lock text. `gate` holds the decisions; `LOCK_COUNT` is the count shared with the
    // watcher, and `applied` is the count this loop has already acted on.
    let epoch: &AtomicU64 = &LOCK_COUNT;
    let mut applied = epoch.load(Ordering::Acquire);
    let mut gate = LockGate::default();
    if let Err(error) = spawn_lock_watcher(display.map(str::to_owned), (selection, primary, clear))
    {
        eprintln!("flamewm: clipboard lock watcher not started: {error}");
    }

    // `live` means the newest history item may be re-served; `kept` is the selection
    // generation (owner window, selection timestamp) whose text it was.
    let mut state = Keeper::new();
    let mut published = None;
    loop {
        publish(&state.history, applied, &mut published);
        let note = match conn.wait_for_event().map_err(err)? {
            Event::XfixesSelectionNotify(note) => note,
            // The WM wrote the lock property: drop every pre-lock text and stop re-serving it.
            // The lock watcher normally counted and evicted already; this pass applies the lock too.
            Event::PropertyNotify(event) if event.window == root && event.atom == clear => {
                let count = epoch.fetch_add(1, Ordering::AcqRel) + 1;
                apply_lock(
                    &conn,
                    [selection, primary],
                    count,
                    &mut gate,
                    &mut state,
                    &mut applied,
                );
                continue;
            }
            // The window manager queued history requests and rang the keeper. The ring carries nothing:
            // any client may write this property, so only the in-process queue is acted on.
            Event::PropertyNotify(event)
                if event.window == root
                    && event.atom == wake
                    && event.state == Property::NEW_VALUE =>
            {
                for request in take_requests() {
                    match request {
                        HistoryRequest::Select(id) => {
                            // A lock the watcher has counted but this loop has not reached yet still
                            // applies first: a pick must never bring pre-lock text back while locked.
                            let count = epoch.load(Ordering::Acquire);
                            if count != applied {
                                apply_lock(
                                    &conn,
                                    [selection, primary],
                                    count,
                                    &mut gate,
                                    &mut state,
                                    &mut applied,
                                );
                            }
                            reselect(&clipboard, &conn, selection, &mut state, &mut gate, id);
                        }
                        HistoryRequest::Remove(id) => state.remove_history(id),
                        HistoryRequest::Clear => state.clear_history(),
                    }
                }
                continue;
            }
            _ => continue,
        };
        if note.selection == primary {
            gate.sync(epoch.load(Ordering::Acquire));
            follow_primary(
                &clipboard,
                &conn,
                primary,
                offer,
                &mut gate,
                &mut state.primary,
                &note,
            );
            continue;
        }
        if note.selection != selection {
            continue;
        }
        gate.sync(epoch.load(Ordering::Acquire));
        match state.advance(&note) {
            Action::Skip => {}
            // The keeper's own re-serve echoes back. The newest history item is that exact text,
            // so adopt the generation and skip the TARGETS and text read-back. Only while no lock
            // has come since it was kept: otherwise the text predates the lock and is dropped.
            Action::Fetch if state.live && state.own == Some(note.owner) => {
                if gate.may_reserve() {
                    state.kept = Some((note.owner, note.selection_timestamp));
                } else {
                    forget_kept(&conn, selection, &mut state);
                }
            }
            Action::Fetch => {
                // A foreign owner replaced the re-served content: the echo guard no longer applies.
                state.own = None;
                let (item, begun) =
                    acquire(&clipboard, &conn, selection, offer, &mut gate, note.owner);
                // A duplicate of the newest item is still the live content; a rejected item is not.
                let live = item.is_some_and(|item| {
                    let same_as_newest = state.history.newest() == Some(&item);
                    state.history.push(item) || same_as_newest
                });
                state.live = live;
                state.kept = live.then_some((note.owner, note.selection_timestamp));
                gate.kept(begun);
            }
            Action::Forget => {}
            // A lock since the newest item was kept: its clear may still be queued behind this event, so
            // the text is dropped now instead of being taken back.
            Action::Reserve if !gate.may_reserve() => {
                forget_kept(&conn, selection, &mut state);
            }
            Action::Reserve => {
                let newest = state.history.newest().filter(|_| state.live);
                if let Some(payloads) = newest.map(Item::payloads) {
                    // Same owner as `Clipboard::set_text`, but keeps the window id for the echo above.
                    let begun = gate.begin();
                    match owner::reserve_owned(clipboard.display.clone(), "CLIPBOARD", payloads) {
                        Ok(Some(window)) => {
                            if keep_claim(&conn, selection, &mut gate, begun, window) {
                                state.own = Some(window);
                            }
                        }
                        // A newer copy is already owned: the re-serve is not needed, and the
                        // state stays exactly as a failed verification left it (no window,
                        // history and `live` untouched).
                        Ok(None) => {}
                        Err(error) => {
                            eprintln!("flamewm: clipboard keeper could not re-serve text: {error}");
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notify(
        owner: Window,
        subtype: SelectionEvent,
        window: Window,
        selection_timestamp: u32,
    ) -> SelectionNotifyEvent {
        SelectionNotifyEvent {
            response_type: 0,
            subtype,
            sequence: 0,
            window,
            owner,
            selection: 2,
            timestamp: 3,
            selection_timestamp,
        }
    }

    fn live_state(owner: Window, timestamp: u32) -> Keeper {
        let mut state = Keeper::new();
        assert!(state.history.push(Item::Text("kept".into())));
        state.live = true;
        state.kept = Some((owner, timestamp));
        state
    }

    #[test]
    fn owner_window_or_client_close_reserves_and_explicit_clear_forgets() {
        let destroy = SelectionEvent::SELECTION_WINDOW_DESTROY;
        let close = SelectionEvent::SELECTION_CLIENT_CLOSE;
        assert_eq!(step(&notify(NONE, destroy, 42, 7)), Step::Reserve);
        assert_eq!(step(&notify(NONE, close, 42, 7)), Step::Reserve);
        assert_eq!(
            step(&notify(NONE, SelectionEvent::SET_SELECTION_OWNER, 42, 7)),
            Step::Forget
        );
    }

    #[test]
    fn foreign_owner_is_fetched_but_vanished_window_is_reserved() {
        let set = SelectionEvent::SET_SELECTION_OWNER;
        let destroy = SelectionEvent::SELECTION_WINDOW_DESTROY;
        assert_eq!(step(&notify(42, set, 1, 7)), Step::Fetch);
        assert_eq!(step(&notify(42, destroy, 42, 7)), Step::Reserve);
        assert_eq!(
            step(&notify(42, SelectionEvent::SELECTION_CLIENT_CLOSE, 42, 7)),
            Step::Reserve
        );
        assert_eq!(step(&notify(43, destroy, 42, 7)), Step::Fetch);
    }

    #[test]
    fn destroyed_window_as_owner_reserves_even_for_a_coalescible_generation() {
        let mut state = live_state(42, 7);
        let note = notify(42, SelectionEvent::SELECTION_WINDOW_DESTROY, 42, 7);
        assert_eq!(state.advance(&note), Action::Reserve);
        assert_eq!(state.kept, None);
        assert!(state.live);
        assert_eq!(state.history.newest(), Some(&Item::Text("kept".into())));
    }

    #[test]
    fn different_live_owner_after_destroy_is_fetched() {
        let mut state = live_state(42, 7);
        let note = notify(43, SelectionEvent::SELECTION_WINDOW_DESTROY, 42, 7);
        assert_eq!(state.advance(&note), Action::Fetch);
        assert_eq!(state.kept, Some((42, 7)));
        assert!(state.live);
    }

    #[test]
    fn explicit_clear_forgets_history_and_generation() {
        let mut state = live_state(42, 7);
        state.own = Some(9);
        let note = notify(NONE, SelectionEvent::SET_SELECTION_OWNER, 1, 7);
        assert_eq!(state.advance(&note), Action::Forget);
        assert_eq!(state.kept, None);
        assert_eq!(state.own, None);
        assert!(!state.live);
        assert!(state.history.newest().is_none());
    }

    #[test]
    fn removing_the_live_entry_ends_the_live_state() {
        let mut state = live_state(42, 7);
        let live_id = state.history.newest_id().expect("kept item");
        state.remove_history(live_id);
        assert!(!state.live);
        assert_eq!(state.kept, None);
        assert!(state.history.newest().is_none());
    }

    #[test]
    fn removing_an_older_entry_keeps_the_live_selection() {
        let mut state = Keeper::new();
        assert!(state.history.push(Item::Text("older".into())));
        assert!(state.history.push(Item::Text("kept".into())));
        state.live = true;
        state.kept = Some((42, 7));
        let older = state.history.listing()[1].id;
        state.remove_history(older);
        assert!(state.live);
        assert_eq!(state.kept, Some((42, 7)));
        assert_eq!(state.history.newest(), Some(&Item::Text("kept".into())));
        assert_eq!(state.history.listing().len(), 1);
    }

    #[test]
    fn explicit_clear_hands_out_the_own_window_once() {
        let mut state = live_state(42, 7);
        state.own = Some(9);
        assert_eq!(state.clear(), Some(9));
        assert_eq!(state.own, None);
        assert_eq!(state.clear(), None);
    }

    #[test]
    fn another_clients_selection_is_never_relinquished() {
        assert!(keeper_owns(9, Some(9)));
        assert!(!keeper_owns(7, Some(9)));
        assert!(!keeper_owns(NONE, Some(9)));
        assert!(!keeper_owns(9, None));
    }

    #[test]
    fn destroyed_owner_clears_the_own_window() {
        let mut state = live_state(42, 7);
        state.own = Some(42);
        let note = notify(42, SelectionEvent::SELECTION_WINDOW_DESTROY, 42, 7);
        assert_eq!(state.advance(&note), Action::Reserve);
        assert_eq!(state.own, None);
    }

    #[test]
    fn repeated_notification_for_the_kept_generation_is_skipped() {
        let mut state = live_state(42, 7);
        let note = notify(42, SelectionEvent::SET_SELECTION_OWNER, 1, 7);
        assert_eq!(state.advance(&note), Action::Skip);
        assert_eq!(state.kept, Some((42, 7)));
        assert!(state.live);
    }

    #[test]
    fn new_generation_owner_or_lost_live_text_is_fetched() {
        let state = live_state(42, 7);
        let set = SelectionEvent::SET_SELECTION_OWNER;
        for (note, kept, live) in [
            (notify(42, set, 1, 8), state.kept, state.live),
            (notify(43, set, 1, 7), state.kept, state.live),
            (notify(42, set, 1, 7), None, state.live),
            (notify(42, set, 1, 7), state.kept, false),
        ] {
            assert_eq!(action(&note, kept, live), Action::Fetch);
        }
    }

    #[test]
    fn content_read_after_an_owner_change_is_not_kept() {
        assert!(still_owned(Some(42), 42));
        assert!(!still_owned(Some(43), 42));
        assert!(!still_owned(Some(NONE), 42));
        assert!(!still_owned(None, 42));
    }

    #[test]
    fn password_hint_or_unanswered_targets_are_never_kept() {
        const HINT: Atom = 9;
        assert!(keepable(Some(&[5, 6]), HINT));
        assert!(!keepable(Some(&[5, HINT]), HINT));
        assert!(!keepable(None, HINT));
    }

    #[test]
    fn lock_during_a_read_blocks_keeping_its_text() {
        let mut gate = LockGate::default();
        gate.sync(0);
        let begun = gate.begin();
        gate.sync(1);
        assert!(!gate.may_keep(begun));
    }

    #[test]
    fn read_begun_after_a_lock_may_keep() {
        let mut gate = LockGate::default();
        gate.sync(1);
        let begun = gate.begin();
        assert!(gate.may_keep(begun));
    }

    #[test]
    fn kept_text_is_reserved_only_within_its_lock_count() {
        let mut gate = LockGate::default();
        gate.sync(0);
        let begun = gate.begin();
        gate.kept(begun);
        assert!(gate.may_reserve());
        gate.sync(1);
        assert!(!gate.may_reserve());
        let now = gate.begin();
        gate.kept(now);
        assert!(gate.may_reserve());
    }

    #[test]
    fn stale_publish_never_moves_the_lock_count_back() {
        let mut gate = LockGate::default();
        gate.sync(2);
        gate.sync(1);
        assert_eq!(gate.begin(), 2);
    }

    fn primary_state(owner: Window, timestamp: u32) -> Pinned {
        Pinned {
            item: Some(Item::Text("primary".into())),
            kept: Some((owner, timestamp)),
            own: None,
        }
    }

    #[test]
    fn primary_explicit_clear_drops_its_item_only() {
        let mut state = live_state(42, 7);
        state.primary = primary_state(43, 8);
        let note = notify(NONE, SelectionEvent::SET_SELECTION_OWNER, 1, 8);
        assert_eq!(state.primary.advance(&note), Action::Forget);
        assert_eq!(state.primary.item, None);
        assert_eq!(state.primary.kept, None);
        assert_eq!(state.history.newest(), Some(&Item::Text("kept".into())));
        assert!(state.live);
    }

    #[test]
    fn primary_reserves_when_its_owner_vanishes_and_keeps_the_item() {
        let mut pinned = primary_state(42, 7);
        let note = notify(NONE, SelectionEvent::SELECTION_WINDOW_DESTROY, 42, 7);
        assert_eq!(pinned.advance(&note), Action::Reserve);
        assert_eq!(pinned.kept, None);
        assert_eq!(pinned.item, Some(Item::Text("primary".into())));
    }

    #[test]
    fn primary_repeated_generation_is_skipped_and_a_new_owner_is_fetched() {
        let mut pinned = primary_state(42, 7);
        let set = SelectionEvent::SET_SELECTION_OWNER;
        assert_eq!(pinned.advance(&notify(42, set, 1, 7)), Action::Skip);
        assert_eq!(pinned.advance(&notify(43, set, 1, 7)), Action::Fetch);
        assert_eq!(pinned.kept, Some((42, 7)));
        assert!(pinned.item.is_some());
    }

    #[test]
    fn primary_own_reserve_is_an_echo_only_while_its_item_is_kept() {
        let mut pinned = primary_state(42, 7);
        pinned.kept = None;
        pinned.own = Some(9);
        assert!(pinned.is_echo(9));
        assert!(!pinned.is_echo(42));
        let note = notify(9, SelectionEvent::SET_SELECTION_OWNER, 1, 8);
        assert_eq!(pinned.advance(&note), Action::Fetch);
        pinned.item = None;
        assert!(!pinned.is_echo(9));
    }

    #[test]
    fn primary_replacement_wipes_the_old_item_and_gives_up_its_own_window() {
        let mut pinned = primary_state(42, 7);
        pinned.own = Some(9);
        pinned.replace(Some(Item::Text("new".into())), Some((43, 8)));
        assert_eq!(pinned.item, Some(Item::Text("new".into())));
        assert_eq!(pinned.kept, Some((43, 8)));
        assert_eq!(pinned.own, None);
        pinned.replace(None, None);
        assert_eq!(pinned.item, None);
        assert_eq!(pinned.kept, None);
    }

    #[test]
    fn primary_clear_hands_out_its_own_window_once() {
        let mut pinned = primary_state(42, 7);
        pinned.own = Some(9);
        assert_eq!(pinned.clear(), Some(9));
        assert_eq!(pinned.item, None);
        assert_eq!(pinned.clear(), None);
    }

    #[test]
    fn primary_kept_before_a_lock_is_not_revived_by_a_later_clipboard_copy() {
        let mut gate = LockGate::default();
        gate.sync(0);
        let begun = gate.begin();
        gate.kept_primary(begun);
        assert!(gate.may_reserve_primary());
        gate.sync(1);
        let now = gate.begin();
        gate.kept(now);
        assert!(gate.may_reserve());
        assert!(!gate.may_reserve_primary());
        gate.kept_primary(now);
        assert!(gate.may_reserve_primary());
    }
}
