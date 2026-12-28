//! Bounded filename index. A breadth-first walk of the roots is limited by entry count, depth and
//! wall-clock budget; symlinks are never followed and hidden or dependency folders are skipped. The
//! last walk is cached on disk so the next launch can search before the new walk finishes.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::btree_map::Entry as BTreeEntry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const MAX_ENTRIES: usize = 250_000;
pub const MAX_DEPTH: usize = 12;
pub const WALK_BUDGET: Duration = Duration::from_secs(20);
// One yield per slice keeps the background-priority walk from monopolizing a
// core; 8 ms is still far below a frame, so the window stays responsive while
// the walk sheds a quarter of the scheduler churn of a 2 ms slice.
const WALK_YIELD_BUDGET: Duration = Duration::from_millis(8);
/// Number of most recently modified files kept for the empty-query view.
pub const RECENT_LIMIT: usize = 50;
/// Newest files actually retained, `RECENT_LIMIT` plus a margin. A file leaving the margin still
/// leaves at least `RECENT_LIMIT` candidates, so its view stays exact without rescanning every
/// entry; only a drain below `RECENT_LIMIT` rebuilds. The extra keys share their `Arc<str>` with the
/// entries, so the margin costs a few hundred bytes, not a second path copy.
const RECENT_KEEP: usize = RECENT_LIMIT * 2;

// Version 3 stores a backslash, tab, newline or non-UTF-8 byte as `\xHH` (see [`path_text`]).
// Versions 1 and 2 kept those bytes raw, so [`fs_path`] would read a raw backslash in an old cache
// as an escape and point at the wrong file. They are refused, and the walk writes version 3.
/// Header written for a completed walk.
const CACHE_HEADER_COMPLETE: &str = "flamewm-finder-index 3";
/// Header written when the walk stopped at an entry, depth or time limit, so a reloaded cache
/// keeps reporting the index as truncated instead of claiming a complete listing.
const CACHE_HEADER_TRUNCATED: &str = "flamewm-finder-index 3 t";
const MAX_CACHE_RECORD_BYTES: u64 = 8192;
const SKIPPED_DIRS: [&str; 3] = ["node_modules", "target", "__pycache__"];

/// Source of [`Index::revision`]: monotonic for the life of the process.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(0);

