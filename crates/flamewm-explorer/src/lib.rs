//! Filesystem and navigation model for the native `FlameWM` explorer.
//! Filesystem work must be performed by the worker; the UI thread only projects snapshots.
#![cfg_attr(rustfmt, rustfmt::skip)]
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::ops::Range;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use std::path::{Path, PathBuf};
#[cfg(test)]
use std::os::unix::fs::symlink;
use std::time::SystemTime;

pub mod access;
pub mod appicon;
pub mod archive;
pub mod bulk_rename;
pub mod clipboard;
pub mod dndext;
pub mod dropzone;
pub mod columns;
pub mod ops;
pub mod places;
pub mod prefs;
pub mod preview;
pub mod probe;
pub mod remote;
pub mod properties;
pub mod refresh;
pub mod removal_selection;
pub mod scan_gate;
pub mod scroll;
pub mod search;
pub mod shift_delete;
pub mod thumbs;
pub mod trash;
pub mod view;
pub mod window_title;

pub use preview::Preview;

#[rustfmt::skip]
pub mod jobs;
pub mod job_notice;
pub mod progress;
pub mod run_file;
/// Marquee row-span arithmetic. The file lives under `src/app/` (the marquee owner) but belongs to
/// the library, where the band selection state is defined.
#[path = "app/marquee.rs"]
mod marquee;
#[cfg(test)]
mod bench_explorer;
/// Row widgets in the template. The list viewport decides how many of them are shown: the window plus
/// `scroll::OVERSCAN_ROWS` painted rows on each side (see `scroll::max_window_rows`).
pub const ROW_SLOTS: usize = 128;

thread_local! {
    static LOCAL_NOW: RefCell<Option<(std::time::Instant, chrono::DateTime<chrono::Local>)>>
        = const { RefCell::new(None) };
}
/// Local time, read at most once per second per thread. `Local::now` resolves the time zone on every
/// call, and the listing asks for it once per stale row; the labels only need the day, which a
/// one-second-old reading gets right except in the same second as midnight.
#[must_use]
pub fn local_now() -> chrono::DateTime<chrono::Local> {
    LOCAL_NOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        let instant = std::time::Instant::now();
        if let Some((taken, now)) = cell.as_ref()
            && instant.duration_since(*taken) < std::time::Duration::from_secs(1)
        {
            return *now;
        }
        let now = chrono::Local::now();
        *cell = Some((instant, now));
        now
    })
}

/// Listing row shown by DOM list slot `slot`. The first `scroll::OVERSCAN_ROWS` slots are the band above
/// the window, so slot k shows listing row `origin + k - OVERSCAN_ROWS`. Paint and hit-testing both use this mapping.
#[must_use] pub fn row_slot_index(origin: usize, slot: usize) -> isize {
    origin as isize + slot as isize - scroll::OVERSCAN_ROWS as isize
}
pub const MAX_LISTED_ENTRIES: usize = 100_000;
/// Navigation steps kept per tab. COSMIC Files (`.vendor/cosmic-epoch/cosmic-files/src/tab.rs:3504`)
/// truncates forward history on visit but keeps every older step; here the oldest steps are dropped
/// past the cap so a long browsing session retains only a few tens of KiB of paths per tab.
pub const MAX_HISTORY: usize = 256;

/// Longest text a `TextField` keeps when typing or pasting: `PATH_MAX`, the longest path the system
/// accepts, so rename, new folder, path and search entries lose nothing a real use needs.
const FIELD_MAX_CHARS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy { Name, Size, Modified }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub directory: bool,
    pub symlink: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// A folder the current user cannot list or enter (drawn with a lock badge). Set by the fill.
    pub locked: bool,
    /// True for a row the lister typed from readdir alone: size, time, lock and symlink target are
    /// still unknown. `fill_entry_facts` clears it with one stat of the row.
    pub facts_pending: bool,
}
impl Entry {
    #[must_use] pub fn new(path: PathBuf, name: String, directory: bool, symlink: bool, size: u64, modified: Option<SystemTime>) -> Self {
        Self { path, name, directory, symlink, size, modified, locked: false, facts_pending: false }
    }
    #[must_use] pub fn size_label(&self) -> String {
        if self.directory { return "—".into(); }
        flamewm_api::format::human_size(self.size)
    }
    #[must_use] pub fn modified_label(&self) -> String {
        self.modified.map_or_else(|| "—".into(), |m| view::date_label(m, local_now()))
    }
}

/// Rows in the first streamed batch: small, so the first rows paint before the directory is fully read.
pub const FIRST_BATCH: usize = 256;
/// Rows in every later streamed batch.
pub const LATER_BATCH: usize = 2048;

/// The one ordering used by every listing: folders first, then `sort`, then name as the tie-break.
/// Delegates to `view::sort_entries`, the comparator the explorer window sorts with, so a helper
/// listing and the window never disagree on the order of rows.
pub fn sort_listing(entries: &mut [Entry], sort: SortBy) {
    let column = match sort {
        SortBy::Name => view::Column::Name,
        SortBy::Size => view::Column::Size,
        SortBy::Modified => view::Column::Modified,
    };
    view::sort_entries(entries, view::ColumnSort { column, descending: false });
}

/// Rows per worker batch of the metadata fill; each batch is one stat per row.
pub const FACTS_BATCH: usize = 512;

/// Streams a directory in readdir order as batches of at most `FIRST_BATCH`, then `LATER_BATCH` rows.
/// Each row is typed from readdir (`d_type`) with no stat; its size, time, lock and symlink target
/// stay pending (`facts_pending`) until `fill_entry_facts_cancellable` runs over the listing.
/// `emit` returns false to stop early (a newer request superseded this one); the call then returns `Ok(false)`.
pub fn list_directory_streamed(dir: &Path, show_hidden: bool, mut emit: impl FnMut(Vec<Entry>) -> bool) -> io::Result<bool> {
    list_directory_streamed_cancellable(dir, show_hidden, &mut emit, || false)
}

/// What a streamed listing reached. `completed` is false when the scan was cancelled or its consumer
/// stopped; `truncated` is true when the folder holds more rows than `MAX_LISTED_ENTRIES` kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListOutcome { pub completed: bool, pub truncated: bool }

/// Like `list_directory_streamed`, but checks for cancellation even when all entries are hidden.
pub fn list_directory_streamed_cancellable(dir: &Path, show_hidden: bool, emit: impl FnMut(Vec<Entry>) -> bool, cancelled: impl FnMut() -> bool) -> io::Result<bool> {
    list_directory_capped(dir, show_hidden, emit, cancelled).map(|outcome| outcome.completed)
}

/// The streamed listing of [`list_directory_streamed_cancellable`], also reporting whether the
/// `MAX_LISTED_ENTRIES` cap cut the folder short, so the UI can say the view is partial.
pub fn list_directory_capped(dir: &Path, show_hidden: bool, emit: impl FnMut(Vec<Entry>) -> bool, cancelled: impl FnMut() -> bool) -> io::Result<ListOutcome> {
    list_with_cap(dir, show_hidden, MAX_LISTED_ENTRIES, emit, cancelled)
}

/// Status-line text for a listing that the cap cut short.
#[must_use] pub fn truncated_notice() -> String {
    format!("Showing the first {MAX_LISTED_ENTRIES} items; the folder has more. Bulk actions only reach the shown items.")
}

/// [`list_directory_capped`] with an explicit row cap (tests use a small one).
pub(crate) fn list_with_cap(dir: &Path, show_hidden: bool, cap: usize, mut emit: impl FnMut(Vec<Entry>) -> bool, mut cancelled: impl FnMut() -> bool) -> io::Result<ListOutcome> {
    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut total = 0usize;
    let mut truncated = false;
    let mut staging_seen = false;
    for (index, item) in fs::read_dir(dir)?.enumerate() {
        if index % 64 == 0 && cancelled() { return Ok(ListOutcome { completed: false, truncated }); }
        // One unreadable entry must not hide its siblings: a failed readdir step is skipped.
        let Ok(item) = item else { continue };
        // Reuse the `OsString` name for both the hidden check and the path; `item.path()` would
        // re-read and re-allocate the same name. The owned `String` is only built for kept rows.
        let os_name = item.file_name();
        let name = os_name.to_string_lossy();
        if name.starts_with(jobs::HIDDEN_PREFIX) { staging_seen = true; }
        if !show_hidden && name.starts_with('.') { continue; }
        // Only a row past the cap marks the listing partial: a folder of exactly `cap` rows is complete.
        if total >= cap { truncated = true; break; }
        let name = name.into_owned();
        let path = dir.join(&os_name);
        // Folder-ness comes from the d_type that readdir already returned. A symlink's target type
        // is resolved by the fill, so a symlinked folder sorts as a file until its facts land.
        let file_type = item.file_type();
        let symlink = file_type.as_ref().is_ok_and(fs::FileType::is_symlink);
        let directory = file_type.is_ok_and(|kind| kind.is_dir());
        let mut entry = Entry::new(path, name, directory, symlink, 0, None);
        entry.facts_pending = true;
        batch.push(entry);
        total += 1;
        let limit = if total <= FIRST_BATCH { FIRST_BATCH } else { LATER_BATCH };
        if batch.len() >= limit
            && !emit(std::mem::replace(&mut batch, Vec::with_capacity(LATER_BATCH))) { return Ok(ListOutcome { completed: false, truncated }); }
    }
    let completed = batch.is_empty() || emit(batch);
    // Leftovers of dead processes (a set-aside original, an unfinished copy) are put back or removed here, so a
    // crashed move does not leave its original hidden until some transfer happens in this folder. The rename is an
    // inotify event, so a live refresh shows a restored original. Live owners are never touched.
    if staging_seen {
        for warning in jobs::sweep_dead_parts(dir) {
            eprintln!("flamewm-explorer: {warning}");
        }
    }
    Ok(ListOutcome { completed, truncated })
}

/// Fills the facts of one pending row: size, modified time, symlink flag and folder-ness, and the lock
/// state of a folder the user cannot enter. A symlink row shows what it opens (size, time, folder-ness of
/// the target, as KIO's `KFileItem` does); a dangling link keeps its own facts. A row that cannot be
/// stat'ed keeps its readdir type; a folder is then marked locked.
pub fn fill_entry_facts(entry: &mut Entry, my_uid: u32) {
    use std::os::unix::fs::MetadataExt;
    entry.facts_pending = false;
    let Ok(meta) = fs::symlink_metadata(&entry.path) else {
        entry.locked = entry.directory;
        return;
    };
    let symlink = meta.file_type().is_symlink();
    entry.symlink = symlink;
    // One bounded target stat, the same cost as the folder check it replaces.
    let target = if symlink { probe::metadata(&entry.path).ok() } else { None };
    let facts = target.as_ref().unwrap_or(&meta);
    entry.size = facts.len();
    entry.modified = facts.modified().ok();
    entry.directory = facts.is_dir();
    entry.locked = entry.directory && !symlink && access::blocks_user(meta.mode(), meta.uid(), my_uid);
}

/// Fills pending rows of `entries` in visible-first order. `visible` is read before every batch, so a
/// scroll retargets the fill: rows of the visible window come first, then the rest in listing order.
/// `emit` receives each batch as `(index, filled row)`. Returns `Ok(false)` when `cancelled` fired or
/// `emit` returned false; `true` once no pending row is left. Every batch fills at least one row.
pub fn fill_entry_facts_cancellable(entries: &mut [Entry], visible: impl FnMut() -> Range<usize>, mut emit: impl FnMut(Vec<(usize, Entry)>) -> bool, cancelled: impl FnMut() -> bool) -> bool {
    fill_pending_batches(entries, visible, cancelled, |entries, picked| {
        emit(picked.iter().map(|&index| (index, entries[index].clone())).collect())
    })
}

/// Pending rows from which the eager fill stats on several threads.
const PARALLEL_FILL_MIN: usize = 4096;

/// Threads for a large stat walk, the calling thread included.
pub(crate) fn scan_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

/// [`fill_entry_facts_cancellable`] for callers that keep the filled rows in `entries` and need no
/// copies: the eager listing fill and `list_directory` discarded every cloned row before this split.
/// A large fill runs on scoped threads; no row order is observable there, so `visible` is not read.
pub fn fill_entry_facts_in_place(entries: &mut [Entry], visible: impl FnMut() -> Range<usize>, cancelled: impl FnMut() -> bool) -> bool {
    // Size first: `scan_threads` reads the CPU quota from the system, which a small folder need not pay.
    if entries.len() >= PARALLEL_FILL_MIN && entries.iter().filter(|e| e.facts_pending).count() >= PARALLEL_FILL_MIN {
        let threads = scan_threads();
        if threads > 1 {
            return fill_parallel(entries, threads, cancelled);
        }
    }
    fill_pending_batches(entries, visible, cancelled, |_, _| true)
}