/// Device and inode survive renames; multiple searchable paths can refer to the same file.
pub(super) type FileId = (u64, u64);
type RecentKey = (Reverse<i64>, Arc<str>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileVersion {
    id: FileId,
    changed: (i64, i64),
    modified_nsec: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: Arc<str>,
    /// Lowercase readable form of `path` ([`display_text`]), used for matching, so a typed backslash
    /// finds a name that holds one. Separators keep their offsets: display never creates a `/`.
    pub lower: String,
    /// Byte offset of the file name inside `lower`.
    pub name_at: usize,
    extension_at: Option<usize>,
    /// Number of `/` separators in `path` (capped at `u32::MAX`). Ranking subtracts it, so it is
    /// folded once here instead of rescanning every path on each keystroke.
    pub depth: u32,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    pub(super) version: Option<FileVersion>,
}

impl Entry {
    #[must_use]
    pub fn new(path: String, is_dir: bool, size: u64, modified: i64) -> Self {
        let lower = display_text(&path).to_lowercase();
        let name_at = lower.rfind('/').map_or(0, |slash| slash + 1);
        let extension_at = lower[name_at..]
            .rfind('.')
            .filter(|&dot| dot > 0)
            .map(|dot| name_at + dot + 1);
        let depth = u32::try_from(path.matches('/').count()).unwrap_or(u32::MAX);
        Self {
            path: Arc::from(path),
            lower,
            name_at,
            extension_at,
            depth,
            is_dir,
            size,
            modified,
            version: None,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    #[must_use]
    pub fn extension(&self) -> Option<&str> {
        self.extension_at.map(|at| &self.lower[at..])
    }

    pub(super) fn file_id(&self) -> Option<FileId> {
        self.version
            .filter(|_| !self.is_dir)
            .map(|version| version.id)
    }

    fn file_values(&self) -> (Option<FileVersion>, u64, i64) {
        (self.version, self.size, self.modified)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Index {
    pub entries: Vec<Entry>,
    /// Indices of the newest files, newest first.
    pub recent: Vec<usize>,
    /// True when the walk stopped at a limit instead of finishing.
    pub truncated: bool,
    /// Recently used document paths, newest use first, as listed by the desktop's recent files.
    pub doc_paths: Vec<String>,
    /// Indices of `doc_paths` that are in `entries`, in the same order.
    pub docs: Vec<usize>,
    /// Cached rankings and their positions are valid only for this revision.
    pub revision: u64,
    /// Changes only when a publish follows a change to positions, names, sizes or folder flags, the
    /// inputs of [`duplicate_groups`]. A write that only moves modification times keeps it.
    pub duplicates_revision: u64,
    /// Set by a mutation that can change [`duplicates_revision`]; cleared by [`Index::publish`].
    duplicate_keys_dirty: bool,
    positions: BTreeMap<Arc<str>, usize>,
    /// Only the `RECENT_KEEP` newest files, a bounded margin over the `RECENT_LIMIT` shown.
    /// `recent_lost` counts retained keys dropped since the last rebuild; the set still holds the
    /// true newest prefix until that count reaches `RECENT_LIMIT`, so [`Index::publish`] rescans
    /// every entry only then instead of after each change.
    newest: BTreeSet<RecentKey>,
    recent_lost: usize,
    aliases: BTreeSet<(FileId, usize)>,
}

impl Index {
    #[must_use]
    pub fn new(entries: Vec<Entry>, truncated: bool) -> Self {
        // Adopt the walked buffer instead of copying every row into a second one: a full walk
        // holds up to `MAX_ENTRIES` rows, so the old `with_capacity` + `upsert` loop kept two
        // entry buffers alive at the peak. Rows past the cap are dropped like `upsert` did.
        let mut index = Self {
            truncated: truncated || entries.len() > MAX_ENTRIES,
            entries,
            duplicate_keys_dirty: true,
            ..Self::default()
        };
        index.entries.truncate(MAX_ENTRIES);
        // Build the auxiliary views in one pass over the owned rows. A repeated path keeps its
        // first row; the last unprocessed row is swapped into the duplicate's slot, so no row
        // is visited twice and the vector keeps its original allocation.
        let mut pos = 0;
        while pos < index.entries.len() {
            let path = Arc::clone(&index.entries[pos].path);
            let BTreeEntry::Vacant(slot) = index.positions.entry(path) else {
                index.entries.swap_remove(pos);
                continue;
            };
            let recent = {
                let entry = &index.entries[pos];
                let recent =
                    (!entry.is_dir).then(|| (Reverse(entry.modified), Arc::clone(&entry.path)));
                if let Some(id) = entry.file_id() {
                    index.aliases.insert((id, pos));
                }
                recent
            };
            slot.insert(pos);
            if let Some(key) = recent {
                index.offer_recent(key);
            }
            pos += 1;
        }
        index.publish();
        index
    }

    /// Replaces the recently used documents and resolves them against the entries.
    pub fn set_docs(&mut self, mut paths: Vec<String>) {
        paths.truncate(crate::recent_docs::MAX_DOCS);
        self.doc_paths = paths;
        self.publish();
    }

    fn offer_recent(&mut self, key: RecentKey) {
        self.newest.insert(key);
        if self.newest.len() > RECENT_KEEP {
            self.newest.pop_last();
        }
    }

    fn rebuild_recent(&mut self) {
        self.newest.clear();
        self.recent_lost = 0;
        for pos in 0..self.entries.len() {
            let key = (!self.entries[pos].is_dir).then(|| {
                (
                    Reverse(self.entries[pos].modified),
                    Arc::clone(&self.entries[pos].path),
                )
            });
            if let Some(key) = key {
                self.offer_recent(key);
            }
        }
    }

    /// Publishes the bounded views after all mutations in a batch.
    pub(super) fn publish(&mut self) {
        // The set keeps `RECENT_LIMIT` entries of margin, so its displayed prefix stays exact
        // until that many retained keys were dropped; only then is the full rescan needed. This
        // keeps a write to a listed file from walking every entry under the index write lock.
        if self.recent_lost >= RECENT_LIMIT {
            self.rebuild_recent();
        }
        self.revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed) + 1;
        if std::mem::take(&mut self.duplicate_keys_dirty) {
            self.duplicates_revision = self.revision;
        }
        self.recent.clear();
        self.recent.extend(
            self.newest
                .iter()
                .take(RECENT_LIMIT)
                .map(|(_, path)| self.positions[path]),
        );
        self.docs.clear();
        self.docs.extend(
            self.doc_paths
                .iter()
                .filter_map(|path| self.positions.get(path.as_str()).copied())
                .take(RECENT_LIMIT),
        );
    }

    fn forget(&mut self, pos: usize) {
        let entry = &self.entries[pos];
        if !entry.is_dir
            && self
                .newest
                .remove(&(Reverse(entry.modified), Arc::clone(&entry.path)))
        {
            self.recent_lost += 1;
        }
        if let Some(id) = entry.file_id() {
            self.aliases.remove(&(id, pos));
        }
    }

    pub(super) fn upsert(&mut self, mut entry: Entry) -> bool {
        let pos = match self.positions.get_key_value(entry.path.as_ref()) {
            Some((key, &pos)) => {
                entry.path = Arc::clone(key);
                pos
            }
            None if self.len() == MAX_ENTRIES => {
                return !std::mem::replace(&mut self.truncated, true);
            }
            None => self.len(),
        };
        let mut changed = false;
        // All indexed aliases share the last observed values. Inspect one before walking aliases.
        if let Some(id) = entry.file_id() {
            let aliases: Vec<(FileId, usize)> = self
                .aliases
                .range((id, 0)..=(id, usize::MAX))
                .copied()
                .collect();
            if aliases
                .first()
                .is_some_and(|&(_, alias)| self.entries[alias].file_values() != entry.file_values())
            {
                for &(_, alias) in &aliases {
                    if alias == pos {
                        continue;
                    }
                    let other = &mut self.entries[alias];
                    let mut pending = None;
                    if other.size != entry.size {
                        self.duplicate_keys_dirty = true;
                    }
                    if other.modified != entry.modified {
                        if self
                            .newest
                            .remove(&(Reverse(other.modified), Arc::clone(&other.path)))
                        {
                            self.recent_lost += 1;
                        }
                        pending = Some((Reverse(entry.modified), Arc::clone(&other.path)));
                    }
                    (other.version, other.size, other.modified) = entry.file_values();
                    if let Some(key) = pending {
                        self.offer_recent(key);
                    }
                    changed = true;
                }
            }
        }
        if self.entries.get(pos) == Some(&entry) {
            return changed;
        }
        if pos != self.len() {
            self.forget(pos);
        }
        if !entry.is_dir {
            self.offer_recent((Reverse(entry.modified), Arc::clone(&entry.path)));
        }
        if let Some(id) = entry.file_id() {
            self.aliases.insert((id, pos));
        }
        // A new row, or a replaced row whose folder flag or size changed, moves the duplicate keys.
        self.duplicate_keys_dirty |= pos == self.len()
            || self.entries[pos].is_dir != entry.is_dir
            || self.entries[pos].size != entry.size;
        if pos == self.len() {
            self.positions.insert(Arc::clone(&entry.path), pos);
            self.entries.push(entry);
        } else {
            self.entries[pos] = entry;
        }
        true
    }

    pub(super) fn remove(&mut self, path: &str) -> bool {
        let Some(pos) = self.positions.remove(path) else {
            return false;
        };
        self.forget(pos);
        // `swap_remove` moves the last row into `pos`, so every stored position may be stale.
        self.duplicate_keys_dirty = true;
        self.entries.swap_remove(pos);
        if let Some(moved) = self.entries.get(pos) {
            if let Some(slot) = self.positions.get_mut(moved.path.as_ref()) {
                *slot = pos;
            }
            if let Some(id) = moved.file_id() {
                self.aliases.remove(&(id, self.entries.len()));
                self.aliases.insert((id, pos));
            }
        }
        true
    }

    pub(super) fn remove_tree(&mut self, path: &str) -> bool {
        let mut changed = self.remove(path);
        let prefix = format!("{}/", path.trim_end_matches('/'));
        loop {
            let key = self.descendants(&prefix).next().cloned();
            let Some(key) = key else { break };
            changed |= self.remove(&key);
        }
        changed
    }

    fn descendants<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a Arc<str>> {
        self.positions
            .range::<str, _>((
                std::ops::Bound::Included(prefix),
                std::ops::Bound::Unbounded,
            ))
            .map(|(key, _)| key)
            .take_while(move |key| key.starts_with(prefix))
    }

    /// Subtree scans can stage only rows that fit after the direct changes. The removal trees
    /// must be disjoint and no other removal may be nested inside one of them.
    pub(super) fn scan_room(&self, removals: &[(&str, bool)], upserts: &[Entry]) -> usize {
        let freed: usize = removals
            .iter()
            .map(|&(path, tree)| {
                usize::from(self.positions.contains_key(path))
                    + if tree {
                        self.descendants(&format!("{}/", path.trim_end_matches('/')))
                            .count()
                    } else {
                        0
                    }
            })
            .sum();
        // The coalesced removals are sorted. A direct upsert cannot be below a removed tree.
        let added = upserts
            .iter()
            .filter(|entry| {
                let path = entry.path.as_ref();
                !self.positions.contains_key(path)
                    || removals
                        .binary_search_by(|(removed, _)| removed.cmp(&path))
                        .is_ok()
            })
            .count();
        (MAX_ENTRIES - self.len() + freed).saturating_sub(added)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True when `other` holds the same paths with equal rows, whatever order either walk produced
    /// them in. Both `positions` maps are keyed by path, so they are walked in lockstep: each row is
    /// compared once, with no copy and no sort.
    #[must_use]
    pub(super) fn same_content(&self, other: &Index) -> bool {
        self.entries.len() == other.entries.len()
            && self.positions.len() == other.positions.len()
            && self.positions.iter().zip(other.positions.iter()).all(
                |((path, &at), (other_path, &other_at))| {
                    path == other_path
                        && self
                            .entries
                            .get(at)
                            .zip(other.entries.get(other_at))
                            .is_some_and(|(mine, theirs)| mine == theirs)
                },
            )
    }
}

/// True for names the index never stores: hidden entries and dependency folders.
#[must_use]
pub fn accept_name(name: &str) -> bool {
    !name.starts_with('.') && !SKIPPED_DIRS.contains(&name)
}

/// The text the index stores for `path`, and the form [`fs_path`] reverses. UTF-8 names are stored
/// as they are. A byte that is not UTF-8, a backslash, a tab or a newline becomes `\xHH`: every file
/// is listed, and the cache's tab and newline separators stay unambiguous.
#[must_use]
pub fn path_text(path: &Path) -> Cow<'_, str> {
    let bytes = path.as_os_str().as_bytes();
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.contains(['\\', '\t', '\n'])
    {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(bytes.len() + 8);
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            match ch {
                '\\' | '\t' | '\n' => push_escape(&mut out, ch as u8),
                _ => out.push(ch),
            }
        }
        for &byte in chunk.invalid() {
            push_escape(&mut out, byte);
        }
    }
    Cow::Owned(out)
}

fn push_escape(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push_str("\\x");
    out.push(char::from(HEX[usize::from(byte >> 4)]));
    out.push(char::from(HEX[usize::from(byte & 0x0f)]));
}

/// The file system path that stored text names: the inverse of [`path_text`].
#[must_use]
pub fn fs_path(text: &str) -> PathBuf {
    if !text.contains('\\') {
        return PathBuf::from(text);
    }
    let mut bytes = Vec::with_capacity(text.len());
    let mut parts = text.split('\\');
    // The text before the first backslash is copied as it is.
    bytes.extend_from_slice(parts.next().unwrap_or_default().as_bytes());
    for part in parts {
        // A backslash starts `xHH`, one byte in hex. Any other backslash stays as it is.
        match escaped_byte(part) {
            Some(byte) => {
                bytes.push(byte);
                bytes.extend_from_slice(&part.as_bytes()[3..]);
            }
            None => {
                bytes.push(b'\\');
                bytes.extend_from_slice(part.as_bytes());
            }
        }
    }
    PathBuf::from(OsString::from_vec(bytes))
}

/// The byte an `xHH` escape holds, where `part` is the text after a backslash. Only two ASCII hex
/// digits count: `from_str_radix` alone would also accept a leading `+`.
fn escaped_byte(part: &str) -> Option<u8> {
    let hex = part.strip_prefix('x')?.get(..2)?;
    if !hex.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(hex, 16).ok()
}

/// The readable form of stored `text`, for painting: the stored `\x5c` shows as one backslash, a
/// stored tab or newline shows as `\t` or `\n`, and a non-UTF-8 byte keeps its visible `\xHH`.
/// Names without a backslash are borrowed, so the common row costs no allocation. A real file name
/// that spells `\xHH` is shown the same way as an escaped byte; the display cannot tell them apart.
#[must_use]
pub fn display_text(text: &str) -> Cow<'_, str> {
    if !text.contains('\\') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    push_display(text, &mut out);
    Cow::Owned(out)
}

fn push_display(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        // Each arm consumes the four bytes of an escape, or only the lone backslash.
        let (shown, width): (&str, usize) = match escaped_byte(&tail[1..]) {
            Some(b'\\') => ("\\", 4),
            Some(b'\t') => ("\\t", 4),
            Some(b'\n') => ("\\n", 4),
            Some(_) => (&tail[..4], 4),
            None => ("\\", 1),
        };
        out.push_str(shown);
        rest = &tail[width..];
    }
    out.push_str(rest);
}

fn entry_values(is_dir: bool, meta: &fs::Metadata) -> (u64, i64) {
    let size = if is_dir { 0 } else { meta.len() };
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        });
    (size, modified)
}

fn entry_owned(text: String, meta: &fs::Metadata) -> Entry {
    let is_dir = meta.is_dir();
    let (size, modified) = entry_values(is_dir, meta);
    let mut entry = Entry::new(text, is_dir, size, modified);
    entry.version = Some(FileVersion {
        id: (meta.dev(), meta.ino()),
        changed: (meta.ctime(), meta.ctime_nsec()),
        modified_nsec: meta.mtime_nsec(),
    });
    entry
}

/// The entry for one path, with the same exclusions as [`walk`]. Symlinks are never indexed.
#[must_use]
pub fn stat(path: &Path) -> Option<Entry> {
    if !accept_name(&path_text(Path::new(path.file_name()?))) {
        return None;
    }
    let text = path_text(path).into_owned();
    let meta = fs::symlink_metadata(path).ok()?;
    (!meta.is_symlink()).then(|| entry_owned(text, &meta))
}

/// The index shared by the window and its watcher. The worker is the only writer; the window
/// reads it for each paint and search, so the lock is held only for that short work.
#[derive(Clone, Default)]
pub struct Shared(Arc<RwLock<Index>>);

impl Shared {
    pub fn read(&self) -> RwLockReadGuard<'_, Index> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, Index> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Walks `roots` breadth-first. Stops at `max_entries`, `max_depth` or `budget`, whichever comes first.
#[must_use]
pub fn walk(roots: &[PathBuf], max_entries: usize, max_depth: usize, budget: Duration) -> Index {
    walk_watched(roots, max_entries, max_depth, budget, |_| {})
}

/// [`walk`] that also calls `visit` for every folder it reads, before reading it.
#[must_use]
pub fn walk_watched(
    roots: &[PathBuf],
    max_entries: usize,
    max_depth: usize,
    budget: Duration,
    visit: impl FnMut(&Path),
) -> Index {
    let (entries, truncated) = walk_entries(
        roots,
        max_entries.min(MAX_ENTRIES),
        max_depth,
        Instant::now() + budget,
        visit,
    );
    Index::new(entries, truncated)
}

pub(super) fn walk_entries(
    roots: &[PathBuf],
    max_entries: usize,
    max_depth: usize,
    deadline: Instant,
    mut visit_dir: impl FnMut(&Path),
) -> (Vec<Entry>, bool) {
    let mut queue: VecDeque<(PathBuf, usize)> =
        roots.iter().map(|root| (root.clone(), 0)).collect();
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut yield_at = Instant::now() + WALK_YIELD_BUDGET;
    'walk: while let Some((dir, depth)) = queue.pop_front() {
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        visit_dir(&dir);
        let Ok(read) = fs::read_dir(&dir) else {
            truncated = true;
            continue;
        };
        // One path prefix per directory instead of one `DirEntry::path()` `PathBuf` per file.
        let parent = path_text(&dir);
        for item in read {
            let now = Instant::now();
            if now >= deadline || entries.len() >= max_entries {
                truncated = true;
                break 'walk;
            }
            if now >= yield_at {
                std::thread::yield_now();
                let resumed = Instant::now();
                if resumed >= deadline {
                    truncated = true;
                    break 'walk;
                }
                yield_at = resumed + WALK_YIELD_BUDGET;
            }
            let Ok(item) = item else {
                truncated = true;
                continue;
            };
            let file_name = item.file_name();
            let name = path_text(Path::new(&file_name));
            if !accept_name(&name) {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                truncated = true;
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            // Append the already-encoded name to the parent: `DirEntry::path()` would
            // allocate a `PathBuf` per row only to turn it back into this same `String`.
            let mut text = String::with_capacity(parent.len() + 1 + name.len());
            text.push_str(&parent);
            if !parent.ends_with('/') {
                text.push('/');
            }
            text.push_str(&name);
            if meta.is_dir() && depth + 1 < max_depth {
                queue.push_back((item.path(), depth + 1));
            }
            entries.push(entry_owned(text, &meta));
            if entries.len() >= max_entries {
                truncated = true;
                break 'walk;
            }
        }
    }
    (entries, truncated)
}

/// Groups of two or more files with the same name and size, largest first, at most `limit` groups.
/// Each group lists its entries in path order. Empty files and folders are not duplicates.
#[must_use]
pub fn duplicate_groups(index: &Index, limit: usize) -> Vec<Vec<usize>> {
    // One flat sort by (name, size, path) instead of a map holding a Vec per key: after it every
    // group is a contiguous run that is already in path order.
    let mut keyed: Vec<(&str, u64, usize)> = index
        .entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.is_dir && entry.size != 0)
        .map(|(position, entry)| (entry.name(), entry.size, position))
        .collect();
    keyed.sort_by(|a, b| {
        a.0.cmp(b.0)
            .then(a.1.cmp(&b.1))
            .then_with(|| index.entries[a.2].path.cmp(&index.entries[b.2].path))
    });
    let mut runs: Vec<(u64, std::ops::Range<usize>)> = Vec::new();
    let mut start = 0;
    while start < keyed.len() {
        let (name, size, _) = keyed[start];
        let len = keyed[start..]
            .iter()
            .take_while(|key| key.0 == name && key.1 == size)
            .count();
        if len >= 2 {
            runs.push((size, start..start + len));
        }
        start += len;
    }
    // Largest first, then by the first path of each group. Runs are already in (name, size) order,
    // which the stable sort keeps as the final tie-break, as the map-based version did.
    runs.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| {
            index.entries[keyed[a.1.start].2]
                .path
                .cmp(&index.entries[keyed[b.1.start].2].path)
        })
    });
    runs.truncate(limit);
    runs.into_iter()
        .map(|(_, run)| keyed[run].iter().map(|key| key.2).collect())
        .collect()
}