/// Threads take small chunks from a shared queue. `cancelled` runs on the calling thread before each
/// of its rows and stops the others, which are all joined before this returns.
fn fill_parallel(entries: &mut [Entry], threads: usize, mut cancelled: impl FnMut() -> bool) -> bool {
    let my_uid = access::current_ids().0;
    let stop = AtomicBool::new(false);
    let queue = Mutex::new(entries.chunks_mut(64));
    let next = || queue.lock().unwrap_or_else(PoisonError::into_inner).next();
    std::thread::scope(|scope| {
        for _ in 1..threads {
            // A failed spawn only means fewer helpers: the calling thread drains the queue.
            let _ = std::thread::Builder::new().spawn_scoped(scope, || {
                while let Some(chunk) = next() {
                    for entry in chunk.iter_mut().filter(|e| e.facts_pending) {
                        if stop.load(Ordering::Relaxed) { return; }
                        fill_entry_facts(entry, my_uid);
                    }
                }
            });
        }
        while let Some(chunk) = next() {
            for entry in chunk.iter_mut().filter(|e| e.facts_pending) {
                if cancelled() {
                    stop.store(true, Ordering::Relaxed);
                    return false;
                }
                fill_entry_facts(entry, my_uid);
            }
        }
        true
    })
}

/// Shared visible-first loop. `batch` sees the rows just filled (by index) and returns false to stop.
fn fill_pending_batches(entries: &mut [Entry], mut visible: impl FnMut() -> Range<usize>, mut cancelled: impl FnMut() -> bool, mut batch: impl FnMut(&[Entry], &[usize]) -> bool) -> bool {
    let my_uid = access::current_ids().0;
    let mut rest = 0usize;
    loop {
        if cancelled() { return false; }
        let window = visible();
        let start = window.start.min(entries.len());
        let end = window.end.min(entries.len()).max(start);
        let mut picked: Vec<usize> = (start..end).filter(|&i| entries[i].facts_pending).take(FACTS_BATCH).collect();
        while rest < entries.len() && picked.len() < FACTS_BATCH {
            if entries[rest].facts_pending && !(start..end).contains(&rest) { picked.push(rest); }
            rest += 1;
        }
        if picked.is_empty() { return true; }
        for &index in &picked {
            // Per-entry cancellation: a navigation retarget must not wait for a
            // whole 512-entry batch of stats on a slow filesystem to notice.
            if cancelled() { return false; }
            fill_entry_facts(&mut entries[index], my_uid);
        }
        if !batch(entries, &picked) { return false; }
    }
}

/// Complete listing with every row's facts filled, sorted in the shared order.
pub fn list_directory(dir: &Path, show_hidden: bool, sort: SortBy) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    list_directory_streamed(dir, show_hidden, |batch| { entries.extend(batch); true })?;
    fill_entry_facts_in_place(&mut entries, || 0..0, || false);
    sort_listing(&mut entries, sort);
    Ok(entries)
}

/// Case-insensitive substring test against a name. Both-ASCII input compares bytes in place. Any
/// non-ASCII side folds character by character (the folding `search.rs` uses), so a filter pass
/// allocates no lowercase copy of a name or of the needle.
fn contains_lower(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() { return true; }
    if needle.is_ascii() && haystack.is_ascii() {
        return haystack.len() >= needle.len()
            && haystack.as_bytes().windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()));
    }
    haystack.char_indices().any(|(at, _)| folded_starts_with(&haystack[at..], needle))
}

/// True when `text` starts with `prefix`, comparing both sides as lowercase character streams.
fn folded_starts_with(text: &str, prefix: &str) -> bool {
    let mut folded = text.chars().flat_map(char::to_lowercase);
    prefix.chars().flat_map(char::to_lowercase).all(|wanted| folded.next() == Some(wanted))
}

/// Filter match against `entry.name`, case-insensitive in `query` without allocating per call.
fn entry_matches(entry: &Entry, query: &str) -> bool {
    contains_lower(&entry.name, query)
}

/// Filtered row indexes into `Tab::entries` for one query and one structure epoch, in list order.
/// `scanned` is the entries prefix already tested: a streamed append only tests the new suffix.
#[derive(Clone, Debug)]
struct FilterIndex { epoch: u64, query: String, scanned: usize, rows: Vec<usize> }

/// Byte key of a path, equal exactly when the paths compare equal. Hashing bytes is far cheaper than
/// `Path`'s per-component hash; only a path spelled with redundant separators or `.` is rebuilt.
fn path_key(path: &Path) -> Cow<'_, [u8]> {
    let bytes = path.as_os_str().as_bytes();
    let redundant = bytes.ends_with(b"/")
        || bytes.ends_with(b"/.")
        || bytes.windows(2).any(|pair| pair == b"//")
        || bytes.windows(3).any(|three| three == b"/./");
    if redundant {
        Cow::Owned(path.components().collect::<PathBuf>().into_os_string().into_vec())
    } else {
        Cow::Borrowed(bytes)
    }
}