/// Home folder, the only root of the default index.
#[must_use]
pub fn default_roots(home: Option<OsString>) -> Vec<PathBuf> {
    home.map(PathBuf::from).into_iter().collect()
}

/// `$XDG_CACHE_HOME/flamewm-finder/index.tsv`, else under `$HOME/.cache`.
#[must_use]
pub fn cache_path(cache_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = cache_home
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        // The XDG basedir spec says a relative cache directory is invalid and must be ignored.
        .filter(|path| path.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("flamewm-finder").join("index.tsv"))
}

/// Reads a cache written by [`save_cache`]. A missing or foreign file yields `None`.
#[must_use]
pub fn load_cache(path: &Path) -> Option<Index> {
    let file = fs::File::open(path).ok()?;
    let mut reader = io::BufReader::new(file);
    // Reuse the line buffer and reject oversized records before allocating for their contents.
    let mut line = String::new();
    if (&mut reader)
        .take(MAX_CACHE_RECORD_BYTES)
        .read_line(&mut line)
        .ok()?
        == 0
    {
        return None;
    }
    // Only the current version is read. Older caches are foreign: the walk rebuilds them.
    let truncated = match line.trim_end_matches(['\n', '\r']) {
        CACHE_HEADER_COMPLETE => false,
        CACHE_HEADER_TRUNCATED => true,
        _ => return None,
    };
    let mut entries = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_CACHE_RECORD_BYTES)
            .read_line(&mut line)
            .ok()?;
        if read == 0 {
            break;
        }
        if read as u64 == MAX_CACHE_RECORD_BYTES || entries.len() >= MAX_ENTRIES {
            return None;
        }
        // Only the newline that `writeln!` appends is removed. Trimming a trailing `\r` too
        // would corrupt a path whose file name really ends with that byte.
        // A record cut short by a crash has no newline: refuse the whole cache and rebuild.
        let record = line.strip_suffix('\n')?;
        let mut fields = record.splitn(4, '\t');
        let is_dir = fields.next()? == "d";
        let modified = fields.next()?.parse().ok()?;
        let size = fields.next()?.parse().ok()?;
        let path = fields.next()?.to_owned();
        entries.push(Entry::new(path, is_dir, size, modified));
    }
    Some(Index::new(entries, truncated))
}