/// Sorted like `paths.sort()`. Children of one folder (the usual selection) share their parent
/// bytes, so only the file names need comparing; anything else takes the component-wise order.
fn sort_paths(paths: &mut [PathBuf]) {
    let Some(first) = paths.first() else { return };
    let bytes = first.as_os_str().as_bytes();
    let cut = bytes.iter().rposition(|&b| b == b'/').map_or(0, |at| at + 1);
    let parent = bytes[..cut].to_vec();
    let siblings = paths.iter().all(|path| {
        path.as_os_str()
            .as_bytes()
            .strip_prefix(parent.as_slice())
            .is_some_and(|name| !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/'))
    });
    if siblings {
        paths.sort_unstable_by(|a, b| a.as_os_str().as_bytes()[cut..].cmp(&b.as_os_str().as_bytes()[cut..]));
    } else {
        paths.sort_unstable();
    }
}

/// Row index of each path for one structure epoch. `scanned` is the entries prefix already mapped,
/// so appends only insert the new rows. Built on first lookup after a non-append mutation.
#[derive(Clone, Debug)]
struct PathIndex { epoch: u64, scanned: usize, rows: HashMap<Vec<u8>, usize> }

/// Filtered listing in list order. With a query it walks the cached match rows, so no entry is
/// re-tested; without one every entry is a row.
enum VisibleRows<'a> { All(std::slice::Iter<'a, Entry>), Matches(std::vec::IntoIter<&'a Entry>) }
impl<'a> Iterator for VisibleRows<'a> {
    type Item = &'a Entry;
    fn next(&mut self) -> Option<&'a Entry> { match self { Self::All(rows)=>rows.next(), Self::Matches(rows)=>rows.next() } }
}

/// One rubber-band drag. `base` is the selection frozen at press; `applied` is the window band last
/// written on top of it, with the state it was cut from (the basis that decides incremental or full).
#[derive(Clone, Debug)]
struct BandDrag { base: HashSet<PathBuf>, pre: HashSet<PathBuf>, applied: Option<BandApplied>, additive: bool }

#[derive(Clone, Debug)]
struct BandApplied { rows: Option<(usize, usize)>, scroll: usize, search: String, revision: u64, selected_len: usize }

#[derive(Clone, Debug)]
pub struct Tab {
    pub selected_paths: HashSet<PathBuf>,
    history: Vec<PathBuf>,
    cursor: usize,
    pub entries: Vec<Entry>,
    pub selected: Option<PathBuf>,
    anchor: Option<PathBuf>,
    /// Index of the first filtered row in the window.
    pub scroll: usize,
    pub search: String,
    pub loading: bool,
    /// True while a load started from an empty listing paints streamed batches. A live refresh keeps
    /// the rows on screen and applies one diff when the complete listing lands.
    pub streaming: bool,
    /// True when `entries` is known to be in the current display order. A streamed chunk clears it
    /// (the UI restores it when the chunk provably continues the order) and one full sort at the end
    /// of the listing sets it again.
    pub sorted: bool,
    /// True when `entries` holds only the first `MAX_LISTED_ENTRIES` rows of a larger folder. Kept
    /// on the tab, unlike the status message, so later status text cannot hide it.
    pub partial: bool,
    /// Bumped by every entries mutation; keys the projection cache.
    revision: u64,
    /// Bumped when entries change in a way `filter_cache` and `path_index` cannot extend: a
    /// replacement, reorder, removal or rename. Appends keep it (the prefix is unchanged) and a
    /// facts batch keeps it unless a row's name changed, so streaming extends the scanned prefix.
    structure_epoch: u64,
    filter_cache: RefCell<Option<FilterIndex>>,
    path_index: RefCell<Option<PathIndex>>,
    /// Live rubber-band drag state; `None` outside a drag.
    band: Option<BandDrag>,
    /// Bumped whenever a drag changes the applied band rows, so the shell re-projects them.
    pub band_epoch: u64,
    /// Rows a live remote refresh has streamed so far. They replace `entries` only when it completes.
    staged: Vec<Entry>,
    /// Recursive-search results shown in place of the folder listing (`None` shows the folder). Every
    /// row accessor reads them first, so the scroll limits, selection, keys, rubber band, type-ahead and
    /// file operations all act on the rows the pane draws.
    search_rows: Option<Vec<Entry>>,
    /// Explorer activation stamp of the last time this tab became active; orders the listing release.
    used: u64,
}
impl Tab {
    #[must_use] pub fn new(path: PathBuf) -> Self { Self { selected_paths:HashSet::new(), history: vec![path], cursor:0, entries:Vec::new(), selected:None, anchor:None, scroll:0, search:String::new(), loading:true, streaming:true, sorted:true, partial:false, revision:0, structure_epoch:0, filter_cache:RefCell::new(None), path_index:RefCell::new(None), band:None, band_epoch:0, staged:Vec::new(), search_rows:None, used:0 } }
    /// Marks this tab as the active one. The revision moves so projection caches keyed on it cannot
    /// mistake this tab for the one that was active before.
    fn activate(&mut self, stamp: u64) { self.used = stamp; self.revision += 1; }
    /// Navigation candidate: history and cursor only. A full `Clone` copies the current listing
    /// (100k `Entry` values on a large folder) before `visit` clears it again.
    #[must_use] pub fn clone_for_navigation(&self) -> Self {
        Self { history:self.history.clone(), cursor:self.cursor, ..Self::new(self.path().to_path_buf()) }
    }
    /// Replaces the listing; the filtered-count cache is invalidated.
    pub fn set_entries(&mut self, items: Vec<Entry>) { self.entries=items; self.sorted=false; self.revision+=1; self.structure_epoch+=1; }
    /// Appends a streamed chunk. Existing rows keep their order and identity, so the structure
    /// epoch is kept and the match/path indexes extend over the new suffix only.
    pub fn extend_entries(&mut self, items: Vec<Entry>) { self.entries.extend(items); self.sorted=false; self.revision+=1; }
    /// Installs facts the worker filled for rows of this listing. A `(index, row)` lands on its index
    /// when the path still matches; rows that moved since the batch was cut are found by path in one pass.
    pub fn apply_facts(&mut self, facts: Vec<(usize, Entry)>) -> bool {
        self.apply_facts_for_sort(facts, view::ColumnSort::default())
    }
    fn apply_facts_for_sort(&mut self, facts: Vec<(usize, Entry)>, sort: view::ColumnSort) -> bool {
        let mut applied = false;
        // Indexes of rows whose comparator fields changed. Only pairs touching these can leave the order.
        let mut reordered: Vec<usize> = Vec::new();
        let mut name_changed = false;
        let mut moved = std::collections::HashMap::new();
        // Which fact fields the comparator actually reads: every column groups by `directory`
        // first, then Name reads `name` (facts never change it), Size reads `size`, Modified
        // reads `modified`, and Type reads `symlink` then the path extension (facts never change
        // the path). A batch that touches none of these cannot move a row, so it skips the order
        // check and the sort entirely.
        let changes_sort_key = |row: &Entry, fact: &Entry| {
            row.directory != fact.directory
                || match sort.column {
                    view::Column::Name => false,
                    view::Column::Size => row.size != fact.size,
                    view::Column::Modified => row.modified != fact.modified,
                    view::Column::Type => row.symlink != fact.symlink,
                }
        };
        for (index, fact) in facts {
            match self.entries.get_mut(index) {
                Some(row) if row.path == fact.path => {
                    applied = true;
                    if changes_sort_key(row, &fact) {
                        reordered.push(index);
                    }
                    name_changed |= row.name != fact.name;
                    *row = fact;
                }
                _ => { moved.insert(fact.path.clone(), fact); }
            }
        }
        if !moved.is_empty() {
            // Resolve moved rows through the path index (one build at most) instead of scanning
            // every entry: paths and positions are unchanged by facts, so the index stays valid.
            let resolved: Vec<(usize, Entry)> = moved.into_iter()
                .filter_map(|(path, fact)| self.entry_row_of(&path).map(|row| (row, fact)))
                .collect();
            for (index, fact) in resolved {
                if let Some(row) = self.entries.get_mut(index) {
                    applied = true;
                    if changes_sort_key(row, &fact) {
                        reordered.push(index);
                    }
                    name_changed |= row.name != fact.name;
                    *row = fact;
                }
            }
        }
        if applied {
            self.revision+=1;
            // Facts keep every path and row position and only touch the fields the match index does
            // not read (it tests `name`), so the index stays valid unless a name actually changed.
            if name_changed { self.structure_epoch+=1; }
        }
        // A changed sort key only needs a re-sort when the listing actually left its order. Rows were
        // rewritten in place, so on a listing already flagged sorted only the pairs on either side of a
        // rewritten row can have changed: check those, not the whole listing (a 100k-row folder would
        // otherwise pay one full pass per fill batch). An unflagged listing gets the full check.
        if reordered.is_empty() {
            return false;
        }
        let out_of_order = if self.sorted {
            reordered.iter().any(|&index| {
                let pair_ok = |left: usize| match (self.entries.get(left), self.entries.get(left + 1)) {
                    (Some(a), Some(b)) => view::column_order(a, b, sort) != std::cmp::Ordering::Greater,
                    _ => true,
                };
                (index == 0 || pair_ok(index - 1)) && pair_ok(index)
            })
        } else {
            !view::is_sorted_by(&self.entries, sort)
        };
        if out_of_order {
            self.sorted=false;
            return true;
        }
        false
    }
    /// Empties the listing. The indexes are dropped too: the epoch bump already marks them stale, and
    /// every reader rebuilds a stale index before use, so this only frees the old listing's copies sooner.
    pub fn clear_entries(&mut self) { self.entries.clear(); *self.path_index.get_mut()=None; *self.filter_cache.get_mut()=None; self.sorted=true; self.partial=false; self.revision+=1; self.structure_epoch+=1; }
    /// Frees the listing of a hidden tab (capacity included). Path, selection and scroll are kept.
    /// The path and filter indexes go too: each holds a copy of every path or a row list for the
    /// listing just freed, and both rebuild on the next lookup.
    pub fn release_entries(&mut self) { self.entries=Vec::new(); *self.path_index.get_mut()=None; *self.filter_cache.get_mut()=None; self.sorted=true; self.revision+=1; self.structure_epoch+=1; }
    /// Applies a complete, already sorted listing onto the rows a tab already shows. Rows are matched
    /// by path (their stable id), so the common watcher event — nothing changed — keeps every `Entry`,
    /// the revision and the projection caches keyed on it (row labels, thumbnail pass). Only added,
    /// removed or changed rows shift. `sort` is the display order both listings share; when either
    /// list is not in that order the listing is replaced instead of merged. Selection is reconciled
    /// against the new rows. Returns true when any row changed or was added or removed.
    pub fn apply_refresh(&mut self, items: Vec<Entry>, sort: view::ColumnSort) -> bool {
        // `self.sorted` is only a conservative flag (set_entries/extend_entries clear it even when the
        // rows are already ordered), so a cleared flag still checks the actual order before replacing.
        let equal=items==self.entries;
        let changed=if (!equal && !self.sorted && !view::is_sorted_by(&self.entries,sort))
            || !view::is_sorted_by(&items,sort) {
            self.set_entries(items);
            true
        } else {
            // Identical rows need no merge: it would keep every one of them.
            let changed=!equal && merge_refresh(&mut self.entries,items,sort);
            if changed { self.revision+=1; self.structure_epoch+=1; }
            changed
        };
        self.reconcile_selection();
        changed
    }
    /// Starts a remote listing: a fresh load empties the rows, a live refresh keeps them on screen until
    /// `finish_staged` applies the complete listing. Staged rows of an older listing are always dropped.
    pub fn begin_remote_listing(&mut self) {
        self.staged.clear();
        if self.streaming { self.clear_entries(); }
    }
    /// Stages a streamed chunk of a live refresh; the rows on screen stay as they are.
    pub fn stage_entries(&mut self, items: Vec<Entry>) { self.staged.extend(items); }
    /// Ends a remote listing. A complete live refresh is merged into the rows on screen; a failed one drops
    /// its staged rows so the rows already shown stay. A fresh load has nothing staged and is left alone.
    pub fn finish_staged(&mut self, sort: view::ColumnSort, complete: bool) {
        let items = std::mem::take(&mut self.staged);
        if complete && !self.streaming { self.apply_refresh(items, sort); }
    }
    /// Drops selected and anchor paths that the listing no longer contains.
    fn reconcile_selection(&mut self) {
        // Resolve each selected path through the maintained path index: one O(1) lookup per path
        // once the index covers the listing, instead of rebuilding a path set over every entry.
        // The index is keyed on the structure epoch, and every caller runs after the current
        // structure is installed: apply_refresh after its merge or replacement, band_cancel after
        // the drag, and the streaming apply_listing after set_entries. A non-append mutation bumps
        // the epoch, so the index rebuilds on first lookup there; appends only extend it.
        if !self.selected_paths.is_empty() {
            let mut stale: Vec<PathBuf> = Vec::new();
            for path in &self.selected_paths {
                // Only a direct child can be proven gone: a recursive-search hit lives outside the
                // listed folder, so its absence from `entries` says nothing and a refresh must keep it.
                if path.parent() == Some(self.path()) && self.entry_row_of(path).is_none() { stale.push(path.clone()); }
            }
            for path in stale { self.selected_paths.remove(&path); }
        }
        self.settle_focus();
    }
    /// Keeps focus and anchor on a selected row: the lowest selected path when the focus left the selection.
    fn settle_focus(&mut self) {
        if !self.selected.as_ref().is_some_and(|path|self.selected_paths.contains(path)) {
            self.selected=self.selected_paths.iter().min().cloned();
        }
        if !self.anchor.as_ref().is_some_and(|path|self.selected_paths.contains(path)) {self.anchor=self.selected.clone();}
    }
    /// Drops selected paths that the visible rows no longer show (a search hit that left the results, or
    /// a folder row hidden by search results), then re-derives focus and anchor.
    fn prune_hidden_selection(&mut self) {
        if self.selected_paths.is_empty() { return; }
        let hidden: Vec<PathBuf> = match self.search_rows.as_deref() {
            Some(rows) => {
                let shown: HashSet<&Path> = rows.iter().map(|entry| entry.path.as_path()).collect();
                self.selected_paths.iter().filter(|path| !shown.contains(path.as_path())).cloned().collect()
            }
            None => self.selected_paths.iter().filter(|path| self.entry_row_of(path.as_path()).is_none()).cloned().collect(),
        };
        if hidden.is_empty() { return; }
        for path in &hidden { self.selected_paths.remove(path); }
        self.settle_focus();
    }
    /// Search results shown in place of the folder listing, or `None` for the folder.
    #[must_use] pub fn search_rows(&self) -> Option<&[Entry]> { self.search_rows.as_deref() }
    /// Shows `rows` as the visible rows, or the folder again with `None`. Selected paths the new rows no
    /// longer show are dropped, so a hidden row can never stay selected for a file operation.
    pub fn set_search_rows(&mut self, rows: Option<Vec<Entry>>) {
        if rows.is_none() && self.search_rows.is_none() { return; }
        self.search_rows = rows;
        // The visible rows changed: projection caches and an active rubber band must see a new revision.
        self.revision += 1;
        self.prune_hidden_selection();
    }
    /// Edits the shown search results in place (streamed hits, a final sort). `None` when no search is shown.
    /// Selection is pruned only when the edit removed rows, so streamed appends cost no selection pass.
    pub fn edit_search_rows<R>(&mut self, edit: impl FnOnce(&mut Vec<Entry>) -> R) -> Option<R> {
        let rows = self.search_rows.as_mut()?;
        let before = rows.len();
        let result = edit(rows);
        self.revision += 1;
        if self.search_rows.as_ref().is_some_and(|rows| rows.len() < before) {
            self.prune_hidden_selection();
        }
        Some(result)
    }
    pub fn path(&self) -> &Path { &self.history[self.cursor] }
    /// Listing generation. Projection caches that key on the entry set (thumbnail pass) compare it.
    #[must_use] pub fn revision(&self) -> u64 { self.revision }
    /// Replace a vanished current directory without retaining it in history.
    pub fn replace_current(&mut self, path: PathBuf) { self.history[self.cursor]=path; self.reset(); }
    pub fn visit(&mut self, path: PathBuf) {
        // Re-entering the current folder is a reload, not a step: it must neither drain the bounded
        // history of every real folder behind it nor drop the forward steps a Back left reachable.
        if self.history[self.cursor] == path { self.reset(); return; }
        self.history.truncate(self.cursor + 1);
        self.history.push(path); self.cursor += 1;
        // Drop the oldest steps past the bound. The cursor follows the current path, so back and
        // forward still cover every retained step and the path shown to the user never changes.
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
            self.cursor -= excess;
        }
        self.reset();
    }
    pub fn back(&mut self) -> bool { if self.cursor == 0 { return false; } self.cursor -= 1; self.reset(); true }
    pub fn forward(&mut self) -> bool { if self.cursor + 1 >= self.history.len() { return false; } self.cursor += 1; self.reset(); true }
    pub fn up(&mut self) -> bool {
        if let Some(url)=remote::url_of(self.path()) {
            return match url.parent() { Some(parent) if remote::to_path(&parent)!=self.path() => { self.visit(remote::to_path(&parent)); true }, _ => false };
        }
        if let Some(p)=self.path().parent().map(Path::to_path_buf) && p != self.path() { self.visit(p); return true; } false }
    pub fn can_back(&self) -> bool { self.cursor > 0 }
    pub fn can_forward(&self) -> bool { self.cursor + 1 < self.history.len() }
    fn reset(&mut self) { self.clear_entries(); self.staged.clear(); self.selected_paths.clear(); self.selected=None; self.anchor=None; self.scroll=0; self.search.clear(); self.loading=true; self.streaming=true; self.band=None; }
    /// Filter once per request, retaining at most the currently rendered page.
    /// Avoid allocating a Vec of every match on each UI projection.
    pub fn select_one(&mut self, path: PathBuf) {
        self.selected_paths.clear();
        self.selected_paths.insert(path.clone());
        self.selected=Some(path.clone());
        self.anchor=Some(path);
    }
    /// Toggle an entry without discarding the current selection.
    pub fn toggle_selection(&mut self, path: PathBuf) {
        if !self.selected_paths.insert(path.clone()) {
            self.selected_paths.remove(&path);
        }
        self.selected=self.selected_paths.contains(&path).then_some(path.clone())
            .or_else(||self.selected_paths.iter().min().cloned());
        self.anchor=self.selected.clone();
    }
    /// Extend a contiguous selection in the filtered/sorted display order.
    pub fn select_range_to(&mut self, target: PathBuf) {
        self.select_range_to_with_mode(target, false);
    }
    /// Shift replaces the selection; Ctrl+Shift unions the range with it.
    /// The anchor stays at the original click, including after repeated range updates.
    pub fn select_range_to_with_mode(&mut self, target: PathBuf, additive: bool) {
        let Some(target_index)=self.visible_index_of(&target) else {return};
        let Some(start)=self.anchor.as_deref().and_then(|p|self.visible_index_of(p)) else {
            if additive {self.toggle_selection(target);} else {self.select_one(target);}
            return;
        };
        // Read the range from the cached match index: filtering the listing from its start on
        // every shift-click walked every row above the anchor. Without a query the rows are the
        // entries themselves, so the range is one slice with no index build.
        let (lo,hi)=(start.min(target_index),start.max(target_index));
        let range=if let Some(rows)=&self.search_rows {
            rows.get(lo..=hi).unwrap_or_default().iter().map(|entry|entry.path.clone()).collect::<Vec<_>>()
        } else if self.search.is_empty() {
            self.entries.get(lo..=hi).unwrap_or_default().iter().map(|entry|entry.path.clone()).collect::<Vec<_>>()
        } else {
            self.with_matches(|rows| rows.get(lo..=hi).unwrap_or_default().iter()
                .filter_map(|&row|self.entries.get(row)).map(|entry|entry.path.clone()).collect::<Vec<_>>())
        };
        if !additive {self.selected_paths.clear();}
        self.selected_paths.extend(range);
        self.selected=Some(target);
    }
    pub fn select_all_filtered(&mut self) {
        // Every visible row (`visible` reads the search results while they show, else the cached match index).
        let all:Vec<PathBuf>=self.visible().map(|entry|entry.path.clone()).collect();
        // Focus lands on the first visible row, which is the first of `all`.
        self.selected=all.first().cloned();
        self.anchor=self.selected.clone();
        self.selected_paths=all.into_iter().collect();
    }
    /// Invert selection among the current filtered rows, preserving selections outside the filter.
    pub fn invert_selection_filtered(&mut self) {
        if self.search_rows.is_none() && self.search.is_empty() {
            // Remove first: a path is only cloned when it joins the selection.
            for entry in &self.entries {
                if !self.selected_paths.remove(&entry.path) {
                    self.selected_paths.insert(entry.path.clone());
                }
            }
        } else {
            let paths:Vec<PathBuf>=self.visible().map(|entry|entry.path.clone()).collect();
            for path in paths {
                if !self.selected_paths.remove(&path) {
                    self.selected_paths.insert(path);
                }
            }
        }
        // Focus lands on the first visible selected row; the `let` ends the iterator's borrow before the writes.
        let focus:Option<PathBuf>=self.visible().find(|entry|self.selected_paths.contains(&entry.path))
            .map(|entry|entry.path.clone())
            .or_else(||self.selected_paths.iter().min().cloned());
        self.selected=focus.clone();
        self.anchor=focus;
    }
    /// Adds every visible row whose name matches `pattern` (`*` and `?`, case-insensitive) to the selection.
    /// Hidden rows keep their state. Focus stays put unless nothing was focused, then it moves to the first
    /// match. Returns how many rows matched.
    pub fn select_matching_filtered(&mut self, pattern: &str) -> usize {
        let folded = view::fold_wildcard(pattern);
        let matched:Vec<PathBuf>=self.visible()
            .filter(|entry| view::wildcard_matches(&folded, &entry.name))
            .map(|entry| entry.path.clone())
            .collect();
        if matched.is_empty() { return 0; }
        if self.selected.is_none() {
            self.selected=matched.first().cloned();
            self.anchor=self.selected.clone();
        }
        let count=matched.len();
        self.selected_paths.extend(matched);
        count
    }
    pub fn ordered_selection(&self) -> Vec<PathBuf> {
        // Never depend on HashSet iteration order for transfer job ordering.
        let mut paths=self.selected_paths.iter().cloned().collect::<Vec<_>>();
        // The set holds no duplicates, so an unstable sort gives the same order with no merge buffer.
        sort_paths(&mut paths);paths
    }
    pub fn clear_selection(&mut self) { self.selected_paths.clear();self.selected=None;self.anchor=None; }
    /// Select the window rows `from_row..=to_row` (slots relative to the scroll offset).
    pub fn select_vertical_band(&mut self, from_row: usize, to_row: usize, rows: usize) {
        let start=self.window_start(rows);
        let window_len=rows.min(self.filtered_count().saturating_sub(start));
        // Clamp the slot span once and fetch exactly those rows; enumerating the whole window only
        // to drop every row outside the band does work proportional to the viewport for a band
        // that is usually a few rows.
        let paths=marquee::clamp_span(Some((from_row,to_row)),window_len)
            .map_or_else(Vec::new,|span|marquee::visible_paths(self,start,span));
        self.selected=paths.first().cloned();
        self.anchor=self.selected.clone();
        self.selected_paths=paths.into_iter().collect();
    }
    /// Path of the filtered row at position `index`, if there is one.
    fn visible_path_at(&self, index: usize) -> Option<PathBuf> {
        self.visible_slice(index, 1).first().map(|entry| entry.path.clone())
    }
    /// Freezes the base of a rubber-band drag at press. A plain press (`additive` false) replaces the
    /// selection, as the release always has, so its base is empty and the selection clears now.
    /// `additive` keeps the current selection as the base instead; a Ctrl/Shift modified press uses
    /// it, mirroring the desktop's `blank_press_clears` contract.
    pub fn band_begin(&mut self, additive: bool) {
        let pre = self.selected_paths.clone();
        let base = if additive { pre.clone() } else { self.clear_selection(); HashSet::new() };
        self.band = Some(BandDrag { base, pre, applied: None, additive });
    }

    /// Whether the drag in progress is additive (a Ctrl/Shift modified press). A modified press that
    /// never moved keeps the selection instead of clearing it on release.
    #[must_use] pub fn band_additive(&self) -> bool {
        self.band.as_ref().is_some_and(|drag| drag.additive)
    }
    /// Applies the drag's window band (inclusive slots from the scroll offset; `None` for a click)
    /// on top of the base. While the basis holds (same scroll, query, listing and selection size as
    /// the last write) only rows in the symmetric difference with the last band are toggled. Otherwise
    /// the window is rewritten from the base. Returns true when the applied rows changed.
    pub fn band_update(&mut self, desired: Option<(usize, usize)>, rows: usize) -> bool {
        let mut drag = self.band.take().unwrap_or_else(|| BandDrag { base: HashSet::new(), pre: HashSet::new(), applied: None, additive: false });
        let start = self.window_start(rows);
        // Window length by arithmetic: the filtered rows from `start`, capped at the viewport.
        // Reading `visible_slice(start, rows).len()` would skip over every row above the window on
        // each pointer motion.
        let window_len = rows.min(self.filtered_count().saturating_sub(start));
        let wanted = marquee::clamp_span(desired, window_len);
        let valid = drag.applied.as_ref().is_some_and(|a| {
            a.scroll == start && a.revision == self.revision && a.search == self.search && a.selected_len == self.selected_paths.len()
        });
        let previous = drag.applied.as_ref().and_then(|a| a.rows);
        // Same rows on a valid basis: no row flips, and the recorded basis already matches the live state.
        // Returning here skips the per-motion `BandApplied` rebuild and search-string clone.
        if valid && previous == wanted {
            self.band = Some(drag);
            return false;
        }
        // Reaching this point always means the applied rows changed: the unchanged case returned
        // above.
        if valid {
            // One window slice per changed range: each row of a range is fetched by index
            // arithmetic, never by walking the listing for every band row.
            let diff = marquee::span_diff(previous, wanted);
            for span in diff.leave.into_iter().flatten() {
                for path in marquee::visible_paths(self, start, span) {
                    if !drag.base.contains(&path) { self.selected_paths.remove(&path); }
                }
            }
            for span in diff.enter.into_iter().flatten() {
                let paths = marquee::visible_paths(self, start, span);
                self.selected_paths.extend(paths);
            }
            // The basis holds: record the moved rows and the selection size in place instead of
            // rebuilding `BandApplied` (and cloning the query) on every pointer motion.
            if let Some(applied) = drag.applied.as_mut() {
                applied.rows = wanted;
                applied.selected_len = self.selected_paths.len();
            }
        } else {
            // The basis moved (scroll, query, listing or outside selection): rewrite the band from
            // the base, fetching only the band range instead of the whole window.
            // `clone_from` reuses the live set's allocation instead of building a second set.
            self.selected_paths.clone_from(&drag.base);
            if let Some(span) = wanted {
                let paths = marquee::visible_paths(self, start, span);
                self.selected_paths.extend(paths);
            }
            drag.applied = Some(BandApplied { rows: wanted, scroll: start, search: self.search.clone(), revision: self.revision, selected_len: self.selected_paths.len() });
        }
        self.band_epoch += 1;
        self.band = Some(drag);
        true
    }
    /// Right-click ends the drag without a commit: the base selection comes back.
    pub fn band_cancel(&mut self) {
        let Some(drag) = self.band.take() else { return };
        self.selected_paths = drag.pre;
        self.reconcile_selection();
    }
    /// Release commits the drag. A click under 5px (`desired` None) clears the selection. Otherwise the
    /// final band is applied, and its first row becomes the selection and the anchor. A band that
    /// ends past the last window row selects nothing there, so the focus falls back to the rows the
    /// drag kept (an additive base) or to no row at all; it never names a row outside the band.
    pub fn band_release(&mut self, desired: Option<(usize, usize)>, rows: usize) {
        if desired.is_none() {
            self.band = None;
            self.clear_selection();
            return;
        }
        self.band_update(desired, rows);
        self.band = None;
        let start = self.window_start(rows);
        let window_len = rows.min(self.filtered_count().saturating_sub(start));
        let first = marquee::clamp_span(desired, window_len)
            .and_then(|(lo, _)| self.visible_path_at(start + lo));
        let kept = self.selected.clone().filter(|path| self.selected_paths.contains(path))
            .or_else(|| self.selected_paths.iter().min().cloned());
        let focus = first.or(kept);
        self.selected = focus.clone();
        self.anchor = focus;
    }
    /// Entries that pass the search filter, in list order. With a query the rows come from the
    /// cached match index (`with_matches`), so consuming this never re-tests the listing.
    pub fn visible(&self) -> impl Iterator<Item=&Entry> + '_ {
        if let Some(rows)=&self.search_rows { return VisibleRows::All(rows.iter()); }
        // No query (the normal case): every entry is a row, so read the listing directly without
        // building an index that would cost O(listing) while a large folder is still streaming in.
        if self.search.is_empty() { return VisibleRows::All(self.entries.iter()); }
        VisibleRows::Matches(self.with_matches(|rows|rows.iter().filter_map(|&row|self.entries.get(row)).collect::<Vec<_>>()).into_iter())
    }
    /// Filtered rows starting at the scroll offset, at most `rows` of them.
    pub fn visible_window(&self, rows: usize) -> Vec<&Entry> {
        self.visible_slice(self.window_start(rows), rows)
    }
    /// Filtered rows from filtered position `start`, at most `take` of them. With a query the
    /// position is read from the cached match index, so a scroll never re-tests the rows above it.
    pub fn visible_slice(&self, start: usize, take: usize) -> Vec<&Entry> {
        if let Some(rows)=&self.search_rows { return rows.get(start..).unwrap_or_default().iter().take(take).collect(); }
        // No active query (the normal case): slice the listing directly.
        if self.search.is_empty() {
            return self.entries.get(start..).unwrap_or_default().iter().take(take).collect();
        }
        self.with_matches(|rows| {
            rows.iter().skip(start).take(take).filter_map(|&row| self.entries.get(row)).collect()
        })
    }
    /// Scroll offset clamped to the filtered list, so a shorter list never shows blank space.
    pub fn window_start(&self, rows: usize) -> usize {
        self.scroll.min(self.filtered_count().saturating_sub(rows))
    }
    /// Move the window by whole rows; the offset stays within the list.
    pub fn scroll_by(&mut self, delta: isize, rows: usize) {
        let max=self.filtered_count().saturating_sub(rows) as isize;
        self.scroll=(self.window_start(rows) as isize + delta).clamp(0,max) as usize;
    }
    /// Scroll the minimum amount that keeps filtered row `index` inside the window. `rows >= 1`.
    pub fn reveal(&mut self, index: usize, rows: usize) {
        let start=self.window_start(rows);
        self.scroll=if index<start {index} else if index-start>=rows {index.saturating_add(1).saturating_sub(rows)} else {start};
    }
    pub fn visible_nth(&self, index:usize) -> Option<&Entry> {
        if let Some(rows)=&self.search_rows { return rows.get(index); }
        // Without a query every row is visible, so the nth filtered row is the nth entry.
        if self.search.is_empty() {return self.entries.get(index);}
        let row=self.with_matches(|rows|rows.get(index).copied())?;
        self.entries.get(row)
    }
    /// Typeahead over the filtered listing: index of the first visible row, starting at `from` and
    /// wrapping, whose name starts with `prefix` case-insensitively. Walks the cached match index in
    /// place, so a keystroke never re-tests the listing and never collects its rows into a `Vec`
    /// (one pointer per match, ~800 KB on a 100k-row folder).
    #[must_use] pub fn typeahead_match(&self,prefix:&str,from:usize) -> Option<usize> {
        if let Some(rows)=&self.search_rows { return crate::view::typeahead_match_entries(rows,prefix,from); }
        if self.search.is_empty() {
            return crate::view::typeahead_match_entries(&self.entries,prefix,from);
        }
        self.with_matches(|rows| {
            crate::view::typeahead_match_iter(
                rows.iter().filter_map(|&row| self.entries.get(row)).map(|entry|entry.name.as_str()),
                rows.len(),
                prefix,
                from,
            )
        })
    }
    /// Position of `path` among the filtered rows: one path lookup, then a binary search of the
    /// cached match index (ascending by construction), so a keystroke never walks the listing.
    pub fn visible_index_of(&self, path:&Path) -> Option<usize> {
        if let Some(rows)=&self.search_rows { return rows.iter().position(|entry| entry.path.as_path()==path); }
        let row=self.entry_row_of(path)?;
        if self.search.is_empty() {return Some(row);}
        self.with_matches(|rows|rows.binary_search(&row).ok())
    }
    /// The listed row at `path`, if any. Reads the path index, never the whole listing.
    /// The row at `path` among the visible rows: a shown search result, else the listed folder row.
    pub fn entry_for_path(&self, path:&Path) -> Option<&Entry> {
        if let Some(rows)=&self.search_rows { return rows.iter().find(|entry| entry.path.as_path()==path); }
        self.entries.get(self.entry_row_of(path)?)
    }
    fn entry_row_of(&self, path:&Path) -> Option<usize> {
        let mut slot=self.path_index.borrow_mut();
        let reusable=slot.as_ref().is_some_and(|index|
            index.epoch==self.structure_epoch&&index.scanned<=self.entries.len());
        if !reusable {
            let mut rows=HashMap::with_capacity(self.entries.len());
            for (row,entry) in self.entries.iter().enumerate() {
                rows.entry(path_key(&entry.path).into_owned()).or_insert(row);
            }
            *slot=Some(PathIndex{epoch:self.structure_epoch,scanned:self.entries.len(),rows});
        } else if let Some(index)=slot.as_mut() {
            for (row,entry) in self.entries.iter().enumerate().skip(index.scanned) {
                index.rows.entry(path_key(&entry.path).into_owned()).or_insert(row);
            }
            index.scanned=self.entries.len();
        }
        slot.as_ref().and_then(|index|index.rows.get(&*path_key(path)).copied())
    }
    pub fn filtered_count(&self) -> usize {
        if let Some(rows)=&self.search_rows { return rows.len(); }
        // No query: every entry is a row, which keeps the count O(1) while a 100k-row listing is
        // still streaming in (each batch appends) and on every full projection.
        if self.search.is_empty() {return self.entries.len();}
        self.with_matches(<[usize]>::len)
    }
    /// Runs `f` over the filtered row indexes for the current structure epoch and query. A query
    /// change or any non-append mutation rebuilds the index; appends only test the new suffix, so
    /// streaming a listing under an active query costs O(chunk) per chunk instead of O(listing).
    fn with_matches<R>(&self, f: impl FnOnce(&[usize]) -> R) -> R {
        let mut slot=self.filter_cache.borrow_mut();
        let reusable=slot.as_ref().is_some_and(|index|
            index.epoch==self.structure_epoch&&index.query==self.search
                &&index.scanned<=self.entries.len());
        if !reusable {
            let rows=self.entries.iter().enumerate()
                .filter(|(_,entry)|entry_matches(entry,&self.search)).map(|(row,_)|row).collect();
            *slot=Some(FilterIndex{epoch:self.structure_epoch,query:self.search.clone(),scanned:self.entries.len(),rows});
        } else if let Some(index)=slot.as_mut() {
            for (row,entry) in self.entries.iter().enumerate().skip(index.scanned) {
                if entry_matches(entry,&self.search) { index.rows.push(row); }
            }
            index.scanned=self.entries.len();
        }
        match slot.as_ref() {
            Some(index)=>f(&index.rows),
            None=>f(&[]),
        }
    }
    /// Sorts the listing in the shared display order. Row positions move, so the revision is bumped
    /// and every cached index (filter and path) is rebuilt on its next use.
    pub fn sort_entries(&mut self, sort: view::ColumnSort) {
        view::sort_entries(&mut self.entries, sort);
        self.sorted=true;
        self.revision+=1;
        self.structure_epoch+=1;
    }
}