/// Whether the cache at `path` already holds exactly the records `index` would write, compared
/// line by line so a restart with no filesystem changes skips the temporary write and rename.
fn cache_matches(path: &Path, index: &Index) -> bool {
    use std::fmt::Write as FmtWrite;

    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut reader = io::BufReader::new(file);
    let mut existing = String::new();
    let mut rendered = String::new();
    let same_line =
        |reader: &mut io::BufReader<fs::File>, existing: &mut String, rendered: &mut String| {
            existing.clear();
            let read = (&mut *reader).take(MAX_CACHE_RECORD_BYTES + 1);
            let mut read = read;
            let Ok(read) = read.read_line(existing) else {
                return false;
            };
            read <= MAX_CACHE_RECORD_BYTES as usize && *existing == *rendered
        };
    let header = if index.truncated {
        CACHE_HEADER_TRUNCATED
    } else {
        CACHE_HEADER_COMPLETE
    };
    if writeln!(rendered, "{header}").is_err()
        || !same_line(&mut reader, &mut existing, &mut rendered)
    {
        return false;
    }
    for entry in &index.entries {
        rendered.clear();
        if writeln!(
            rendered,
            "{}\t{}\t{}\t{}",
            if entry.is_dir { "d" } else { "f" },
            entry.modified,
            entry.size,
            entry.path
        )
        .is_err()
        {
            return false;
        }
        if !same_line(&mut reader, &mut existing, &mut rendered) {
            return false;
        }
    }
    existing.clear();
    (&mut reader).take(1).read_line(&mut existing).ok() == Some(0)
}