/// Merge-joins a sorted listing into the sorted rows on screen, matching by path. Unchanged rows keep
/// their `Entry` (and its allocations); added rows are moved in, removed rows skipped. Both lists are
/// in the same total display order, so this is one linear pass with no per-path map.
fn merge_refresh(rows: &mut Vec<Entry>, items: Vec<Entry>, sort: view::ColumnSort) -> bool {
    let mut changed = rows.len() != items.len();
    let old = std::mem::take(rows);
    let mut merged = Vec::with_capacity(items.len().max(old.len()));
    let mut old = old.into_iter().peekable();
    let mut new = items.into_iter().peekable();
    loop {
        // Matching on the peeked rows keeps this free of panics: a row is only compared while both
        // sides still have one.
        let order = match (old.peek(), new.peek()) {
            (None, None) => break,
            (Some(_), None) => {
                changed = true;
                old.next();
                continue;
            }
            (None, Some(_)) => {
                changed = true;
                merged.extend(new);
                break;
            }
            (Some(previous), Some(next)) => view::column_order(previous, next, sort),
        };
        match order {
            std::cmp::Ordering::Less => {
                changed = true;
                old.next();
            }
            std::cmp::Ordering::Greater => {
                changed = true;
                merged.extend(new.next());
            }
            std::cmp::Ordering::Equal => {
                if let (Some(previous), Some(next)) = (old.next(), new.next()) {
                    if previous == next {
                        merged.push(previous);
                    } else {
                        changed = true;
                        merged.push(next);
                    }
                }
            }
        }
    }
    *rows = merged;
    changed
}

#[derive(Debug)]
pub struct Explorer {
    pub tabs: Vec<Tab>, pub active: usize, pub generation: u64,
    pub hidden: bool, pub status: String, pub clipboard: Option<(Vec<PathBuf>, bool)>,
    pub preview: preview::PreviewState,
    /// Paths of closed tabs, oldest first, for Ctrl+Shift+T.
    closed: Vec<PathBuf>,
    /// Activation counter that stamps `Tab::used`, so the least recently used listing is released first.
    clock: u64,
}
/// Rows kept in the listings of inactive tabs, summed over all of them. Above it the least recently used go.
const INACTIVE_ROW_BUDGET: usize = 20_000;
/// Closed-tab paths kept for reopening; the oldest is dropped first.
const CLOSED_TAB_LIMIT: usize = 10;
impl Explorer {
    #[must_use] pub fn new(path: PathBuf) -> Self { Self { tabs: vec![Tab::new(path)], active:0, generation:1, hidden:false, status:"Loading…".into(), clipboard:None, preview:preview::PreviewState::default(), closed:Vec::new(), clock:0 } }
    #[must_use] pub fn tab(&self) -> &Tab { &self.tabs[self.active] }
    pub fn tab_mut(&mut self) -> &mut Tab { &mut self.tabs[self.active] }
    /// Activates `index`. The tab left behind keeps its listing while the row budget allows, so switching
    /// back paints its rows at once and the caller's rescan merges the fresh listing into them. Its path,
    /// scroll and selection stay; its search results do not (they belong to the tab that ran them).
    pub fn switch_tab(&mut self, index:usize) -> bool {
        if index>=self.tabs.len() { return false; }
        if index==self.active { return true; }
        self.tabs[self.active].set_search_rows(None);
        self.active=index;
        self.clock+=1;
        self.tabs[index].activate(self.clock);
        self.trim_inactive_listings();
        true
    }
    /// Releases the listings of the least recently used inactive tabs until their rows fit `INACTIVE_ROW_BUDGET`.
    fn trim_inactive_listings(&mut self) {
        let active=self.active;
        let mut held:usize=self.tabs.iter().enumerate()
            .filter(|(i,_)| *i!=active)
            .map(|(_,t)| t.entries.len())
            .sum();
        while held>INACTIVE_ROW_BUDGET {
            let Some(victim)=self.tabs.iter().enumerate()
                .filter(|(i,t)| *i!=active && !t.entries.is_empty())
                .min_by_key(|(_,t)| t.used)
                .map(|(i,_)| i) else { break; };
            held-=self.tabs[victim].entries.len();
            self.tabs[victim].release_entries();
        }
    }
    /// Closes the active tab and remembers its path for `reopen_closed`. Returns `false` (and keeps the last tab) when it is the only one.
    pub fn close_tab(&mut self) -> bool {
        if self.tabs.len() > 1 {
            let closed=self.tabs.remove(self.active);
            self.closed.push(closed.path().to_path_buf());
            if self.closed.len()>CLOSED_TAB_LIMIT { self.closed.remove(0); }
            self.active = self.active.min(self.tabs.len() - 1);
            self.clock+=1;
            self.tabs[self.active].activate(self.clock);
            true
        } else {
            false
        }
    }
    /// Reopens the most recently closed tab as the active tab. Returns `false` when no closed tab is left.
    pub fn reopen_closed(&mut self) -> bool {
        let Some(path)=self.closed.pop() else { return false; };
        self.new_tab_at(path);
        true
    }
    pub fn new_tab(&mut self) { let path=self.tab().path().to_path_buf(); self.new_tab_at(path); }
    pub fn new_tab_at(&mut self,path:PathBuf) {
        self.tabs[self.active].set_search_rows(None);
        self.clock+=1;
        let mut tab=Tab::new(path);
        tab.used=self.clock;
        self.tabs.push(tab);
        self.active=self.tabs.len()-1;
        self.generation+=1;
        self.trim_inactive_listings();
    }
    pub fn next_generation(&mut self) -> u64 { self.begin_listing(true) }
    /// Bumps the generation for a live refresh: the rows stay on screen and the worker sends one
    /// complete listing to merge, instead of batches the UI would clear and repaint.
    pub fn refresh_generation(&mut self) -> u64 { self.begin_listing(false) }
    fn begin_listing(&mut self, stream:bool) -> u64 {
        self.generation+=1;
        let tab=self.tab_mut();
        tab.loading=true;
        tab.streaming=stream;
        self.generation
    }
    /// Appends one streamed remote chunk when the listing is still the current one.
    pub fn append_listing(&mut self, generation:u64, dir:&Path, items:Vec<Entry>) -> bool {
        if generation!=self.generation || self.tab().path()!=dir || !self.tab().loading { return false; }
        let tab=self.tab_mut();
        if tab.streaming { tab.extend_entries(items); } else { tab.stage_entries(items); }
        true
    }
    /// Adds one sorted batch of a local listing that is still loading. Refresh batches (a live refresh
    /// never streams) and stale generations are ignored; `first` restarts the rows of a fresh load.
    pub fn append_scan(&mut self, generation:u64, dir:&Path, first:bool, items:Vec<Entry>) -> bool {
        if generation!=self.generation || self.tab().path()!=dir || !self.tab().loading || !self.tab().streaming { return false; }
        let tab=self.tab_mut();
        if first { tab.clear_entries(); }
        tab.extend_entries(items);
        true
    }
    /// Installs a worker's fill batch for the current local listing; stale generations are dropped.
    pub fn apply_facts(&mut self, generation:u64, dir:&Path, facts:Vec<(usize,Entry)>, sort:view::ColumnSort) -> bool {
        if generation!=self.generation || self.tab().path()!=dir { return false; }
        // Only a batch that both touched the active sort key and left the listing out of order
        // asks for the full sort; a name/type batch that changes nothing relevant returns false.
        let needs_sort = self.tab_mut().apply_facts_for_sort(facts, sort);
        if needs_sort {
            self.tab_mut().sort_entries(sort);
        }
        true
    }
    /// Ends a streamed remote listing; false when the listing is stale. `complete` is false for a failed listing.
    pub fn finish_listing(&mut self, generation:u64, dir:&Path, sort:view::ColumnSort, complete:bool) -> bool {
        if generation!=self.generation || self.tab().path()!=dir { return false; }
        let tab=self.tab_mut();
        tab.loading=false;
        tab.finish_staged(sort,complete);
        self.status.clear();
        true
    }
    pub fn apply_listing(&mut self, generation:u64, dir:&Path, listing:io::Result<Vec<Entry>>, sort:view::ColumnSort) -> bool {
        if generation!=self.generation || self.tab().path()!=dir { return false; }
        match listing {
            Ok(items) => {
                // The status strip shows the count itself (view::items_text), so the message stays free for results.
                self.status.clear();
                let tab=self.tab_mut();
                if tab.streaming {
                    // A fresh load already shows the streamed batches: install the complete listing.
                    tab.set_entries(items);
                    tab.reconcile_selection();
                } else {
                    // A live refresh: merge the complete sorted listing into the rows on screen.
                    tab.apply_refresh(items,sort);
                }
            }
            Err(e) => self.status=format!("Cannot read directory: {e}"),
        }
        self.tab_mut().loading=false;
        true
    }
}
/// Sidebar section a place belongs to. Sections render in declaration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PlaceGroup { Places, Devices, Network, Pinned }