/// Writes the index through a temporary file so a reader never sees a half-written cache. A save
/// that fails removes that temporary file, so a full disk or a refused rename leaves neither a
/// half-written cache nor a stray `.tmp` holding the space the next save needs.
pub fn save_cache(path: &Path, index: &Index) -> io::Result<()> {
    if cache_matches(path, index) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tsv.tmp");
    let result = (|| -> io::Result<()> {
        let mut out = io::BufWriter::new(fs::File::create(&temp)?);
        let header = if index.truncated {
            CACHE_HEADER_TRUNCATED
        } else {
            CACHE_HEADER_COMPLETE
        };
        writeln!(out, "{header}")?;
        for entry in &index.entries {
            writeln!(
                out,
                "{}\t{}\t{}\t{}",
                if entry.is_dir { "d" } else { "f" },
                entry.modified,
                entry.size,
                entry.path
            )?;
        }
        // Durable before the rename: a crash must not leave a renamed but empty cache.
        out.into_inner().map_err(io::Error::from)?.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_content_ignores_walk_order_and_sees_any_row_change() {
        let rows = || {
            vec![
                Entry::new("/h/b.txt".into(), false, 1, 0),
                Entry::new("/h/a".into(), true, 0, 0),
            ]
        };
        let forward = Index::new(rows(), false);
        let mut backward_rows = rows();
        backward_rows.reverse();
        assert!(forward.same_content(&Index::new(backward_rows, false)));

        let resized = vec![
            Entry::new("/h/b.txt".into(), false, 2, 0),
            Entry::new("/h/a".into(), true, 0, 0),
        ];
        assert!(!forward.same_content(&Index::new(resized, false)));
        let renamed = vec![
            Entry::new("/h/c.txt".into(), false, 1, 0),
            Entry::new("/h/a".into(), true, 0, 0),
        ];
        assert!(!forward.same_content(&Index::new(renamed, false)));
        let shorter = vec![Entry::new("/h/a".into(), true, 0, 0)];
        assert!(!forward.same_content(&Index::new(shorter, false)));
    }

    #[test]
    fn duplicate_groups_pair_same_name_and_size_largest_first() {
        let entries = vec![
            Entry::new("/h/a/notes.txt".into(), false, 10, 0),
            Entry::new("/h/b/notes.txt".into(), false, 10, 0),
            Entry::new("/h/c/notes.txt".into(), false, 11, 0),
            Entry::new("/h/a/big.bin".into(), false, 900, 0),
            Entry::new("/h/b/big.bin".into(), false, 900, 0),
            Entry::new("/h/a/empty".into(), false, 0, 0),
            Entry::new("/h/b/empty".into(), false, 0, 0),
            Entry::new("/h/a/dir".into(), true, 5, 0),
            Entry::new("/h/b/dir".into(), true, 5, 0),
        ];
        let index = Index::new(entries, false);
        let groups = duplicate_groups(&index, 10);
        let names: Vec<Vec<&str>> = groups
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|i| index.entries[*i].path.as_ref())
                    .collect()
            })
            .collect();
        assert_eq!(
            names,
            vec![
                vec!["/h/a/big.bin", "/h/b/big.bin"],
                vec!["/h/a/notes.txt", "/h/b/notes.txt"],
            ]
        );
        assert_eq!(duplicate_groups(&index, 1).len(), 1);
    }

    /// The map-based grouping `duplicate_groups` replaced: a `Vec` per (name, size), then sorted.
    fn reference_groups(index: &Index, limit: usize) -> Vec<Vec<usize>> {
        let mut by_key: BTreeMap<(&str, u64), Vec<usize>> = BTreeMap::new();
        for (position, entry) in index.entries.iter().enumerate() {
            if entry.is_dir || entry.size == 0 {
                continue;
            }
            by_key
                .entry((entry.name(), entry.size))
                .or_default()
                .push(position);
        }
        let mut groups: Vec<Vec<usize>> = by_key
            .into_values()
            .filter(|group| group.len() >= 2)
            .map(|mut group| {
                group.sort_by(|a, b| index.entries[*a].path.cmp(&index.entries[*b].path));
                group
            })
            .collect();
        groups.sort_by(|a, b| {
            index.entries[b[0]]
                .size
                .cmp(&index.entries[a[0]].size)
                .then_with(|| index.entries[a[0]].path.cmp(&index.entries[b[0]].path))
        });
        groups.truncate(limit);
        groups
    }

    /// Deterministic index with few names and sizes, so many (name, size) keys collide. Folder
    /// flags and zero sizes are mixed in, and paths sort differently from names.
    fn crowded_index(count: usize, seed: u64) -> Index {
        const NAMES: [&str; 6] = ["a.txt", "b.txt", "A.txt", "c", "d.bin", "a.txt.bak"];
        const SIZES: [u64; 5] = [0, 1, 2, 3, 900];
        let mut state = seed;
        let mut next = move |bound: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 33).unwrap_or(0) % bound
        };
        let entries = (0..count)
            .map(|i| {
                let name = NAMES[next(NAMES.len())];
                let size = SIZES[next(SIZES.len())];
                let is_dir = next(8) == 0;
                Entry::new(format!("/h/{i}/{name}"), is_dir, size, 0)
            })
            .collect();
        Index::new(entries, false)
    }

    #[test]
    fn duplicate_groups_match_the_reference_on_crowded_indexes() {
        for seed in 1..=8 {
            let index = crowded_index(400, seed);
            assert_ne!(
                reference_groups(&index, usize::MAX),
                [] as [std::vec::Vec<usize>; 0]
            );
            for limit in [0, 1, 3, 6, usize::MAX] {
                assert_eq!(
                    duplicate_groups(&index, limit),
                    reference_groups(&index, limit),
                    "seed {seed}, limit {limit}"
                );
            }
        }
    }

    #[test]
    fn duplicate_groups_match_the_reference_after_edits() {
        let mut index = crowded_index(300, 7);
        let removed: Vec<String> = index
            .entries
            .iter()
            .step_by(3)
            .map(|entry| entry.path.to_string())
            .collect();
        for path in &removed {
            assert!(index.remove(path));
        }
        // A grown file joins a group; a new file with the same name and size is added.
        let kept = index.entries[0].path.to_string();
        let size = index.entries[0].size + 1;
        assert!(index.upsert(Entry::new(kept, false, size, 5)));
        assert!(index.upsert(Entry::new("/h/new/a.txt".into(), false, 1, 5)));
        index.publish();
        for limit in [1, 6, usize::MAX] {
            assert_eq!(
                duplicate_groups(&index, limit),
                reference_groups(&index, limit),
                "limit {limit}"
            );
        }
    }

    #[test]
    fn duplicates_revision_moves_only_for_duplicate_inputs() {
        let mut index = Index::new(
            vec![
                Entry::new("/h/a/x.txt".into(), false, 10, 1),
                Entry::new("/h/b/x.txt".into(), false, 10, 1),
            ],
            false,
        );
        let duplicates = index.duplicates_revision;
        let revision = index.revision;
        // Only the modification time changes: positions, names and sizes stay.
        assert!(index.upsert(Entry::new("/h/a/x.txt".into(), false, 10, 2)));
        index.publish();
        assert!(index.revision > revision);
        assert_eq!(index.duplicates_revision, duplicates);
        // A size change moves the group key.
        assert!(index.upsert(Entry::new("/h/a/x.txt".into(), false, 11, 2)));
        index.publish();
        assert!(index.duplicates_revision > duplicates);
        // A removal shifts positions.
        let after_size = index.duplicates_revision;
        assert!(index.remove("/h/b/x.txt"));
        index.publish();
        assert!(index.duplicates_revision > after_size);
        // Recent documents change neither positions nor keys.
        let before_docs = index.duplicates_revision;
        index.set_docs(vec!["/h/a/x.txt".into()]);
        assert_eq!(index.duplicates_revision, before_docs);
    }

    use super::*;

    fn entry(path: &str, is_dir: bool, modified: i64) -> Entry {
        Entry::new(path.to_owned(), is_dir, 10, modified)
    }

    #[test]
    fn entry_splits_name_on_last_separator_in_lowercase() {
        let item = entry("/home/Ann/Notes/Report.TXT", false, 0);
        assert_eq!(item.name(), "Report.TXT");
        assert_eq!(&item.lower[item.name_at..], "report.txt");
    }

    #[test]
    fn name_handles_case_mapping_that_expands_in_parent_directory() {
        let item = entry("/home/İ/file.txt", false, 0);
        assert_eq!(item.name(), "file.txt");
        assert_eq!(&item.lower[item.name_at..], "file.txt");
    }

    #[test]
    fn walk_with_zero_entry_limit_returns_no_entries() {
        let root = std::env::temp_dir();
        let index = walk(&[root], 0, 1, Duration::from_secs(5));
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn recent_lists_newest_files_only() {
        let index = Index::new(
            vec![
                entry("/h/old.txt", false, 1),
                entry("/h/dir", true, 99),
                entry("/h/new.txt", false, 5),
            ],
            false,
        );
        let names: Vec<&str> = index
            .recent
            .iter()
            .map(|&i| index.entries[i].name())
            .collect();
        assert_eq!(names, ["new.txt", "old.txt"]);
    }

    /// The pre-heap algorithm, kept as a test oracle: collect every non-directory index, select
    /// the 50th, truncate, then sort. The maintained view must return the same indices.
    fn oracle_recent(entries: &[Entry]) -> Vec<usize> {
        let newest = |&a: &usize, &b: &usize| {
            entries[b]
                .modified
                .cmp(&entries[a].modified)
                .then_with(|| entries[a].path.cmp(&entries[b].path))
        };
        let mut recent: Vec<usize> = (0..entries.len()).filter(|&i| !entries[i].is_dir).collect();
        if recent.len() > RECENT_LIMIT {
            recent.select_nth_unstable_by(RECENT_LIMIT - 1, newest);
            recent.truncate(RECENT_LIMIT);
        }
        recent.sort_unstable_by(newest);
        recent
    }

    #[test]
    fn recent_matches_full_sort_oracle() {
        for len in [
            0,
            1,
            RECENT_LIMIT - 1,
            RECENT_LIMIT,
            RECENT_LIMIT + 1,
            137,
            512,
        ] {
            // Unique paths with tied mtimes, negative timestamps and interleaved directories
            // exercise the comparator (modified descending, path ascending, dirs excluded).
            let entries: Vec<Entry> = (0..len)
                .map(|i| {
                    let modified = (i as i64 * 37) % 97 - 48;
                    entry(&format!("/h/f{i:05}.txt"), i % 11 == 0, modified)
                })
                .collect();
            let expected = oracle_recent(&entries);
            let index = Index::new(entries, false);
            assert_eq!(index.recent, expected, "len={len}");
        }
    }

    #[test]
    fn stored_text_round_trips_non_utf8_and_separator_bytes() {
        let raw = Path::new(std::ffi::OsStr::from_bytes(b"/h/caf\xe9\tback\\slash.txt"));
        let text = path_text(raw);
        assert_eq!(text, "/h/caf\\xe9\\x09back\\x5cslash.txt");
        assert_eq!(
            fs_path(&text).as_os_str().as_bytes(),
            raw.as_os_str().as_bytes()
        );
        assert_eq!(path_text(Path::new("/h/plain.txt")), "/h/plain.txt");
        assert_eq!(display_text(&text), "/h/caf\\xe9\\tback\\slash.txt");
        assert_eq!(display_text("/h/plain.txt"), "/h/plain.txt");
        // A raw backslash that is not an escape stays as it is.
        assert_eq!(fs_path("/h/a\\zz").as_os_str(), "/h/a\\zz");
    }

    #[test]
    fn docs_keep_order_and_skip_missing_paths() {
        let entries = vec![
            entry("/h/old.txt", false, 1),
            entry("/h/dir", true, 99),
            entry("/h/new.txt", false, 5),
        ];
        let mut index = Index::new(entries, false);
        index.set_docs(vec![
            "/h/dir".into(),
            "/h/missing".into(),
            "/h/new.txt".into(),
            "/h/old.txt".into(),
        ]);
        assert_eq!(index.docs, vec![1, 2, 0]);
        assert_eq!(index.recent, vec![2, 0]);
    }

    #[test]
    fn empty_doc_paths_keep_recent() {
        let entries: Vec<Entry> = (0..512)
            .map(|i| entry(&format!("/h/f{i:03}.txt"), false, i64::from(i)))
            .collect();
        let mut index = Index::new(entries, false);
        index.set_docs(vec!["/h/f511.txt".into()]);
        let recent = index.recent.clone();
        index.set_docs(Vec::new());
        assert_eq!(index.docs, Vec::<usize>::new());
        assert_eq!(index.recent, recent);
        assert_eq!(index.recent, oracle_recent(&index.entries));
    }

    #[test]
    fn recent_view_stays_bounded_for_100k_entries() {
        const N: usize = 100_000;
        let entries: Vec<Entry> = (0..N)
            .map(|i| entry(&format!("/h/f{i:06}.txt"), i % 1_000 == 0, i as i64))
            .collect();
        let index = Index::new(entries, false);
        let expected: Vec<usize> = (N - RECENT_LIMIT..N).rev().collect();
        assert_eq!(index.recent, expected);
        assert!(index.recent.capacity() <= RECENT_LIMIT);
    }

    #[test]
    fn incremental_mutations_keep_positions_docs_and_recent_consistent() {
        let mut index = Index::new(
            (0..64)
                .map(|i| entry(&format!("/h/proj{i}"), false, i))
                .collect(),
            false,
        );
        index.set_docs(vec!["/h/proj63".into(), "/h/proj1".into()]);
        assert!(index.remove_tree("/h/proj1"));
        assert!(index.upsert(entry("/h/proj2", false, 100)));
        assert!(!index.upsert(entry("/h/proj2", false, 100)));
        index.publish();
        assert_eq!(index.docs, [1]); // The last entry filled the removed slot.
        assert_eq!(index.entries[index.docs[0]].path.as_ref(), "/h/proj63");
        assert_eq!(index.recent, oracle_recent(&index.entries));
        assert_eq!(index.len(), 63);
        assert!(index.positions.contains_key("/h/proj10"));
    }

    #[test]
    fn walk_respects_entry_limit_and_skips_hidden_and_symlinks() {
        let root = std::env::temp_dir().join(format!("finder-walk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("visible/deep")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("visible/a.txt"), b"abc").unwrap();
        fs::write(root.join("visible/deep/b.txt"), b"abcd").unwrap();
        fs::write(root.join(".hidden/c.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("visible"), root.join("link")).unwrap();

        let full = walk(std::slice::from_ref(&root), 100, 8, Duration::from_secs(5));
        let mut names: Vec<&str> = full.entries.iter().map(Entry::name).collect();
        names.sort_unstable();
        assert_eq!(names, ["a.txt", "b.txt", "deep", "visible"]);
        // The owned path text must equal `DirEntry::path()` exactly, including the
        // nested parent prefix, after replacing that per-entry `PathBuf` allocation.
        let paths: Vec<&str> = full
            .entries
            .iter()
            .map(|entry| entry.path.as_ref())
            .collect();
        assert!(paths.contains(&root.join("visible/a.txt").to_str().unwrap()));
        assert!(paths.contains(&root.join("visible/deep/b.txt").to_str().unwrap()));
        assert!(!full.truncated);

        let capped = walk(std::slice::from_ref(&root), 2, 8, Duration::from_secs(5));
        assert_eq!(capped.len(), 2);
        assert!(capped.truncated);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_round_trips_and_rejects_foreign_files() {
        let dir = std::env::temp_dir().join(format!("finder-cache-{}", std::process::id()));
        let path = dir.join("index.tsv");
        let index = Index::new(
            vec![entry("/h/dir", true, 3), entry("/h/x y.txt", false, 4)],
            false,
        );
        save_cache(&path, &index).unwrap();
        let loaded = load_cache(&path).unwrap();
        assert_eq!(loaded.entries, index.entries);
        fs::write(
            &path,
            format!("{CACHE_HEADER_COMPLETE}\nf\t0\t0\t/{}", "x".repeat(8192)),
        )
        .unwrap();
        assert!(load_cache(&path).is_none());
        fs::write(&path, "something else\n").unwrap();
        assert!(load_cache(&path).is_none());
        // Version 2 stored a raw backslash, which version 3 would decode as an escape: refuse it.
        fs::write(&path, "flamewm-finder-index 2\nf\t0\t0\t/h/a\\x41.txt\n").unwrap();
        assert!(load_cache(&path).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_leaves_no_temporary_file() {
        let dir = std::env::temp_dir().join(format!("finder-cache-fail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.tsv");
        // A directory at the destination makes the final rename fail after the temporary file is
        // already written, which is the shape of an ENOSPC or otherwise refused save.
        fs::create_dir(&path).unwrap();
        let index = Index::new(vec![entry("/h/x.txt", false, 4)], false);
        assert!(save_cache(&path, &index).is_err());
        assert!(!path.with_extension("tsv.tmp").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_rejects_more_than_max_entries() {
        let dir = std::env::temp_dir().join(format!("finder-cache-limit-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.tsv");
        let mut file = io::BufWriter::new(fs::File::create(&path).unwrap());
        writeln!(file, "{CACHE_HEADER_COMPLETE}").unwrap();
        for _ in 0..=MAX_ENTRIES {
            writeln!(file, "f\t0\t0\t/a").unwrap();
        }
        drop(file);
        assert!(load_cache(&path).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_path_prefers_xdg_cache_home() {
        assert_eq!(
            cache_path(Some("/c".into()), Some("/home/u".into())),
            Some(PathBuf::from("/c/flamewm-finder/index.tsv"))
        );
        assert_eq!(
            cache_path(Some(OsString::new()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.cache/flamewm-finder/index.tsv"))
        );
        assert_eq!(cache_path(None, None), None);
    }
}

/// Resident set size in KiB from `/proc/self/status`; zero where it is unavailable.
#[cfg(test)]
fn resident_kib() -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))
                .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        })
        .unwrap_or(0)
}

/// Manual benchmark over a synthetic tree. Run with
/// `FLAMEWM_FINDER_BENCH_ROOT=<dir> cargo test -p flamewm-finder bench_index -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore = "benchmark: set FLAMEWM_FINDER_BENCH_ROOT"]
fn bench_index_walk_and_first_query() {
    let Some(root) = std::env::var_os("FLAMEWM_FINDER_BENCH_ROOT") else {
        return;
    };
    let roots = vec![PathBuf::from(root)];
    let before = resident_kib();
    let started = Instant::now();
    let index = walk(&roots, MAX_ENTRIES, MAX_DEPTH, WALK_BUDGET);
    let walk_ms = started.elapsed().as_millis();
    let after = resident_kib();
    let cache = std::env::temp_dir().join(format!("finder-bench-{}.tsv", std::process::id()));
    save_cache(&cache, &index).unwrap();

    // First result on a warm start: read the cache, then rank one query, as the window does.
    let started = Instant::now();
    let cached = load_cache(&cache).unwrap();
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let query = crate::search::Query::parse("report", "/home/bench");
    let started = Instant::now();
    let hits = crate::search::rank(&cached, &query, 1_700_000_000);
    let rank_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "bench entries={} truncated={} walk_ms={walk_ms} index_rss_delta_kib={} rss_kib={after} cache_load_ms={load_ms:.2} first_query_rank_ms={rank_ms:.2} matches={}",
        index.len(),
        index.truncated,
        after.saturating_sub(before),
        hits.total
    );
    let _ = fs::remove_file(cache);
}