impl PlaceGroup {
    #[must_use] pub fn heading(self) -> &'static str {
        match self { Self::Places => "Places", Self::Devices => "Devices", Self::Network => "Network", Self::Pinned => "Pinned Folders" }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub name:String,
    /// Empty for an unmounted device: activating it mounts the device instead of navigating.
    pub path:PathBuf,
    pub removable:bool,
    pub group:PlaceGroup,
    /// Line-icon family for the sidebar (`ui/explorer/icons/<icon>.svg`).
    pub icon:&'static str,
    /// Block device (`/dev/sdb1`) for removable media, mounted or not; drives udisks2 actions.
    pub device:Option<String>,
}
impl Place {
    #[must_use] pub fn mounted(&self)->bool {!self.path.as_os_str().is_empty()}
}

/// One sidebar row: a group heading, or an index into the places list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarRow { Heading(&'static str), Place(usize) }

/// Groups places into sidebar rows. A heading is emitted only for a non-empty group.
#[must_use]
pub fn sidebar_rows(places:&[Place]) -> Vec<SidebarRow> {
    let mut rows=Vec::with_capacity(places.len()+4);
    fill_sidebar_rows(&mut rows,places);
    rows
}
/// Fills `rows` with the group headings and places, keeping the vector's capacity. The projection
/// runs on every wake, so it reuses one buffer instead of allocating a result vector plus one index
/// vector per group each frame.
pub fn fill_sidebar_rows(rows:&mut Vec<SidebarRow>, places:&[Place]) {
    rows.clear();
    for group in [PlaceGroup::Places,PlaceGroup::Devices,PlaceGroup::Network,PlaceGroup::Pinned] {
        let mut heading=false;
        for (index,place) in places.iter().enumerate() {
            if place.group!=group {continue;}
            if !heading {rows.push(SidebarRow::Heading(group.heading()));heading=true;}
            rows.push(SidebarRow::Place(index));
        }
    }
}
/// The sidebar row at `slot`, computed in place: a click or a drag hit-test needs one row and
/// should not allocate the whole list.
#[must_use]
pub fn sidebar_row_at(places:&[Place], slot:usize)->Option<SidebarRow> {
    let mut row=0;
    for group in [PlaceGroup::Places,PlaceGroup::Devices,PlaceGroup::Network,PlaceGroup::Pinned] {
        let mut heading=false;
        for (index,place) in places.iter().enumerate() {
            if place.group!=group {continue;}
            if !heading {
                if row==slot {return Some(SidebarRow::Heading(group.heading()));}
                row+=1; heading=true;
            }
            if row==slot {return Some(SidebarRow::Place(index));}
            row+=1;
        }
    }
    None
}
/// The real home directory when `$HOME` is absolute, non-empty and an existing directory.
#[must_use]
pub fn home_dir_opt() -> Option<PathBuf> {
    // The home directory of a session does not change, so the `is_dir` probe runs once instead
    // of on every sidebar rebuild and path edit. A home that is currently absent (an unmounted
    // network home) is not cached, so a later call after the mount appears still resolves it.
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(home) = HOME.get() { return Some(home.clone()); }
    // Probed with the UI deadline: while the home is absent this runs on every sidebar rebuild, and a
    // stuck network home must not block the UI thread in `stat`.
    let home = flamewm_api::paths::home_dir().filter(|home|probe::is_dir(home))?;
    let _ = HOME.set(home.clone());
    Some(home)
}
#[must_use]
pub fn home_dir() -> PathBuf {
    // Navigation fallback only: callers that write or relativize paths must use
    // `home_dir_opt`, or the synthetic `/` joins `/.config` and labels every path `~`.
    home_dir_opt().unwrap_or_else(||PathBuf::from("/"))
}
/// True for the synthetic `/` from `home_dir` when no real home directory exists.
fn synthetic_home(home:&Path) -> bool {
    home==Path::new("/") && home_dir_opt().is_none()
}
/// XDG config root: absolute `$XDG_CONFIG_HOME`, else `~/.config` of a real home.
fn config_base(home:&Path) -> Option<PathBuf> {
    if let Some(value)=std::env::var_os("XDG_CONFIG_HOME").filter(|value|!value.is_empty()) {
        let path=PathBuf::from(value);
        if path.is_absolute() {return Some(path);}
    }
    if synthetic_home(home) {None} else {Some(home.join(".config"))}
}
/// One read of `user-dirs.dirs`; the sidebar resolves every user directory from the same text.
/// Bounded and non-blocking like every other config read: the first sidebar is built on the UI
/// thread, so a planted FIFO at the path must not park it and an oversized file is not read whole.
fn user_dirs_text(config:&Path) -> String {
    flamewm_api::safe_config::read_text(&config.join("user-dirs.dirs")).unwrap_or_default()
}
/// Resolves `name` in already-read `user-dirs.dirs` content. The key compare is allocation-free:
/// a per-line `format!` built a throwaway key for every directive on each sidebar rebuild.
fn user_dir_from(content:&str,name:&str,fallback:&str,home:&Path) -> PathBuf {
    for line in content.lines() {
        if let Some((key,val))=line.trim().split_once('=')
            && let Some(constant)=key.strip_prefix("XDG_").and_then(|k|k.strip_suffix("_DIR"))
            && constant==name {
                let v=val.trim().trim_matches('"');
                if v=="$HOME" {return home.to_path_buf();}
                if let Some(r)=v.strip_prefix("$HOME/") && !r.split('/').any(|p|p=="..") {return home.join(r);}
            }
    }
    home.join(fallback)
}
pub fn add_bookmark(path:&Path,home:&Path)->io::Result<()> {
    use std::fs::OpenOptions;
    use std::os::unix::ffi::OsStrExt;
    let base=config_base(home).ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"no home directory or absolute XDG_CONFIG_HOME"))?;
    let dest=base.join("gtk-3.0/bookmarks");
    let escaped=flamewm_api::uri::percent_encode_path(path.as_os_str().as_bytes());
    let uri=format!("file://{escaped}");
    // Bounded read: an oversized or unreadable bookmarks file is an error, never appended to blind.
    let current=match flamewm_api::safe_config::read_text(&dest) {
        Ok(text)=>text,
        Err(flamewm_api::safe_config::ReadFailure::NotFound)=>String::new(),
        Err(_)=>return Err(io::Error::new(io::ErrorKind::InvalidData,"bookmarks file is unreadable, not UTF-8 or too large")),
    };
    if current.lines().any(|line|line.split_whitespace().next()==Some(uri.as_str())) {return Ok(());}
    fs::create_dir_all(dest.parent().unwrap_or(home))?;
    // A bookmarks file without a trailing newline must not have the new URI glued onto its last line.
    let sep=if current.is_empty()||current.ends_with('\n') {""} else {"\n"};
    let mut file=OpenOptions::new().append(true).create(true).open(dest)?;
    writeln!(file,"{sep}{uri}")
}
/// Parses a `file://` URI into a path, byte-preserving (non-UTF-8 escapes survive).
fn unescape_uri(raw:&str)->Option<PathBuf>{
    use std::os::unix::ffi::OsStringExt;
    let raw=raw.strip_prefix("file://")?;
    // `file://host/path`: only an empty or `localhost` host is this machine; any other host is not a local path.
    let raw=match raw.find('/') {Some(0)=>raw,Some(end) if &raw[..end]=="localhost"=>&raw[end..],_=>return None};
    let bytes=flamewm_api::uri::percent_decode_bytes(raw.as_bytes())?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}
fn favorite(name:&str,path:PathBuf,icon:&'static str)->Place {
    Place{name:name.into(),path,removable:false,group:PlaceGroup::Places,icon,device:None}
}
/// First-frame sidebar: the base places plus the unmounted devices already known. It reads no mount
/// table and no GVFS share list, so it cannot block on a hung network mount; `places` completes it.
pub fn places_quick(home:&Path,unmounted:&[places::BlockDevice]) -> Vec<Place> {
    let mut list=base_places(home);
    list.extend(unmounted.iter().map(unmounted_place));
    list
}

/// Built-in folders, Local Disk and bookmarks: the part of the sidebar that needs no mount table.
fn base_places(home:&Path) -> Vec<Place> {
    // One config-root and one `user-dirs.dirs` read for the whole sidebar build; each user
    // directory used to open and parse the same file again.
    let config=config_base(home);
    let user_dirs=config.as_deref().map_or_else(String::new,user_dirs_text);
    let mut places=Vec::with_capacity(16);
    // No real home: skip Home and the `<home>/Desktop`-style fallbacks (which would be
    // `/Desktop` etc.); Local Disk below still gives an absolute starting point.
    if !synthetic_home(home) {
        places.push(favorite("Home",home.to_path_buf(),"home"));
        for (id,name,dir,icon) in [("DESKTOP","Desktop","Desktop","desktop"),("DOCUMENTS","Documents","Documents","documents"),("DOWNLOAD","Downloads","Downloads","downloads"),("MUSIC","Music","Music","music"),("PICTURES","Pictures","Pictures","pictures"),("VIDEOS","Videos","Videos","videos")] {
            places.push(favorite(name,user_dir_from(&user_dirs,id,dir,home),icon));
        }
    }
    places.push(Place{name:"Local Disk".into(),path:PathBuf::from("/"),removable:false,group:PlaceGroup::Devices,icon:"drive",device:None});
    if let Some(config)=config && let Ok(source)=flamewm_api::safe_config::read_text(&config.join("gtk-3.0/bookmarks")) {
        for line in source.lines().take(128) {
            let mut words=line.splitn(2,' ');
            if let Some(path)=words.next().and_then(unescape_uri).filter(|p|probe::is_dir(p)) {
                let name=words.next().map_or_else(||path.file_name().unwrap_or_default().to_string_lossy().into_owned(), str::to_owned);
                places.push(Place{name,path,removable:false,group:PlaceGroup::Pinned,icon:"folder",device:None});
            }
        }
    }
    places
}

/// Sidebar places: built-in folders, bookmarks, mounted removable media (from mountinfo) and
/// removable block devices that are present but not mounted (from `lsblk`, passed in by the caller).
pub fn places(home:&Path,unmounted:&[places::BlockDevice]) -> Vec<Place> {
    let mut places=base_places(home);
    // One mountinfo snapshot feeds both the removable and the network sections.
    let mountinfo=fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    places.extend(device_places(&mountinfo,probe::is_dir));
    places.extend(unmounted.iter().map(unmounted_place));
    // The network group stays hidden when nothing is mounted.
    places.extend(network_places(&mountinfo,&places::gvfs_root()));
    places
}

/// Devices-group rows for mounted removable media: one row per media mount (`/media`, `/run/media`,
/// `/mnt`) whose mount point is a directory. A device's per-mount `.Trash-<uid>` never becomes a row:
/// the Devices group lists drives only, so the sidebar shows Local Disk and the drives, nothing else.
fn device_places(mountinfo:&str,is_dir:impl Fn(&Path)->bool)->Vec<Place> {
    let mut out=Vec::new();
    for device in places::parse_mountinfo(mountinfo) {
        if !is_dir(&device.mount_point) {continue;}
        let name=places::sanitize_label(&device.mount_point.file_name().unwrap_or_default().to_string_lossy());
        // Nameless mounts are not listed, matching Dolphin's sidebar.
        if name.is_empty() {continue;}
        out.push(Place{name,path:device.mount_point,removable:true,group:PlaceGroup::Devices,icon:"usb",device:Some(format!("/dev/{}",device.block_name))});
    }
    out
}

/// Network locations from mountinfo text: cifs/nfs/sshfs/WebDAV mounts, and each share under the GVFS FUSE root.
#[must_use] pub fn network_places(mountinfo:&str,gvfs_root:&Path)->Vec<Place> {
    let mut out=Vec::new();
    for mount in places::parse_network_mounts(mountinfo) {
        if mount.fstype==places::GVFS_FSTYPE {
            if mount.mount_point==gvfs_root {
                for share in places::gvfs_shares(gvfs_root) {
                    let folder=share.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let name=places::gvfs_label(&folder);
                    if !name.is_empty() {out.push(network_place(name,share));}
                }
            }
            continue;
        }
        if !probe::is_dir(&mount.mount_point) {continue;}
        let name=places::sanitize_label(&mount.mount_point.file_name().unwrap_or_default().to_string_lossy());
        if !name.is_empty() {out.push(network_place(name,mount.mount_point));}
    }
    out
}

fn network_place(name:String,path:PathBuf)->Place {
    // No network-specific glyph ships in the template yet, so the drive icon stands in.
    Place{name,path,removable:false,group:PlaceGroup::Network,icon:"drive",device:None}
}

/// Sidebar row for a present but unmounted filesystem: no path, so `mounted()` is false.
/// The drive/removable distinction comes from `lsblk`: an internal partition is listed too, but keeps
/// the internal-drive glyph and is not presented as removable media.
#[must_use] pub fn unmounted_place(device:&places::BlockDevice)->Place {
    let icon=if device.removable {"usb"} else {"drive"};
    Place{name:device.label.clone(),path:PathBuf::new(),removable:device.removable,group:PlaceGroup::Devices,icon,device:Some(device.device.clone())}
}

/// Crash-safe copy owned by `jobs`; never overwrites an existing entry.
pub fn copy_entry(from: &Path, to: &Path, cancel: &jobs::CancellationToken,
    sink: &mut impl jobs::TransferSink) -> io::Result<()> {
    jobs::copy_publish(from, to, false, cancel, sink)
}
/// `stem` + `middle` + `ext` as one raw name: non-UTF-8 bytes in `stem` or `ext` pass through unchanged.
fn spliced_name(stem: &[u8], middle: &str, ext: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec([stem, middle.as_bytes(), ext].concat())
}
/// Keep-both target: `name (2)`, then `name (3)`, never the source name itself.
#[must_use] pub fn destination_for(from: &Path, directory: &Path) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let name = from.file_name().unwrap_or_default();
    let target = directory.join(name);
    if fs::symlink_metadata(&target).is_err() { return target; }
    for index in 2..=10_000 {
        let target = directory.join(spliced_name(name.as_bytes(), &format!(" ({index})"), &[]));
        if fs::symlink_metadata(&target).is_err() { return target; }
    }
    directory.join(spliced_name(name.as_bytes(), " (overflow)", &[]))
}
/// Duplicate target: `name (copy).ext`, then `name (copy 2).ext`, never the source name itself.
#[must_use] pub fn duplicate_destination(from: &Path, directory: &Path) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let name = from.file_name().unwrap_or_default();
    let (stem, ext) = match from.extension() {
        Some(ext) if from.is_file() => (from.file_stem().unwrap_or_default().as_bytes(), [&b"."[..], ext.as_bytes()].concat()),
        _ => (name.as_bytes(), Vec::new()),
    };
    let first = directory.join(spliced_name(stem, " (copy)", &ext));
    if fs::symlink_metadata(&first).is_err() { return first; }
    for index in 2..=10_000 {
        let target = directory.join(spliced_name(stem, &format!(" (copy {index})"), &ext));
        if fs::symlink_metadata(&target).is_err() { return target; }
    }
    directory.join(spliced_name(stem, " (copy overflow)", &ext))
}
/// Summary of a batch operation; errors remain visible even when other items succeed.
#[derive(Debug,Default,PartialEq,Eq)]
pub struct BatchReport {
    pub completed: usize,
    pub failed: usize,
    pub first_error: Option<String>,
    pub failed_sources: Vec<PathBuf>,
    /// Top-level sources still in place: failed, skipped, cancelled before their turn, or partly merged.
    /// A cut keeps exactly these for a retry.
    pub unmoved: Vec<PathBuf>,
    pub skipped: usize,
    pub cancelled: bool,
    pub undo: Vec<jobs::Undo>,
    /// Items that were moved, with a cleanup that failed afterwards (the path left behind is named).
    pub warnings: Vec<String>,
    /// First failed source whose error was a permission refusal (drives the Permission denied popup).
    pub first_access_denied: Option<(PathBuf, std::io::ErrorKind)>,
}
impl BatchReport {
    pub fn record(&mut self, source:&Path, result:io::Result<()>) {
        match result {
            Ok(())=>self.completed+=1,
            Err(error)=>{
                self.failed+=1;
                self.failed_sources.push(source.to_path_buf());
                if self.first_error.is_none() {self.first_error=Some(format!("{}: {error}",source.display()));}
                if self.first_access_denied.is_none() && access::is_access_error(error.kind()) {self.first_access_denied=Some((source.to_path_buf(),error.kind()));}
            }
        }
    }
    pub fn append(&mut self, other:BatchReport) {
        self.completed+=other.completed;
        self.failed+=other.failed;
        if self.first_error.is_none() {self.first_error=other.first_error;}
        if self.first_access_denied.is_none() {self.first_access_denied=other.first_access_denied;}
        self.failed_sources.extend(other.failed_sources);
        self.unmoved.extend(other.unmoved);
        self.skipped+=other.skipped;
        self.cancelled|=other.cancelled;
        self.undo.extend(other.undo);
        self.warnings.extend(other.warnings);
    }
    #[must_use] pub fn message(&self, verb:&str)->String {
        let mut text=self.summary(verb);
        if self.skipped>0 {text.push_str(&format!(", {} skipped",self.skipped));}
        if !self.warnings.is_empty() {text.push_str(&format!(". {}",self.warnings.join("; ")));}
        if self.cancelled {text=format!("Cancelled: {text}");}
        text
    }
    fn summary(&self, verb:&str)->String {
        if self.failed==0 { format!("{verb}: {} item(s)",self.completed) }
        else {format!("{verb}: {} succeeded, {} failed — {}",self.completed,self.failed,self.first_error.as_deref().unwrap_or("unknown error"))}
    }
}

/// Transfer every selected top-level entry; never overwrite, and continue past errors.
/// Renames across devices use the existing safe-copy fallback.
/// Validate once on the worker: even an alias to a descendant must not become
/// a recursive copy or a move into itself. The UI must not do filesystem I/O.
pub fn validate_transfer_destination(source:&Path, directory:&Path) -> io::Result<()> {
    let metadata=fs::symlink_metadata(source)?;
    if metadata.is_dir() {
        let real_source=fs::canonicalize(source)?;
        let real_directory=fs::canonicalize(directory)?;
        if real_directory.starts_with(real_source) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput,
                "cannot transfer a directory into itself or its descendant"));
        }
    }
    Ok(())
}

pub fn transfer_batch(sources:&[PathBuf], directory:&Path, move_it:bool,
    cancel:&jobs::CancellationToken, sink:&mut impl jobs::TransferSink) -> BatchReport {
    jobs::transfer_batch_with(sources, directory, move_it, jobs::Conflict::KeepBoth, cancel, sink)
}

/// A drop follows the file-manager convention: move within one filesystem,
/// copy across filesystem boundaries; Ctrl forces a copy. Cut/Paste remains
/// an explicit move and is not affected by this policy.
#[must_use] pub fn drop_moves(force_copy:bool, source_dev:u64, destination_dev:u64)->bool {
    !force_copy && source_dev==destination_dev
}

/// A drop does nothing when it would not change the file system: the target is one of the dragged items,
/// lies inside one of them (a folder into itself), or is the folder the items already live in (no copy, no "name (1)").
#[must_use] pub fn drop_is_noop(sources:&[PathBuf], target:&Path)->bool {
    sources.iter().any(|source| target==source.as_path() || target.starts_with(source))
        || (!sources.is_empty() && sources.iter().all(|source| source.parent()==Some(target)))
}

pub fn transfer_drop_batch(sources:&[PathBuf], directory:&Path, force_copy:bool,
    cancel:&jobs::CancellationToken, sink:&mut impl jobs::TransferSink) -> BatchReport {
    jobs::transfer_drop_batch_with(sources, directory, force_copy, cancel, sink)
}

/// Move owned by `jobs`: no-replace rename, verified cross-device copy fallback.
pub fn move_entry(from: &Path, to: &Path, cancel: &jobs::CancellationToken,
    sink: &mut impl jobs::TransferSink) -> io::Result<()> {
    jobs::move_publish(from, to, false, cancel, sink).map(drop)
}
#[must_use] pub fn display_location(path:&Path, home:&Path)->String {
    if let Some(url)=remote::url_of(path) {return remote::display_text(&url);}
    if synthetic_home(home) {return path.display().to_string();}
    if path==home {return "~".into();}
    if let Ok(rest)=path.strip_prefix(home) {return format!("~/{}",rest.display());}
    path.display().to_string()
}
pub enum AddressTarget { Local(PathBuf), Remote(flamewm_remote_fs::Url), ExternalUri(String) }
pub fn parse_address(text:&str, home:&Path)->Result<AddressTarget,String> {
    let trimmed=text.trim();
    if trimmed=="~" || trimmed.starts_with("~/") {
        if synthetic_home(home) {return Err("Home directory is not available".to_owned());}
        if trimmed=="~" {return Ok(AddressTarget::Local(home.to_path_buf()));}
        return Ok(AddressTarget::Local(home.join(trimmed.strip_prefix("~/").unwrap_or_default())));
    }
    if trimmed.starts_with("file://") {
        return unescape_uri(trimmed).filter(|p|p.is_absolute())
            .map(AddressTarget::Local).ok_or_else(||"Invalid file URI".to_owned());
    }
    if let Some((scheme,tail))=trimmed.split_once("://") {
        if remote::is_remote_scheme(scheme) {
            return flamewm_remote_fs::Url::parse(trimmed).map(AddressTarget::Remote).map_err(|e|e.to_string());
        }
        if ["sftp","ssh","smb","ftp","ftps","dav","davs","mtp","nfs"].iter().any(|scheme_name|scheme_name.eq_ignore_ascii_case(scheme))
            && !tail.is_empty() && !tail.chars().any(char::is_whitespace) {
            return Ok(AddressTarget::ExternalUri(trimmed.to_owned()));
        }
        return Err("Unsupported or incomplete remote URL".into());
    }
    if trimmed.starts_with('/') {return Ok(AddressTarget::Local(PathBuf::from(trimmed)));}
    Err("Enter an absolute path, ~/path, or supported remote URL".into())
}
#[must_use] pub fn is_archive(path:&Path)->bool {
    // Compare the tail case-insensitively instead of lowercasing the whole name: this runs on
    // every menu offer and open, and the lowercase copy is a full allocation.
    let name=path.file_name().unwrap_or_default().to_string_lossy();
    [".zip",".7z",".rar",".tar",".tar.gz",".tgz",".tar.bz2",".tbz2",".tar.xz",".txz",".tar.zst",".jar",".deb"]
        .iter().any(|suffix|name.len()>=suffix.len()
            && name.get(name.len()-suffix.len()..).is_some_and(|tail|tail.eq_ignore_ascii_case(suffix)))
}
#[cfg(test)]
#[rustfmt::skip]
mod tests;

#[cfg(test)]
#[path = "tests/duplicate_naming_tests.rs"]
mod duplicate_naming_tests;

#[cfg(test)]
#[path = "tests/merge_refresh_tests.rs"]
mod merge_refresh_tests;

/// Caret and selection for the one active text edit (path bar, search, inline rename, place rename).
/// Indexes are char positions. A selection is replaced by the next typed character.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextField {
    pub text: String,
    pub caret: usize,
    pub selection: Option<(usize, usize)>,
}

impl TextField {
    /// Replaces the text; the caret goes to the end and nothing is selected.
    pub fn set(&mut self, text: String) {
        self.caret = text.chars().count();
        self.text = text;
        self.selection = None;
    }
    /// Replaces the text and selects the char range `select`; the caret sits at its end.
    pub fn set_selected(&mut self, text: String, select: (usize, usize)) {
        self.set(text);
        let len = self.len();
        let (start, end) = (select.0.min(len), select.1.min(len));
        self.selection = Some((start.min(end), start.max(end)));
        self.caret = end;
    }
    /// Ctrl+A: everything selected, caret at the end.
    pub fn select_all(&mut self) {
        let end = self.len();
        self.selection = Some((0, end));
        self.caret = end;
    }
    #[must_use] pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|(a, b)| a != b)
    }
    pub fn insert(&mut self, text: &str) {
        self.remove_selection();
        self.caret = self.caret.min(self.len());
        // Every edit walks the text by character and the path/search label is rebuilt from it, so a
        // pasted megabyte is cut at the longest path the system accepts (on a character boundary).
        let room = FIELD_MAX_CHARS.saturating_sub(self.len());
        let text = match text.char_indices().nth(room) {
            Some((end, _)) => &text[..end],
            None => text,
        };
        let at = self.byte_at(self.caret);
        self.text.insert_str(at, text);
        self.caret += text.chars().count();
    }
    pub fn backspace(&mut self) {
        self.caret = self.caret.min(self.len());
        if self.remove_selection() || self.caret == 0 {
            return;
        }
        let (from, to) = (self.byte_at(self.caret - 1), self.byte_at(self.caret));
        self.text.replace_range(from..to, "");
        self.caret -= 1;
    }
    pub fn delete(&mut self) {
        self.caret = self.caret.min(self.len());
        if self.remove_selection() {
            return;
        }
        let (from, to) = (self.byte_at(self.caret), self.byte_at(self.caret + 1));
        if from < to {
            self.text.replace_range(from..to, "");
        }
    }
    /// Ctrl+Backspace: removes the selection, or else the word before the caret (same boundary as Ctrl+Left).
    pub fn backspace_word(&mut self) {
        self.caret = self.caret.min(self.len());
        if self.remove_selection() || self.caret == 0 {
            return;
        }
        let from = self.word_left(self.caret);
        self.remove_chars(from, self.caret);
    }
    /// Ctrl+Delete: removes the selection, or else the word after the caret (same boundary as Ctrl+Right).
    pub fn delete_word(&mut self) {
        self.caret = self.caret.min(self.len());
        if self.remove_selection() {
            return;
        }
        let to = self.word_right(self.caret);
        self.remove_chars(self.caret, to);
    }
    /// Moves the caret (clamped to the text) and drops any selection.
    pub fn move_caret(&mut self, to: usize) {
        self.selection = None;
        self.caret = to.min(self.len());
    }
    /// The selected text, if any.
    #[must_use] pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection.filter(|(a, b)| a != b)?;
        let (lo, hi) = (a.min(b).min(self.len()), a.max(b).min(self.len()));
        Some(self.text[self.byte_at(lo)..self.byte_at(hi)].to_string())
    }
    /// Removes and returns the selection (cut).
    pub fn cut_selection(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        self.remove_selection();
        Some(text)
    }
    /// Moves the caret to `to`, extending the selection from the anchor (Shift+arrows, mouse drag).
    pub fn extend_to(&mut self, to: usize) {
        let to = to.min(self.len());
        let anchor = match self.selection {
            Some((a, b)) if a != b => if self.caret == b { a } else { b },
            _ => self.caret,
        };
        self.caret = to;
        self.selection = (anchor != to).then_some((anchor.min(to), anchor.max(to)));
    }
    /// Char index of the start of the word before `from`.
    #[must_use] pub fn word_left(&self, from: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = from.min(chars.len());
        while i > 0 && !chars[i - 1].is_alphanumeric() { i -= 1; }
        while i > 0 && chars[i - 1].is_alphanumeric() { i -= 1; }
        i
    }
    /// Char index of the end of the word after `from`.
    #[must_use] pub fn word_right(&self, from: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = from.min(chars.len());
        while i < chars.len() && !chars[i].is_alphanumeric() { i += 1; }
        while i < chars.len() && chars[i].is_alphanumeric() { i += 1; }
        i
    }
    /// Text before the selection (or the caret, with a `|`), the selection, and the rest, for split rendering.
    #[must_use] pub fn parts(&self) -> (String, String, String) {
        if let Some((a, b)) = self.selection.filter(|(a, b)| a != b) {
            let (lo, hi) = (a.min(b).min(self.len()), a.max(b).min(self.len()));
            let (f, t) = (self.byte_at(lo), self.byte_at(hi));
            return (self.text[..f].to_string(), self.text[f..t].to_string(), self.text[t..].to_string());
        }
        let at = self.byte_at(self.caret);
        (format!("{}|", &self.text[..at]), String::new(), self.text[at..].to_string())
    }
    /// The text with a `|` at the caret.
    #[must_use] pub fn display(&self) -> String {
        let at = self.byte_at(self.caret);
        format!("{}|{}", &self.text[..at], &self.text[at..])
    }
    fn len(&self) -> usize {
        self.text.chars().count()
    }
    fn byte_at(&self, char_index: usize) -> usize {
        self.text.char_indices().nth(char_index).map_or(self.text.len(), |(i, _)| i)
    }
    /// Removes the selected range. Returns true when a non-empty selection existed; a zero-width
    /// selection (a bare caret) is dropped without counting as an edit, so it never swallows a key.
    fn remove_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection.take() else {
            return false;
        };
        if a == b {
            return false;
        }
        let (lo, hi) = (a.min(b).min(self.len()), a.max(b).min(self.len()));
        let (from, to) = (self.byte_at(lo), self.byte_at(hi));
        self.text.replace_range(from..to, "");
        self.caret = lo;
        true
    }
    /// Removes the char range `from..to` (char indexes) and leaves the caret at `from`.
    fn remove_chars(&mut self, from: usize, to: usize) {
        if from < to {
            let (start, end) = (self.byte_at(from), self.byte_at(to));
            self.text.replace_range(start..end, "");
        }
        self.caret = from;
    }
}

/// Windows-style rename selection in chars: a file selects its stem so typing keeps the extension.
/// Folders, names without an extension and dot-files select everything.
#[must_use] pub fn rename_selection(name: &str, folder: bool) -> (usize, usize) {
    let total = name.chars().count();
    match name.rfind('.') {
        Some(dot) if !folder && dot > 0 => (0, name[..dot].chars().count()),
        _ => (0, total),
    }
}

#[cfg(test)]
#[path = "tests/text_field_tests.rs"]
mod text_field_tests;

#[cfg(test)]
#[path = "tests/filter_cache_tests.rs"]
mod filter_cache_tests;

#[cfg(test)]
#[path = "tests/listing_stream_tests.rs"]
mod listing_stream_tests;
#[cfg(test)]
#[path = "tests/search_visible_tests.rs"]
mod search_visible_tests;

extern crate self as flamewm_explorer;

/// The application entry point, compiled into this library so the multi-call `flamewm-apps`
/// executable can run it; `src/main.rs` is a one-line wrapper around it.
#[doc(hidden)]
#[rustfmt::skip]
#[path = "main.rs"]
pub mod entry;

#[cfg(test)]
mod rubber_band_tests {
    use super::*;

    fn tab_with_rows(count: usize) -> Tab {
        let mut tab = Tab::new(PathBuf::from("/tmp"));
        tab.set_entries((0..count).map(|i| Entry::new(PathBuf::from(format!("/tmp/file{i}")), format!("file{i}"), false, false, 0, None)).collect());
        tab
    }
    fn selected_names(tab: &Tab) -> Vec<String> {
        let mut names: Vec<String> = tab.selected_paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn live_band_toggles_only_the_changed_rows_and_keeps_the_base() {
        let mut tab = tab_with_rows(10);
        tab.select_one(PathBuf::from("/tmp/file3"));
        tab.band_begin(true);
        assert!(tab.band_update(Some((0, 1)), 4));
        assert_eq!(selected_names(&tab), ["file0", "file1", "file3"]);
        assert!(tab.band_update(Some((1, 2)), 4));
        assert_eq!(selected_names(&tab), ["file1", "file2", "file3"]);
        assert!(!tab.band_update(Some((1, 2)), 4), "an unchanged band reports no change");
        assert!(tab.band_update(None, 4));
        assert_eq!(selected_names(&tab), ["file3"]);
    }

    #[test]
    fn scroll_change_falls_back_to_a_full_window_pass() {
        let mut tab = tab_with_rows(10);
        tab.band_begin(false);
        tab.band_update(Some((0, 1)), 4);
        tab.scroll = 2;
        tab.band_update(Some((0, 1)), 4);
        assert_eq!(selected_names(&tab), ["file2", "file3"]);
    }

    #[test]
    fn query_change_falls_back_even_when_the_band_rows_stay_the_same() {
        let mut tab = tab_with_rows(12);
        tab.band_begin(false);
        tab.search = "1".into();
        tab.band_update(Some((0, 1)), 4);
        assert_eq!(selected_names(&tab), ["file1", "file10"]);
        tab.search.clear();
        tab.band_update(Some((0, 1)), 4);
        assert_eq!(selected_names(&tab), ["file0", "file1"]);
    }

    #[test]
    fn selection_changed_elsewhere_falls_back_to_a_full_window_pass() {
        let mut tab = tab_with_rows(10);
        tab.band_begin(false);
        tab.band_update(Some((0, 1)), 4);
        tab.selected_paths.insert(PathBuf::from("/tmp/file9"));
        tab.band_update(Some((0, 1)), 4);
        assert_eq!(selected_names(&tab), ["file0", "file1"]);
    }

    #[test]
    fn cancel_restores_the_base_and_ends_the_drag() {
        let mut tab = tab_with_rows(10);
        tab.select_one(PathBuf::from("/tmp/file3"));
        tab.band_begin(true);
        tab.band_update(Some((0, 2)), 4);
        tab.band_cancel();
        assert_eq!(selected_names(&tab), ["file3"]);
        assert!(tab.band.is_none());
    }

    #[test]
    fn release_flushes_the_final_band_and_selects_its_first_row() {
        let mut tab = tab_with_rows(10);
        tab.band_begin(false);
        tab.band_update(Some((0, 1)), 4);
        tab.band_release(Some((2, 3)), 4);
        assert_eq!(selected_names(&tab), ["file2", "file3"]);
        assert_eq!(tab.selected, Some(PathBuf::from("/tmp/file2")));
        assert_eq!(tab.anchor, Some(PathBuf::from("/tmp/file2")));
        assert!(tab.band.is_none());
    }

    #[test]
    fn release_of_a_click_clears_the_selection() {
        let mut tab = tab_with_rows(10);
        tab.select_one(PathBuf::from("/tmp/file4"));
        tab.band_begin(false);
        tab.band_update(Some((0, 1)), 4);
        tab.band_release(None, 4);
        assert_eq!(tab.selected_paths.len(), 0);
        assert!(tab.selected.is_none());
    }

    #[test]
    fn band_past_the_last_row_selects_nothing_and_does_not_panic() {
        let mut tab = tab_with_rows(2);
        tab.band_begin(false);
        tab.band_update(Some((3, 5)), 4);
        assert_eq!(tab.selected_paths.len(), 0);
        tab.band_release(Some((3, 5)), 4);
        assert!(tab.selected.is_none());
    }
}

#[cfg(test)]
mod history_bound_tests {
    use super::*;

    #[test]
    fn visit_keeps_the_cap_and_the_current_path() {
        let mut tab = Tab::new(PathBuf::from("/start"));
        for i in 0..MAX_HISTORY + 8 {
            tab.visit(PathBuf::from(format!("/dir-{i}")));
        }
        assert_eq!(tab.path(), Path::new(&format!("/dir-{}", MAX_HISTORY + 7)));
        // The oldest visits were dropped; every retained step is still walkable, with no drain
        // leaving the cursor pointing past the end of the history.
        for _ in 0..MAX_HISTORY - 1 {
            assert!(tab.back());
        }
        assert!(!tab.back());
        assert!(tab.forward());
    }

    #[test]
    fn visit_after_back_truncates_forward_history() {
        let mut tab = Tab::new(PathBuf::from("/start"));
        for i in 0..8 {
            tab.visit(PathBuf::from(format!("/d{i}")));
        }
        for _ in 0..3 {
            assert!(tab.back());
        }
        assert_eq!(tab.path(), Path::new("/d4"));
        tab.visit(PathBuf::from("/branch"));
        assert_eq!(tab.path(), Path::new("/branch"));
        assert!(!tab.can_forward());
    }

    #[test]
    fn reloading_the_current_folder_keeps_forward_history() {
        let mut tab = Tab::new(PathBuf::from("/start"));
        tab.visit(PathBuf::from("/next"));
        assert!(tab.back());
        assert!(tab.can_forward());
        // Address-bar Enter on the pre-filled current path, or a sidebar click on it, is a reload.
        tab.visit(PathBuf::from("/start"));
        assert_eq!(tab.path(), Path::new("/start"));
        assert!(tab.can_forward());
        assert!(tab.forward());
        assert_eq!(tab.path(), Path::new("/next"));
    }

    #[test]
    fn leaving_a_capped_folder_drops_its_partial_mark() {
        let mut tab = Tab::new(PathBuf::from("/start"));
        tab.partial = true;
        tab.visit(PathBuf::from("/next"));
        assert!(!tab.partial);
    }
}

#[cfg(test)]
mod path_order_tests {
    use super::*;

    #[test]
    fn sort_paths_equals_path_sort() {
        let lists: [&[&str]; 4] = [
            &["/d/b", "/d/a.txt", "/d/a", "/d/-x", "/d/..a", "/d/A"],
            &["/d/a.txt", "/d/a/b", "/d/a-", "/e", "/d"],
            &["/d/x", "/d/..", "/d/-"],
            &["b", ".", "a"],
        ];
        for list in lists {
            let mut actual: Vec<PathBuf> = list.iter().map(PathBuf::from).collect();
            let mut expected = actual.clone();
            expected.sort();
            sort_paths(&mut actual);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn path_key_equality_matches_path_equality() {
        let paths = [
            "/", "//", "/a/b", "/a//b", "/a/./b", "/a/b/", "/a/b/.", "/a/b/..", "a/b", "./a/b",
            ".//a/b", "a", "./a", "", ".",
        ];
        for a in paths {
            for b in paths {
                assert_eq!(
                    path_key(Path::new(a)) == path_key(Path::new(b)),
                    Path::new(a) == Path::new(b),
                    "{a:?} {b:?}"
                );
            }
        }
    }
}
