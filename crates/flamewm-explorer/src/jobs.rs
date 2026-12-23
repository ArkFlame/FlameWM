//! File-operation job owner: cancellable crash-safe copy, no-replace publish,
//! verified cross-device moves, conflict policy and the undo journal.
//! All filesystem I/O runs on the worker thread; the UI only sends requests.
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{lchown, symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{
    lgetxattr, lgetxattr_query, llistxattr, llistxattr_query, lsetxattr, renameat_with,
    RenameFlags, XattrFlags, CWD,
};
use rustix::io::Errno;

use flamewm_desktop_core::paste::{check_removable, check_writable_directory};

use crate::{destination_for, duplicate_destination, validate_transfer_destination, BatchReport};

const CHUNK_FALLBACK: usize = 256 * 1024;
/// A rotating disk only reaches its throughput with large sequential requests.
const CHUNK_ROTATIONAL: usize = 1024 * 1024;
/// Flash is already past the syscall-overhead knee here.
const CHUNK_SOLID: usize = 256 * 1024;
/// Unknown or virtual device: never read more than the copy asks for.
const CHUNK_UNKNOWN: usize = 128 * 1024;
/// Guards against huge or deeply nested trees while counting on the worker.
pub const MAX_COUNT_ITEMS: u64 = 1_000_000;
pub const MAX_COUNT_DEPTH: usize = 128;
/// Operations (journal groups, not items) kept on each of the undo and redo stacks.
const MAX_UNDO: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(pub u64);
static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
impl JobId {
    pub fn next() -> Self { JobId(NEXT_JOB.fetch_add(1, Ordering::Relaxed)) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOp { Copy, Move, Trash, Rename, Duplicate, NewFolder }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState { Queued, Counting, Running, Cancelling, Completed, PartiallyFailed, Cancelled, Failed }

/// Shared cancellation flag; cloning shares the same flag.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);
impl CancellationToken {
    #[must_use] pub fn new() -> Self { Self::default() }
    pub fn cancel(&self) { self.0.store(true, Ordering::SeqCst); }
    #[must_use] pub fn is_cancelled(&self) -> bool { self.0.load(Ordering::SeqCst) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals { pub items: u64, pub bytes: u64, pub errors: u64 }

/// Where a running job reports its progress. Bytes drive the percent; the
/// current entry and finished items give the progress window its label.
/// Every `FnMut(u64)` is a `TransferSink` through the blanket impl, so simple
/// callers keep passing a byte-count closure.
pub trait TransferSink {
    fn bytes(&mut self, bytes: u64);
    fn entry(&mut self, path: &Path) { let _ = path; }
    fn item_done(&mut self) {}
}
impl<F: FnMut(u64)> TransferSink for F {
    fn bytes(&mut self, bytes: u64) { self(bytes); }
}

/// Determinate progress fields for one job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub completed_bytes: u64,
    pub total_bytes: u64,
    pub completed_items: u64,
    pub total_items: u64,
    pub error_count: u64,
}

/// What to do when the destination name already exists. Never overwrites
/// unless `Replace` is chosen explicitly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Conflict {
    #[default]
    KeepBoth,
    /// Duplicate: always a fresh `name (copy)` beside the source, never a conflict prompt.
    Duplicate,
    Skip,
    Replace,
    Cancel,
}

/// Identity of the entry an undo entry acts on, taken right after the operation
/// published it. Undo and redo refuse to act when the path now holds another object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileId {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    dir: bool,
}

impl FileId {
    /// Identity of the entry at `path` without following symlinks; `None` when its metadata
    /// is unreadable.
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            len: meta.len(),
            mtime: meta.mtime(),
            dir: meta.is_dir(),
        })
    }

    /// Directories compare by device and inode only: their mtime changes with their contents.
    fn is_same_as(&self, now: &Self) -> bool {
        let same_object = self.dev == now.dev && self.ino == now.ino;
        same_object && (self.dir || (self.len == now.len && self.mtime == now.mtime))
    }
}

/// Reversible operations recorded after success. `id` is the identity of the object at `to`
/// (or `original` for a trashed item) and is `None` when metadata could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    Moved { from: PathBuf, to: PathBuf, id: Option<FileId> },
    Created { path: PathBuf },
    Trashed { original: PathBuf, stored: PathBuf, info: PathBuf, id: Option<FileId> },
    /// A copy: undo trashes `to`; redo copies `from` to `to` again.
    Copied { from: PathBuf, to: PathBuf, id: Option<FileId> },
}

/// Bounded undo and redo stacks of operation groups. One user action (a batch, a trash, a rename) is
/// one group, so undo and redo reverse it as a whole. A new operation clears redo.
#[derive(Debug, Default)]
pub struct Journal { entries: Vec<Vec<Undo>>, redo: Vec<Vec<Undo>> }
impl Journal {
    /// Records one operation as a single group. An operation that changed nothing keeps the history as it was.
    pub fn record(&mut self, entries: impl IntoIterator<Item = Undo>) {
        let group: Vec<Undo> = entries.into_iter().collect();
        if group.is_empty() { return; }
        self.redo.clear();
        self.push_undo(group);
    }
    pub fn take_last(&mut self) -> Option<Vec<Undo>> { self.entries.pop() }
    /// Puts a group on the undo stack. Entries produced by a redo keep the redo stack.
    pub fn push_undo(&mut self, group: Vec<Undo>) {
        self.entries.push(group);
        let excess = self.entries.len().saturating_sub(MAX_UNDO);
        self.entries.drain(..excess);
    }
    pub fn push_redo(&mut self, group: Vec<Undo>) {
        self.redo.push(group);
        let excess = self.redo.len().saturating_sub(MAX_UNDO);
        self.redo.drain(..excess);
    }
    pub fn take_redo(&mut self) -> Option<Vec<Undo>> { self.redo.pop() }
    #[must_use] pub fn len(&self) -> usize { self.entries.len() }
    #[must_use] pub fn is_empty(&self) -> bool { self.entries.is_empty() }
}

/// Short noun phrase for status text, for example "move of report.pdf".
#[must_use] pub fn describe(entry: &Undo) -> String {
    // Borrowed lossy name: one formatting buffer instead of an owned String per name.
    fn name(path: &Path) -> std::borrow::Cow<'_, str> {
        path.file_name().unwrap_or_default().to_string_lossy()
    }
    match entry {
        Undo::Moved { to, .. } => format!("move of {}", name(to)),
        Undo::Created { path } => format!("new folder {}", name(path)),
        Undo::Trashed { original, .. } => format!("trash of {}", name(original)),
        Undo::Copied { to, .. } => format!("copy {}", name(to)),
    }
}

/// Status text for one journal group. A batch names its first item and its size.
#[must_use] pub fn describe_group(group: &[Undo]) -> String {
    match group {
        [] => "nothing".to_owned(),
        [only] => describe(only),
        [first, ..] => format!("{} ({} items)", describe(first), group.len()),
    }
}

pub fn journal() -> &'static Mutex<Journal> {
    static JOURNAL: OnceLock<Mutex<Journal>> = OnceLock::new();
    JOURNAL.get_or_init(|| Mutex::new(Journal::default()))
}

pub fn record(entries: impl IntoIterator<Item = Undo>) {
    if let Ok(mut journal) = journal().lock() { journal.record(entries); }
}

/// Reverse one journal entry. Every reversal refuses to overwrite. Returns the cleanup warning, if any.
pub fn undo(entry: &Undo) -> io::Result<Option<String>> {
    undo_with(entry, &mut |_| Err(io::Error::other("no Trash available"))).map(|(_, warning)| warning)
}

/// Refuses to act on `path` when it no longer holds the object recorded as `recorded`.
fn ensure_unchanged(path: &Path, recorded: Option<FileId>) -> io::Result<()> {
    let Some(recorded) = recorded else { return Ok(()) };
    if FileId::of(path).is_some_and(|now| recorded.is_same_as(&now)) {
        return Ok(());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Err(io::Error::other(format!(
        "{name} was changed or removed since the operation; left as it is"
    )))
}

/// Reverse one journal entry. `trash` moves a path to the Trash and returns the restorable entry (used for copies).
/// Returns the entry to keep on the redo stack, with the identity it now has, and the cleanup warning of a
/// reversed move: when the parked original could not be removed, it is still on disk and the warning names it.
pub fn undo_with(
    entry: &Undo,
    trash: &mut dyn FnMut(&Path) -> io::Result<Undo>,
) -> io::Result<(Undo, Option<String>)> {
    match entry {
        Undo::Moved { from, to, id } => {
            ensure_unchanged(to, *id)?;
            // A merged move empties and removes its source folder; put the folder back first.
            if let Some(parent) = from.parent() { let _ = fs::create_dir_all(parent); }
            // An undo of a cross-device move needs the copy-then-remove path; move_publish
            // stays a plain no-replace rename unless the rename reports EXDEV.
            let moved = move_publish(to, from, false, &CancellationToken::new(), &mut |_| {})?;
            let next = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(from) };
            Ok((next, moved.warning))
        }
        Undo::Created { path } => fs::remove_dir(path).map(|()| (entry.clone(), None)),
        Undo::Trashed { original, stored, info, .. } => {
            // The original folder may be gone since the trash; put it back first.
            if let Some(parent) = original.parent() { let _ = fs::create_dir_all(parent); }
            rename_into(stored, original, false)?;
            let _ = fs::remove_file(info);
            Ok((entry.clone(), None))
        }
        Undo::Copied { to, id, .. } => {
            ensure_unchanged(to, *id)?;
            trash(to).map(|_| (entry.clone(), None))
        }
    }
}

/// Re-applies an undone entry. Returns the entry to keep on the undo stack (a trashed item gets a new Trash record)
/// and the cleanup warning of a re-applied move, as in [`undo_with`].
pub fn redo_with(
    entry: &Undo,
    trash: &mut dyn FnMut(&Path) -> io::Result<Undo>,
) -> io::Result<(Undo, Option<String>)> {
    match entry {
        Undo::Moved { from, to, id } => {
            ensure_unchanged(from, *id)?;
            // Same EXDEV fallback as undo: a redo may also cross devices.
            let moved = move_publish(from, to, false, &CancellationToken::new(), &mut |_| {})?;
            let next = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(to) };
            Ok((next, moved.warning))
        }
        Undo::Created { path } => fs::create_dir(path).map(|()| (entry.clone(), None)),
        Undo::Trashed { original, id, .. } => {
            ensure_unchanged(original, *id)?;
            trash(original).map(|next| (next, None))
        }
        Undo::Copied { from, to, .. } => {
            copy_publish(from, to, false, &CancellationToken::new(), &mut |_| {})?;
            Ok((Undo::Copied { from: from.clone(), to: to.clone(), id: FileId::of(to) }, None))
        }
    }
}

/// What happened when a journal group was reversed or re-applied.
#[derive(Debug)]
pub struct Applied {
    /// Entries that went through, as their counterpart for the other stack, in recorded order.
    pub done: Vec<Undo>,
    /// Entries that did not go through, in recorded order. They stay on the stack they came from.
    pub rest: Vec<Undo>,
    /// The refusal that stopped the group, if any. The entry that raised it is in `rest`.
    pub error: Option<io::Error>,
    /// Cleanup warnings of entries that went through, e.g. a parked original that could not be removed.
    pub warnings: Vec<String>,
}

/// Reverses (`undoing`) or re-applies a whole group. Undo runs newest-first and redo runs oldest-first,
/// so the group's order is kept in both directions. Stops at the first entry that refuses, which leaves
/// a partial batch exactly as far as it got.
pub fn apply_group(group: &[Undo], undoing: bool,
    trash: &mut dyn FnMut(&Path) -> io::Result<Undo>) -> Applied {
    let len = group.len();
    let mut applied = Vec::with_capacity(len);
    let mut error = None;
    let mut warnings = Vec::new();
    let mut reached = 0;
    while reached < len {
        let index = if undoing { len - 1 - reached } else { reached };
        let result = if undoing { undo_with(&group[index], trash) } else { redo_with(&group[index], trash) };
        match result {
            Ok((next, warning)) => {
                applied.push((index, next));
                warnings.extend(warning);
            }
            Err(refusal) => { error = Some(refusal); break; }
        }
        reached += 1;
    }
    applied.sort_unstable_by_key(|(index, _)| *index);
    let done = applied.into_iter().map(|(_, next)| next).collect();
    let rest = if undoing { group[..len - reached].to_vec() } else { group[reached..].to_vec() };
    Applied { done, rest, error, warnings }
}

fn cancelled() -> io::Error { io::Error::new(io::ErrorKind::Interrupted, "cancelled") }

/// Staging entries this process is writing right now. A copy removes its entry
/// on every outcome; the registry lets a shutting-down UI make sure nothing is
/// left behind before the process exits.
struct StagingRegistry {
    entries: Mutex<Vec<PathBuf>>,
    /// Signalled whenever the last staging entry is forgotten or swept, so a
    /// closing window parks instead of polling every 10 ms.
    idle: Condvar,
}

fn staging_registry() -> &'static StagingRegistry {
    static REGISTRY: OnceLock<StagingRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| StagingRegistry {
        entries: Mutex::new(Vec::new()),
        idle: Condvar::new(),
    })
}

fn lock_staging() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    staging_registry()
        .entries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Tracks `staging` as in-progress output.
pub fn register_staging(staging: &Path) {
    lock_staging().push(staging.to_path_buf());
}

/// Stops tracking `staging` (it was published or already removed).
pub fn forget_staging(staging: &Path) {
    let empty = {
        let mut entries = lock_staging();
        entries.retain(|entry| entry != staging);
        entries.is_empty()
    };
    if empty {
        staging_registry().idle.notify_all();
    }
}

/// Removes every tracked staging entry. Returns how many existed, so the caller
/// can report whether an interrupted transfer left anything behind.
#[must_use] pub fn cleanup_staging() -> usize {
    let entries = std::mem::take(&mut *lock_staging());
    for entry in &entries {
        let _ = remove_entry(entry);
    }
    if !entries.is_empty() {
        staging_registry().idle.notify_all();
    }
    entries.len()
}

/// Waits until no staging entry is tracked or `timeout` elapses. Used when the
/// window closes: the worker observes the cancel and cleans up, and only then
/// does the process exit. The wait is woken by `forget_staging`, so a closing
/// window sleeps instead of polling.
#[must_use] pub fn await_staging_idle(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    let mut entries = lock_staging();
    loop {
        if entries.is_empty() {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        entries = staging_registry()
            .idle
            .wait_timeout(entries, deadline - now)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}

pub(crate) fn rename_into(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let flags = if replace { RenameFlags::empty() } else { RenameFlags::NOREPLACE };
    renameat_with(CWD, from, CWD, to, flags).map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
}

fn staging_path(to: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = to.file_name().map_or_else(|| "item".into(), |n| n.to_string_lossy().into_owned());
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    to.with_file_name(format!(".flamewm-part-{}-{stamp}-{seq}-{name}", std::process::id()))
}

fn remove_entry(path: &Path) -> io::Result<()> {
    if removal_fails() {
        return Err(io::Error::other("injected removal failure"));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

/// Copy chunk for the block device behind `dev`, resolved once per device from sysfs. A rotating
/// disk gains from larger sequential reads and writes; flash is saturated well below 1 MiB; an
/// unknown or virtual device keeps the smaller buffer so it never over-reads a short source.
fn chunk_for_device(dev: u64) -> usize {
    static CACHE: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock()
        && let Some(&size) = map.get(&dev)
    {
        return size;
    }
    let size = match rotational(dev) {
        Some(true) => CHUNK_ROTATIONAL,
        Some(false) => CHUNK_SOLID,
        None => CHUNK_UNKNOWN,
    };
    if let Ok(mut map) = cache.lock() {
        map.insert(dev, size);
    }
    size
}

/// `Some` when sysfs reports the device's rotational flag. A partition has no queue of its own,
/// so the search walks up from the resolved block device to the disk that owns it.
fn rotational(dev: u64) -> Option<bool> {
    let link = format!(
        "/sys/dev/block/{}:{}",
        rustix::fs::major(dev),
        rustix::fs::minor(dev)
    );
    let resolved = fs::canonicalize(link).ok()?;
    let mut dir = Some(resolved.as_path());
    while let Some(current) = dir {
        if let Ok(text) = fs::read_to_string(current.join("queue/rotational")) {
            return Some(text.trim() == "1");
        }
        dir = current.parent();
    }
    None
}

/// Chunk for a copy from `from` into directory `to`: the larger of the two devices' sizes, so a
/// spinning destination still gets large writes and a spinning source gets large reads. Falls back
/// to a fixed 256 KiB when neither device can be identified.
pub(crate) fn copy_chunk(from: &Path, to: &Path) -> usize {
    let source = fs::symlink_metadata(from).ok().map(|m| chunk_for_device(m.dev()));
    let target = to
        .parent()
        .and_then(|parent| fs::symlink_metadata(parent).ok())
        .map(|m| chunk_for_device(m.dev()));
    source
        .iter()
        .chain(target.iter())
        .copied()
        .max()
        .unwrap_or(CHUNK_FALLBACK)
}

/// What a copy must keep. A plain copy keeps content, mode and mtime. A cross-device move deletes its
/// source afterwards, so its copy also keeps extended attributes and the owner, and every write is
/// synced before the source goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyKind { Plain, MoveSource }

/// Copies into a fresh staging entry. Symlinks are recreated, never followed.
/// Permissions are preserved; hardlinks become independent copies. The returned
/// totals describe exactly what was written, so a cross-device move can verify
/// the copy without walking the destination a second time.
fn copy_tree(from: &Path, to: &Path, cancel: &CancellationToken, sink: &mut impl TransferSink,
    kind: CopyKind) -> io::Result<Totals> {
    // One transfer buffer per top-level copy: a fresh zeroed `Vec` per file was the largest
    // allocation cost when copying trees of many small files. It is filled on first use, so a
    // directory-only copy allocates nothing. The size follows the block devices involved.
    let mut walk = CopyWalk { buffer: Vec::new(), chunk: copy_chunk(from, to), totals: Totals::default(), kind };
    copy_tree_with(from, to, cancel, sink, &mut walk, 0)?;
    Ok(walk.totals)
}

/// State shared by every level of one `copy_tree` walk.
struct CopyWalk {
    buffer: Vec<u8>,
    chunk: usize,
    totals: Totals,
    kind: CopyKind,
}

/// Carries over what a cross-device move would otherwise lose: every extended attribute (ACLs, file
/// capabilities, `SELinux` labels, user attributes) and the owner. A refusal is an error, so the move
/// keeps its source. Never follows a symlink.
fn keep_metadata(from: &Path, to: &Path, meta: &fs::Metadata) -> io::Result<()> {
    copy_xattrs(from, to).map_err(|error| io::Error::new(error.kind(), format!(
        "{}: extended attributes could not be kept: {error}", from.display())))?;
    lchown(to, Some(meta.uid()), Some(meta.gid())).map_err(|error| io::Error::new(error.kind(), format!(
        "{}: owner could not be kept: {error}", from.display())))
}

fn copy_xattrs(from: &Path, to: &Path) -> io::Result<()> {
    let names_len = match llistxattr_query(from) {
        Ok(len) => len,
        // A filesystem without extended attributes has none to lose.
        Err(error) if error == Errno::NOTSUP => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if names_len == 0 { return Ok(()); }
    let mut names = vec![0_u8; names_len];
    let used = llistxattr(from, &mut names[..])?;
    for name in names[..used].split(|byte| *byte == 0).filter(|name| !name.is_empty()) {
        let name = OsStr::from_bytes(name);
        let mut value = vec![0_u8; lgetxattr_query(from, name)?];
        let read = lgetxattr(from, name, &mut value[..])?;
        lsetxattr(to, name, &value[..read], XattrFlags::empty())?;
    }
    Ok(())
}

fn copy_tree_with(from: &Path, to: &Path, cancel: &CancellationToken,
    sink: &mut impl TransferSink, walk: &mut CopyWalk, depth: usize) -> io::Result<()> {
    // Same bound the counting pass applies: recursion depth stays bounded, so a hostile tree
    // cannot overflow the worker stack.
    if depth > MAX_COUNT_DEPTH { return Err(io::Error::other("tree too large or too deep to transfer")); }
    if cancel.is_cancelled() { return Err(cancelled()); }
    let meta = fs::symlink_metadata(from)?;
    walk.totals.items += 1;
    let keep = walk.kind == CopyKind::MoveSource;
    if meta.file_type().is_symlink() {
        symlink(fs::read_link(from)?, to)?;
        return if keep { keep_metadata(from, to, &meta) } else { Ok(()) };
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        // Reuse one path buffer per side instead of `join`ing two fresh `PathBuf`s per child.
        let mut from_child = from.to_path_buf();
        let mut to_child = to.to_path_buf();
        for child in fs::read_dir(from)? {
            let child = child?;
            from_child.push(child.file_name());
            to_child.push(child.file_name());
            copy_tree_with(&from_child, &to_child, cancel, sink, walk, depth + 1)?;
            from_child.pop();
            to_child.pop();
        }
        // Children are written, so the directory mtime is final: restore the source one (best effort).
        // A cross-device move deletes the source right after, so this directory is flushed last, once its
        // owner, attributes and mode are set. The handle is opened while the mode still allows reading it.
        let dir = File::open(to);
        if let Ok(dir) = &dir {
            let _ = meta.modified().and_then(|modified| dir.set_modified(modified));
        }
        if keep { keep_metadata(from, to, &meta)?; }
        fs::set_permissions(to, meta.permissions())?;
        return match dir {
            Ok(dir) if keep => dir.sync_all(),
            Err(error) if keep => Err(error),
            _ => Ok(()),
        };
    }
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "not a regular file"));
    }
    if walk.buffer.len() != walk.chunk { walk.buffer.resize(walk.chunk, 0); }
    let mut input = File::open(from)?;
    let mut output = fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    let mut written = 0_u64;
    loop {
        if cancel.is_cancelled() { return Err(cancelled()); }
        // Like `io::copy`: a signal-interrupted read is retried rather than failing the copy.
        let len = match input.read(&mut walk.buffer[..]) {
            Ok(len) => len,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if len == 0 { break; }
        output.write_all(&walk.buffer[..len])?;
        sink.bytes(len as u64);
        written += len as u64;
    }
    // Best effort: a copy keeps the source modification time like `cp -p` (sorting, backups, builds).
    if let Ok(modified) = meta.modified() {
        let _ = output.set_modified(modified);
    }
    // A cross-device move flushes last, once owner, attributes and mode are set, so the flush covers them.
    if keep { keep_metadata(from, to, &meta)?; }
    fs::set_permissions(to, meta.permissions())?;
    if keep { output.sync_all()?; }
    walk.totals.bytes += written;
    Ok(())
}

/// Atomically publish a staging entry. `replace=false` uses renameat2(NOREPLACE)
/// so a path created after the existence check is never overwritten.
fn publish(staging: &Path, to: &Path, replace: bool) -> io::Result<()> {
    rename_into(staging, to, replace)
}

/// Flushes the directory entries of `path`'s parent, so a rename or create in it survives a power loss.
fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    File::open(parent)?.sync_all()
}

/// Copy `from` to `to` through a unique same-directory staging entry.
/// Staging is removed on every failure or cancellation.
pub fn copy_publish(from: &Path, to: &Path, replace: bool, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<()> {
    copy_publish_counting(from, to, replace, cancel, sink).map(|_| ())
}

/// Refuses a directory copy or move whose destination lies inside the source, by path or through a
/// symlink alias: the walk would otherwise keep copying its own staging output.
fn reject_into_self(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from).is_ok_and(|m| m.is_dir()) {
        if to.starts_with(from) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "cannot copy a directory into itself"));
        }
        // Reject symlink aliases of descendants before creating output.
        if let (Ok(source), Some(parent)) = (fs::canonicalize(from), to.parent())
            && fs::canonicalize(parent).is_ok_and(|dp| dp.starts_with(&source)) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput,
                    "cannot copy a directory into itself through a symlink"));
            }
    }
    Ok(())
}

/// `copy_publish` that also returns what was written, for verification without a re-walk.
fn copy_publish_counting(from: &Path, to: &Path, replace: bool, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<Totals> {
    reject_into_self(from, to)?;
    let staging = staging_path(to);
    register_staging(&staging);
    let result = copy_tree(from, &staging, cancel, sink, CopyKind::Plain)
        .and_then(|totals| publish(&staging, to, replace).map(|()| totals));
    forget_staging(&staging);
    if result.is_err() {
        let _ = remove_entry(&staging);
    }
    result
}

/// An item that reached its destination. `warning` is set when a cleanup after the publish failed, and
/// names the source-side path that was left behind; the item still counts as moved.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub warning: Option<String>,
}

// Test seams, per thread: `FORCE_CROSS_DEVICE` takes the copy-then-remove path on one filesystem,
// `FAIL_REMOVE` makes every entry removal fail. Absent from release builds.
#[cfg(test)]
thread_local! {
    static FORCE_CROSS_DEVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_REMOVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn forced_cross_device() -> bool { FORCE_CROSS_DEVICE.with(std::cell::Cell::get) }
#[cfg(not(test))]
fn forced_cross_device() -> bool { false }

#[cfg(test)]
fn removal_fails() -> bool { FAIL_REMOVE.with(std::cell::Cell::get) }
#[cfg(not(test))]
fn removal_fails() -> bool { false }

/// Same-filesystem rename is atomic. Cross-device moves copy, verify the copy
/// against the source manifest, and only then delete the source. An `Err` means the item is still at
/// `from`, except when restoring it after a failed publish also failed: the error then names the path
/// where the original was kept. An `Ok` means it is at `to`, even when `Moved::warning` is set.
pub fn move_publish(from: &Path, to: &Path, replace: bool, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<Moved> {
    if forced_cross_device() {
        return cross_device_move(from, to, replace, cancel, sink);
    }
    match rename_into(from, to, replace) {
        Ok(()) => Ok(Moved::default()),
        Err(error) if error.raw_os_error() == Some(Errno::XDEV.raw_os_error()) => {
            cross_device_move(from, to, replace, cancel, sink)
        }
        Err(error) => Err(error),
    }
}

/// Cross-device move. Refused before any copy when the source could not be unlinked afterwards.
/// Otherwise: copy under a staging name, verify counts, park the source under a hidden name beside
/// it (the point of no return for the source), publish the verified copy, then delete the parked
/// original. A failure or cancellation before the publish restores the source and discards the copy.
/// Once the copy is published, every later failure keeps it at `to` and is reported as a warning.
pub(crate) fn cross_device_move(from: &Path, to: &Path, replace: bool, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<Moved> {
    reject_into_self(from, to)?;
    let refused = |message: String| io::Error::new(io::ErrorKind::PermissionDenied, message);
    if let Some(parent) = to.parent() {
        check_writable_directory(parent).map_err(refused)?;
    }
    check_removable(from).map_err(refused)?;
    let staging = staging_path(to);
    let parked = staging_path(from);
    register_staging(&staging);
    let committed = copy_and_verify(from, &staging, cancel, sink)
        .and_then(|before| rename_into(from, &parked, false).map(|()| before).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", from.display()))
        }))
        .and_then(|before| publish(&staging, to, replace).map(|()| before).map_err(|error| {
            match rename_into(&parked, from, false) {
                Ok(()) => error,
                Err(restore) => io::Error::new(error.kind(), format!(
                    "{error}; original kept at {}: {restore}", parked.display())),
            }
        }));
    forget_staging(&staging);
    let before = match committed {
        Ok(before) => before,
        Err(error) => {
            let _ = remove_entry(&staging);
            return Err(error);
        }
    };
    // The published copy's entry and the park must reach the disk before the original is deleted; a
    // power loss must not leave the source gone while the copy is not durable. A failed flush keeps the
    // original, like a changed source does below.
    let flushed = sync_parent(to).and_then(|()| sync_parent(from));
    // A process that held the source open can still have written to it between the verification and
    // the park. The copy is already published, so keep the parked original instead of deleting it.
    let unchanged = parked_unchanged(tree_fingerprint(&parked, cancel), before);
    // The copy is at `to` from here on, so these are warnings: returning `Err` would hide the move from
    // the journal and the cut clipboard while the destination already holds it.
    let kept = match (flushed, unchanged) {
        (Err(error), _) => Some(format!(
            "moved to {}, but it could not be flushed to disk ({error}); the original is kept at {}",
            to.display(), parked.display())),
        (Ok(()), false) => Some(format!(
            "moved to {}, but the original changed or could not be re-checked; it is kept at {}",
            to.display(), parked.display())),
        (Ok(()), true) => None,
    };
    if let Some(warning) = kept {
        return Ok(Moved { warning: Some(warning) });
    }
    let warning = remove_entry(&parked).err().map(|error| format!(
        "moved to {}, but the original could not be removed; it is kept at {}: {error}",
        to.display(), parked.display()));
    Ok(Moved { warning })
}

/// Whether the parked original still matches `before`. A re-walk that did not finish (cancelled, or an
/// unreadable entry) proves nothing, so it counts as a change and the original is kept.
fn parked_unchanged(after: io::Result<u64>, before: u64) -> bool {
    matches!(after, Ok(now) if now == before)
}

/// Order-independent fingerprint of every entry under `root` (path, size, mtime, inode, ctime, without following
/// symlinks). Two walks differ when any file was rewritten, added, removed or touched in between,
/// including nested ones that leave the root's own mtime alone. Unreadable entries are an error.
fn tree_fingerprint(root: &Path, cancel: &CancellationToken) -> io::Result<u64> {
    use std::hash::{Hash, Hasher};
    use std::os::unix::fs::MetadataExt;
    let mut sum = 0u64;
    let mut items = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        if cancel.is_cancelled() { return Err(cancelled()); }
        items += 1;
        if items > MAX_COUNT_ITEMS {
            return Err(io::Error::other("tree too large to verify"));
        }
        let meta = fs::symlink_metadata(&path)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        // Relative to the root, so the same tree fingerprints equal before and after it is renamed.
        let rel = path.strip_prefix(root).unwrap_or(path.as_path());
        rel.hash(&mut hasher);
        meta.len().hash(&mut hasher);
        meta.modified().ok().hash(&mut hasher);
        // ino and ctime catch a rewrite that restores size and mtime. A rename keeps the inode but
        // bumps the renamed root's own ctime, so only entries below the root contribute it.
        meta.ino().hash(&mut hasher);
        if !rel.as_os_str().is_empty() {
            (meta.ctime(), meta.ctime_nsec()).hash(&mut hasher);
        }
        sum = sum.wrapping_add(hasher.finish());
        if meta.is_dir() {
            for child in fs::read_dir(&path)? {
                pending.push(child?.path());
            }
        }
    }
    Ok(sum)
}

/// Copies `from` into `staging` and checks the copy's counts against a fresh walk of the source. The
/// source tree's fingerprint must also be unchanged, so a file rewritten, added or removed anywhere
/// in it while the copy ran refuses the move (the source is kept). Still not content identity: a
/// rewrite that also resets ctime (clock change) is not caught. Returns the verified fingerprint so
/// the caller can check the source again after parking it.
fn copy_and_verify(from: &Path, staging: &Path, cancel: &CancellationToken,
    sink: &mut impl TransferSink) -> io::Result<u64> {
    let before = tree_fingerprint(from, cancel)?;
    let copied = copy_tree(from, staging, cancel, sink, CopyKind::MoveSource)?;
    let want = count_tree(from, cancel)?;
    if want.errors != 0 || want != copied || tree_fingerprint(from, cancel)? != before {
        return Err(io::Error::other("copy verification failed; source kept"));
    }
    Ok(before)
}

/// Counts items and bytes without following symlinks. Unreadable entries are
/// counted as errors; cancellation and size/depth guards abort the count.
pub fn count_tree(path: &Path, cancel: &CancellationToken) -> io::Result<Totals> {
    let meta = fs::symlink_metadata(path)?;
    let mut totals = Totals::default();
    count_meta(path, &meta, 0, cancel, &mut totals)?;
    Ok(totals)
}

fn count_into(path: &Path, depth: usize, cancel: &CancellationToken, totals: &mut Totals) -> io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(path) else { totals.errors += 1; return Ok(()); };
    count_meta(path, &meta, depth, cancel, totals)
}

fn count_meta(path: &Path, meta: &fs::Metadata, depth: usize, cancel: &CancellationToken,
    totals: &mut Totals) -> io::Result<()> {
    if cancel.is_cancelled() { return Err(cancelled()); }
    if totals.items >= MAX_COUNT_ITEMS || depth > MAX_COUNT_DEPTH {
        return Err(io::Error::other("tree too large or too deep to transfer"));
    }
    totals.items += 1;
    if meta.file_type().is_symlink() { return Ok(()); }
    if meta.is_dir() {
        match fs::read_dir(path) {
            Ok(children) => {
                // One path buffer per level, reused across every child instead of a fresh PathBuf.
                let mut child_path = path.to_path_buf();
                for child in children {
                    match child {
                        Ok(child) => {
                            child_path.push(child.file_name());
                            count_into(&child_path, depth + 1, cancel, totals)?;
                            child_path.pop();
                        }
                        Err(_) => totals.errors += 1,
                    }
                }
            }
            Err(_) => totals.errors += 1,
        }
    } else if meta.is_file() {
        totals.bytes += meta.len();
    }
    Ok(())
}

/// Total of several top-level sources; a failed source counts as one error.
/// A multi-item selection is walked by up to four threads, so the pre-transfer
/// size pass (the progress total) no longer serialises a whole batch behind one
/// core's stat loop.
#[must_use] pub fn count_sources(sources: &[PathBuf], cancel: &CancellationToken) -> Totals {
    if sources.len() <= 1 {
        let mut sum = Totals::default();
        for source in sources {
            match count_tree(source, cancel) {
                Ok(t) => { sum.items += t.items; sum.bytes += t.bytes; sum.errors += t.errors; }
                Err(_) => sum.errors += 1,
            }
        }
        return sum;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = sources.len().min(4);
    let parts = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            handles.push(scope.spawn(|| {
                let mut local = Totals::default();
                loop {
                    if cancel.is_cancelled() { break; }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(source) = sources.get(index) else { break };
                    match count_tree(source, cancel) {
                        Ok(t) => { local.items += t.items; local.bytes += t.bytes; local.errors += t.errors; }
                        Err(_) => local.errors += 1,
                    }
                }
                local
            }));
        }
        handles
            .into_iter()
            // A panicked counter thread reports one error instead of silently dropping its share of the total.
            .map(|handle| handle.join().unwrap_or(Totals { errors: 1, ..Totals::default() }))
            .collect::<Vec<Totals>>()
    });
    let mut sum = Totals::default();
    for part in parts {
        sum.items += part.items;
        sum.bytes += part.bytes;
        sum.errors += part.errors;
    }
    sum
}

/// Whether a batch needs its byte total before it runs. A move whose sources all sit on the destination
/// device is one rename per top-level source, so no tree is read and the walk is skipped. A copy, a
/// cross-device move, a move onto a folder that already exists in the destination (a merge walks that
/// tree), or a source or destination that cannot be stat'ed still needs the count.
#[must_use] pub fn batch_needs_count(sources: &[PathBuf], directory: &Path, move_it: bool) -> bool {
    if !move_it { return true; }
    let Ok(destination) = fs::metadata(directory) else { return true };
    sources.iter().any(|source| {
        let merges = source.file_name().is_none_or(|name| {
            fs::symlink_metadata(directory.join(name)).is_ok_and(|meta| meta.is_dir())
        });
        merges || !fs::symlink_metadata(source).is_ok_and(|meta| meta.dev() == destination.dev())
    })
}

/// Kind of the entry at a path, read without following symlinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Missing,
    Dir,
    /// A regular file, a symlink or any other non-directory entry.
    Leaf,
}

/// What happens when a source entry meets an entry already at its destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collision {
    /// Nothing is at the destination: publish with no-replace.
    Place,
    /// Directory onto directory: merge the children, whatever the policy.
    Merge,
    /// Publish under a fresh `name (n)` name.
    KeepBoth,
    /// Publish over an existing file or symlink (the Replace policy only).
    ReplaceFile,
    Skip,
    Cancel,
    /// Folder against file, or file against folder, under Replace: neither side is destroyed.
    TypeMismatch,
}

/// Pure decision for one source entry. Directory onto directory always merges;
/// the conflict policy only decides what happens to file-level collisions.
#[must_use] pub fn plan_collision(source: EntryKind, dest: EntryKind, conflict: Conflict) -> Collision {
    use EntryKind::{Dir, Leaf, Missing};
    match (source, dest) {
        (Missing, _) | (_, Missing) => Collision::Place,
        (Dir, Dir) => Collision::Merge,
        (Leaf, Leaf) => match conflict {
            Conflict::Replace => Collision::ReplaceFile,
            Conflict::Skip => Collision::Skip,
            Conflict::Cancel => Collision::Cancel,
            Conflict::KeepBoth | Conflict::Duplicate => Collision::KeepBoth,
        },
        (Dir, Leaf) | (Leaf, Dir) => match conflict {
            Conflict::Skip => Collision::Skip,
            Conflict::Cancel => Collision::Cancel,
            Conflict::Replace => Collision::TypeMismatch,
            Conflict::KeepBoth | Conflict::Duplicate => Collision::KeepBoth,
        },
    }
}

/// Kind of the entry at `path`; a symlink is never a directory here, so it is never followed.
#[must_use] pub fn entry_kind(path: &Path) -> EntryKind {
    match fs::symlink_metadata(path) {
        Err(_) => EntryKind::Missing,
        Ok(meta) if meta.is_dir() => EntryKind::Dir,
        Ok(_) => EntryKind::Leaf,
    }
}

fn type_mismatch(source: &Path, dest: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, format!(
        "{} and {} differ in type (file or folder); neither was replaced", source.display(), dest.display()))
}

/// Merges the children of directory `from` into the existing directory `to`.
/// Per-child errors are recorded and the walk continues; cancellation stops it.
/// How a merge places children: a move or a copy, and the collision policy.
#[derive(Clone, Copy)]
struct MergeMode {
    move_it: bool,
    conflict: Conflict,
}

fn merge_children(from: &Path, to: &Path, mode: MergeMode,
    cancel: &CancellationToken, sink: &mut impl TransferSink, report: &mut BatchReport, depth: usize) -> io::Result<()> {
    for child in fs::read_dir(from)? {
        if cancel.is_cancelled() { report.cancelled = true; break; }
        let source = match child {
            Ok(child) => child.path(),
            Err(error) => { report.record(from, Err(error)); continue; }
        };
        if let Err(error) = merge_entry(&source, to, mode, cancel, sink, report, depth) {
            if cancel.is_cancelled() { report.cancelled = true; break; }
            report.record(&source, Err(error));
        }
    }
    Ok(())
}

/// Places one child of a merged folder into `into`, resolving its collision by `plan_collision`.
fn merge_entry(source: &Path, into: &Path, mode: MergeMode,
    cancel: &CancellationToken, sink: &mut impl TransferSink, report: &mut BatchReport, depth: usize) -> io::Result<()> {
    let MergeMode { move_it, conflict } = mode;
    let name = source.file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source has no file name"))?;
    let mut dest = into.join(name);
    let mut replace = false;
    match plan_collision(entry_kind(source), entry_kind(&dest), conflict) {
        Collision::Merge => return merge_directory(source, &dest, mode, cancel, sink, report, depth + 1),
        Collision::Place => {}
        Collision::KeepBoth => dest = destination_for(source, into),
        Collision::ReplaceFile => replace = true,
        Collision::Skip => { report.skipped += 1; return Ok(()); }
        Collision::Cancel => { cancel.cancel(); return Err(cancelled()); }
        Collision::TypeMismatch => return Err(type_mismatch(source, &dest)),
    }
    sink.entry(source);
    if move_it {
        report.warnings.extend(move_publish(source, &dest, replace, cancel, sink)?.warning);
    } else {
        copy_publish(source, &dest, replace, cancel, sink)?;
    }
    // A Replace destroyed the entry that was at `dest`; undoing would only empty the destination.
    if !replace {
        let id = FileId::of(&dest);
        report.undo.push(if move_it {
            Undo::Moved { from: source.to_path_buf(), to: dest, id }
        } else {
            Undo::Copied { from: source.to_path_buf(), to: dest, id }
        });
    }
    report.completed += 1;
    sink.item_done();
    Ok(())
}

/// Merges directory `from` into the existing directory `to`. For a move, the
/// source folder is removed only after every child was handled; anything skipped
/// or failed stays in the source on purpose.
fn merge_directory(from: &Path, to: &Path, mode: MergeMode,
    cancel: &CancellationToken, sink: &mut impl TransferSink, report: &mut BatchReport, depth: usize) -> io::Result<()> {
    // Same bound as the count pass and the copy walk: a merge recurses through nested
    // destination folders, so an arbitrarily deep tree must not overflow the stack.
    if depth > MAX_COUNT_DEPTH {
        return Err(io::Error::other("tree too large or too deep to transfer"));
    }
    merge_children(from, to, mode, cancel, sink, report, depth)?;
    if mode.move_it && !report.cancelled {
        match fs::remove_dir(from) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// `Done` carries the journal entry and any cleanup warning of a moved item.
enum Step { Done(Option<Undo>, Option<String>), Skipped, Merged(BatchReport) }

fn transfer_one(source: &Path, directory: &Path, move_it: bool, conflict: Conflict,
    cancel: &CancellationToken, sink: &mut impl TransferSink) -> io::Result<Step> {
    if move_it && source.parent() == Some(directory) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "source already in destination folder"));
    }
    validate_transfer_destination(source, directory)?;
    let name = source.file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source has no file name"))?;
    let mut dest = directory.join(name);
    let mut replace = false;
    let collision = if conflict == Conflict::Duplicate {
        dest = duplicate_destination(source, directory);
        Collision::Place
    } else if dest == source {
        // Copy into the folder it already lives in: never merge a folder into itself.
        match conflict {
            Conflict::KeepBoth => Collision::KeepBoth,
            Conflict::Skip => Collision::Skip,
            Conflict::Cancel => Collision::Cancel,
            Conflict::Replace | Conflict::Duplicate => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "cannot overwrite source"));
            }
        }
    } else {
        plan_collision(entry_kind(source), entry_kind(&dest), conflict)
    };
    match collision {
        Collision::Place => {}
        Collision::KeepBoth => dest = destination_for(source, directory),
        Collision::ReplaceFile => replace = true,
        Collision::Skip => return Ok(Step::Skipped),
        Collision::Cancel => { cancel.cancel(); return Err(cancelled()); }
        Collision::TypeMismatch => return Err(type_mismatch(source, &dest)),
        Collision::Merge => {
            let mut report = BatchReport::default();
            if let Err(error) = merge_directory(source, &dest, MergeMode { move_it, conflict }, cancel, sink, &mut report, 0) {
                report.record(source, Err(error));
            }
            return Ok(Step::Merged(report));
        }
    }
    if dest == source {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "cannot overwrite source"));
    }
    sink.entry(source);
    let warning = if move_it {
        move_publish(source, &dest, replace, cancel, sink)?.warning
    } else {
        copy_publish(source, &dest, replace, cancel, sink)?;
        None
    };
    // A Replace destroyed the entry that was at `dest`, so reversing this step would only empty the
    // destination; a replaced transfer is not journaled.
    let undo = (!replace).then(|| {
        let id = FileId::of(&dest);
        if move_it {
            Undo::Moved { from: source.to_path_buf(), to: dest, id }
        } else {
            Undo::Copied { from: source.to_path_buf(), to: dest, id }
        }
    });
    Ok(Step::Done(undo, warning))
}

/// Transfers every source, continuing past per-item errors. A cancelled batch
/// stops before the next item and leaves no staging entries behind.
pub fn transfer_batch_with(sources: &[PathBuf], directory: &Path, move_it: bool, conflict: Conflict,
    cancel: &CancellationToken, sink: &mut impl TransferSink) -> BatchReport {
    let mut outcome = BatchReport::default();
    for (index, source) in sources.iter().enumerate() {
        if cancel.is_cancelled() {
            outcome.cancelled = true;
            outcome.unmoved.extend_from_slice(&sources[index..]);
            break;
        }
        match transfer_one(source, directory, move_it, conflict, cancel, sink) {
            Ok(Step::Done(undo, warning)) => {
                outcome.completed += 1;
                outcome.undo.extend(undo);
                outcome.warnings.extend(warning);
                sink.item_done();
            }
            Ok(Step::Skipped) => {
                outcome.skipped += 1;
                outcome.unmoved.push(source.clone());
            }
            Ok(Step::Merged(report)) => {
                // A folder that kept anything (failed, skipped or cancelled inside) is still a source left behind.
                if report.failed > 0 || report.skipped > 0 || report.cancelled {
                    outcome.unmoved.push(source.clone());
                }
                outcome.append(report);
                if outcome.cancelled {
                    outcome.unmoved.extend_from_slice(&sources[index + 1..]);
                    break;
                }
                sink.item_done();
            }
            Err(error) => {
                if cancel.is_cancelled() {
                    outcome.cancelled = true;
                    outcome.unmoved.extend_from_slice(&sources[index..]);
                    break;
                }
                outcome.record(source, Err(error));
                outcome.unmoved.push(source.clone());
            }
        }
    }
    outcome
}

/// Drop policy: move within one filesystem, copy across devices, Ctrl forces copy.
pub fn transfer_drop_batch_with(sources: &[PathBuf], directory: &Path, force_copy: bool,
    cancel: &CancellationToken, sink: &mut impl TransferSink) -> BatchReport {
    use std::os::unix::fs::MetadataExt;
    let destination_device = fs::metadata(directory).ok().map(|m| m.dev());
    let mut result = BatchReport::default();
    for source in sources {
        if cancel.is_cancelled() { result.cancelled = true; break; }
        let source_device = fs::symlink_metadata(source).ok().map(|m| m.dev());
        let should_move = source_device.zip(destination_device)
            .is_some_and(|(src, dst)| crate::drop_moves(force_copy, src, dst));
        result.append(transfer_batch_with(std::slice::from_ref(source), directory, should_move,
            Conflict::KeepBoth, cancel, sink));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!("flamewm-jobs-{tag}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }
        fn path(&self) -> &Path { &self.0 }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            // Restore traversal permissions a test may have removed before cleanup.
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn same_device_move_skips_the_count_and_copies_still_count() {
        let scratch = Scratch::new("needs-count");
        let src = scratch.path().join("src");
        let dst = scratch.path().join("dst");
        fs::create_dir_all(src.join("tree")).unwrap();
        fs::write(src.join("tree/f"), b"x").unwrap();
        fs::create_dir(&dst).unwrap();
        let sources = vec![src.join("tree")];
        // Both sit under one scratch directory, so they share a device: a move is a rename and needs no walk.
        assert!(!batch_needs_count(&sources, &dst, true));
        assert!(batch_needs_count(&sources, &dst, false));
        // A source or destination that cannot be stat'ed is not proven local, so it still counts.
        assert!(batch_needs_count(&[src.join("missing")], &dst, true));
        assert!(batch_needs_count(&sources, &scratch.path().join("absent"), true));
        // A folder that would merge into an entry already in the destination walks that tree.
        fs::create_dir_all(dst.join("tree")).unwrap();
        assert!(batch_needs_count(&sources, &dst, true));
    }

    fn staging_left(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".flamewm-part-")).count()
    }

    #[test]
    fn nested_tree_copies_symlinks_without_following_and_counts_match() {
        let scratch = Scratch::new("tree");
        let src = scratch.path().join("a");
        fs::create_dir_all(src.join("b")).unwrap();
        fs::write(src.join("b/c.txt"), b"hello").unwrap();
        fs::set_permissions(src.join("b/c.txt"), fs::Permissions::from_mode(0o640)).unwrap();
        symlink("b", src.join("link")).unwrap();
        symlink(".", src.join("loop")).unwrap();

        let cancel = CancellationToken::new();
        let totals = count_tree(&src, &cancel).unwrap();
        assert_eq!(totals, Totals { items: 5, bytes: 5, errors: 0 });

        let dest_dir = scratch.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false,
            Conflict::KeepBoth, &cancel, &mut |_| {});
        assert_eq!((outcome.completed, outcome.failed), (1, 0), "{outcome:?}");
        let copied = dest_dir.join("a");
        assert_eq!(fs::read_link(copied.join("link")).unwrap(), PathBuf::from("b"));
        assert_eq!(fs::read_link(copied.join("loop")).unwrap(), PathBuf::from("."));
        assert_eq!(fs::read(copied.join("b/c.txt")).unwrap(), b"hello");
        assert_eq!(fs::metadata(copied.join("b/c.txt")).unwrap().mode() & 0o777, 0o640);
        assert_eq!(staging_left(&dest_dir), 0);
        assert_eq!(fs::read(src.join("b/c.txt")).unwrap(), b"hello");
    }

    #[test]
    fn collision_policies_never_overwrite_unless_replace_is_chosen() {
        let scratch = Scratch::new("collide");
        let src = scratch.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("x"), b"new").unwrap();
        let cancel = CancellationToken::new();
        let source = vec![src.join("x")];

        let keep = scratch.path().join("keep");
        fs::create_dir_all(&keep).unwrap();
        fs::write(keep.join("x"), b"old").unwrap();
        let outcome = transfer_batch_with(&source, &keep, false, Conflict::KeepBoth, &cancel, &mut |_| {});
        assert_eq!(outcome.completed, 1);
        assert_eq!(fs::read(keep.join("x")).unwrap(), b"old");
        assert_eq!(fs::read(keep.join("x (2)")).unwrap(), b"new");

        let skip = scratch.path().join("skip");
        fs::create_dir_all(&skip).unwrap();
        fs::write(skip.join("x"), b"old").unwrap();
        let outcome = transfer_batch_with(&source, &skip, false, Conflict::Skip, &cancel, &mut |_| {});
        assert_eq!((outcome.completed, outcome.skipped, outcome.failed), (0, 1, 0));
        assert_eq!(fs::read(skip.join("x")).unwrap(), b"old");

        let cancel_dir = scratch.path().join("cancel");
        fs::create_dir_all(&cancel_dir).unwrap();
        fs::write(cancel_dir.join("x"), b"old").unwrap();
        let outcome = transfer_batch_with(&source, &cancel_dir, false, Conflict::Cancel, &CancellationToken::new(), &mut |_| {});
        assert!(outcome.cancelled);
        assert_eq!(fs::read(cancel_dir.join("x")).unwrap(), b"old");
        assert_eq!(outcome.completed, 0);

        let replace = scratch.path().join("replace");
        fs::create_dir_all(&replace).unwrap();
        fs::write(replace.join("x"), b"old").unwrap();
        let outcome = transfer_batch_with(&source, &replace, false, Conflict::Replace, &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.completed, 1);
        assert_eq!(fs::read(replace.join("x")).unwrap(), b"new");
    }

    #[test]
    fn plan_collision_merges_folders_and_applies_policy_only_to_files() {
        use EntryKind::{Dir, Leaf, Missing};
        assert_eq!(plan_collision(Dir, Dir, Conflict::Skip), Collision::Merge);
        assert_eq!(plan_collision(Dir, Dir, Conflict::Replace), Collision::Merge);
        assert_eq!(plan_collision(Dir, Dir, Conflict::KeepBoth), Collision::Merge);
        assert_eq!(plan_collision(Leaf, Leaf, Conflict::Replace), Collision::ReplaceFile);
        assert_eq!(plan_collision(Leaf, Leaf, Conflict::Skip), Collision::Skip);
        assert_eq!(plan_collision(Leaf, Leaf, Conflict::KeepBoth), Collision::KeepBoth);
        assert_eq!(plan_collision(Leaf, Leaf, Conflict::Cancel), Collision::Cancel);
        assert_eq!(plan_collision(Dir, Leaf, Conflict::Replace), Collision::TypeMismatch);
        assert_eq!(plan_collision(Leaf, Dir, Conflict::Replace), Collision::TypeMismatch);
        assert_eq!(plan_collision(Dir, Leaf, Conflict::Skip), Collision::Skip);
        assert_eq!(plan_collision(Leaf, Dir, Conflict::KeepBoth), Collision::KeepBoth);
        assert_eq!(plan_collision(Dir, Missing, Conflict::Replace), Collision::Place);
    }

    #[test]
    fn copy_merges_folder_into_existing_folder_and_keeps_destination_only_entries() {
        let scratch = Scratch::new("merge-copy");
        let src = scratch.path().join("src/photos");
        fs::create_dir_all(src.join("2024/jan")).unwrap();
        fs::write(src.join("a.txt"), b"new-a").unwrap();
        fs::write(src.join("2024/jan/b.txt"), b"new-b").unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir_all(dest.join("photos/2024/feb")).unwrap();
        fs::write(dest.join("photos/a.txt"), b"old-a").unwrap();
        fs::write(dest.join("photos/keep.txt"), b"keep").unwrap();
        fs::write(dest.join("photos/2024/feb/f.txt"), b"feb").unwrap();

        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::Replace,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        let merged = dest.join("photos");
        assert_eq!(fs::read(merged.join("a.txt")).unwrap(), b"new-a");
        assert_eq!(fs::read(merged.join("keep.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(merged.join("2024/feb/f.txt")).unwrap(), b"feb");
        assert_eq!(fs::read(merged.join("2024/jan/b.txt")).unwrap(), b"new-b");
        assert_eq!(fs::read(src.join("a.txt")).unwrap(), b"new-a");
        assert_eq!(staging_left(&merged), 0);
    }

    #[test]
    fn cancel_mid_merge_stops_and_leaves_no_partial_child() {
        let scratch = Scratch::new("merge-cancel");
        let src = scratch.path().join("src/album");
        fs::create_dir_all(&src).unwrap();
        for name in ["a.bin", "b.bin", "c.bin"] {
            fs::write(src.join(name), vec![7_u8; 4096]).unwrap();
        }
        let dest = scratch.path().join("dest");
        fs::create_dir_all(dest.join("album")).unwrap();
        let cancel = CancellationToken::new();
        // The first written chunk cancels the job: the file in flight is discarded and no sibling starts.
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::KeepBoth,
            &cancel, &mut |_: u64| cancel.cancel());
        assert!(outcome.cancelled, "{outcome:?}");
        assert_eq!(fs::read_dir(dest.join("album")).unwrap().count(), 0, "no partial child may remain");
        assert_eq!(staging_left(&dest.join("album")), 0);
        assert_eq!(fs::read_dir(&src).unwrap().count(), 3, "copy leaves the source untouched");
    }

    #[test]
    fn keep_both_inside_a_merged_folder_renames_only_the_conflicting_file() {
        let scratch = Scratch::new("merge-keep");
        let src = scratch.path().join("src/docs");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("x.txt"), b"new").unwrap();
        fs::write(src.join("y.txt"), b"fresh").unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir_all(dest.join("docs")).unwrap();
        fs::write(dest.join("docs/x.txt"), b"old").unwrap();

        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        assert_eq!(fs::read(dest.join("docs/x.txt")).unwrap(), b"old");
        assert_eq!(fs::read(dest.join("docs/x.txt (2)")).unwrap(), b"new");
        assert_eq!(fs::read(dest.join("docs/y.txt")).unwrap(), b"fresh");
    }

    #[test]
    fn folder_onto_file_under_replace_is_an_explicit_conflict_not_a_replace() {
        let scratch = Scratch::new("mismatch");
        let src = scratch.path().join("src/item");
        fs::create_dir_all(src.join("inner")).unwrap();
        fs::write(src.join("inner/x"), b"x").unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("item"), b"file").unwrap();

        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::Replace,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.failed, 1, "{outcome:?}");
        assert_eq!(fs::read(dest.join("item")).unwrap(), b"file");
        assert!(src.join("inner/x").exists());
        assert_eq!(staging_left(&dest), 0);
    }

    #[test]
    fn move_merges_into_existing_folder_and_removes_emptied_source() {
        let scratch = Scratch::new("merge-move");
        let src = scratch.path().join("src/album");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"new-a").unwrap();
        fs::write(src.join("sub/b.txt"), b"b").unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir_all(dest.join("album")).unwrap();
        fs::write(dest.join("album/a.txt"), b"old-a").unwrap();
        fs::write(dest.join("album/keep.txt"), b"keep").unwrap();

        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, true, Conflict::Replace,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        assert!(!src.exists(), "emptied source folder must be removed");
        assert_eq!(fs::read(dest.join("album/a.txt")).unwrap(), b"new-a");
        assert_eq!(fs::read(dest.join("album/keep.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(dest.join("album/sub/b.txt")).unwrap(), b"b");
        assert_eq!(staging_left(&dest.join("album")), 0);
    }

    #[test]
    fn move_merge_skip_keeps_conflicting_source_and_its_folder() {
        let scratch = Scratch::new("merge-move-skip");
        let src = scratch.path().join("src/album");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), b"new-a").unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir_all(dest.join("album")).unwrap();
        fs::write(dest.join("album/a.txt"), b"old-a").unwrap();

        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, true, Conflict::Skip,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!((outcome.failed, outcome.skipped), (0, 1), "{outcome:?}");
        assert_eq!(fs::read(dest.join("album/a.txt")).unwrap(), b"old-a");
        assert_eq!(fs::read(src.join("a.txt")).unwrap(), b"new-a");
    }

    #[test]
    fn merge_never_follows_a_symlink_into_an_outside_tree() {
        let scratch = Scratch::new("merge-symlink");
        let outside = scratch.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), b"s").unwrap();
        let src = scratch.path().join("src/album");
        fs::create_dir_all(&src).unwrap();
        symlink(&outside, src.join("link")).unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir_all(dest.join("album")).unwrap();

        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::Replace,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.failed, 0, "{outcome:?}");
        assert_eq!(fs::read_link(dest.join("album/link")).unwrap(), outside);
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn cancel_mid_copy_stops_and_removes_staging() {
        let scratch = Scratch::new("cancel");
        let src = scratch.path().join("big.bin");
        fs::write(&src, vec![7_u8; 1024 * 1024]).unwrap();
        let dest_dir = scratch.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        let mut report = |n: u64| { if n > 0 { trigger.cancel(); } };
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false,
            Conflict::KeepBoth, &cancel, &mut report);
        assert!(outcome.cancelled);
        assert_eq!(outcome.failed, 0);
        assert_eq!(outcome.completed, 0);
        assert!(!dest_dir.join("big.bin").exists());
        assert_eq!(staging_left(&dest_dir), 0);
        assert_eq!(fs::metadata(&src).unwrap().len(), 1024 * 1024);
    }

    #[test]
    fn partial_failure_reports_error_and_keeps_good_items() {
        let scratch = Scratch::new("partial");
        let src = scratch.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("good"), b"ok").unwrap();
        let dest_dir = scratch.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();
        let sources = vec![src.join("missing"), src.join("good")];
        let outcome = transfer_batch_with(&sources, &dest_dir, true, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!((outcome.completed, outcome.failed), (1, 1));
        assert_eq!(outcome.failed_sources, vec![src.join("missing")]);
        assert!(!dest_dir.join("missing").exists());
        assert_eq!(fs::read(dest_dir.join("good")).unwrap(), b"ok");
        assert!(!src.join("good").exists());
        assert_eq!(staging_left(&dest_dir), 0);
    }

    #[test]
    fn unreadable_file_fails_cleanly_and_keeps_source() {
        let scratch = Scratch::new("unreadable");
        let src = scratch.path().join("secret");
        fs::write(&src, b"data").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&src).is_ok() {
            // Privileged runs can read mode 000 files; the permission path is not exercisable.
            eprintln!("skipped: process can read mode 000 files");
            return;
        }
        let dest_dir = scratch.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false,
            Conflict::KeepBoth, &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.failed, 1);
        assert!(!dest_dir.join("secret").exists());
        assert_eq!(staging_left(&dest_dir), 0);
        fs::set_permissions(&src, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fs::read(&src).unwrap(), b"data");
    }

    #[test]
    fn move_keeps_collision_and_undo_refuses_to_overwrite() {
        let scratch = Scratch::new("move");
        let src = scratch.path().join("src");
        let dst = scratch.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a"), b"moving").unwrap();
        fs::write(dst.join("a"), b"existing").unwrap();
        let cancel = CancellationToken::new();
        let outcome = transfer_batch_with(&[src.join("a")], &dst, true, Conflict::KeepBoth, &cancel, &mut |_| {});
        assert_eq!(outcome.completed, 1);
        assert!(!src.join("a").exists());
        assert_eq!(fs::read(dst.join("a")).unwrap(), b"existing");
        assert_eq!(fs::read(dst.join("a (2)")).unwrap(), b"moving");

        let entry = outcome.undo[0].clone();
        fs::write(src.join("a"), b"reoccupied").unwrap();
        assert!(undo(&entry).is_err(), "undo must not overwrite a reoccupied source");
        assert_eq!(fs::read(dst.join("a (2)")).unwrap(), b"moving");
        fs::remove_file(src.join("a")).unwrap();
        undo(&entry).unwrap();
        assert_eq!(fs::read(src.join("a")).unwrap(), b"moving");
        assert!(!dst.join("a (2)").exists());
    }

    #[test]
    fn unfinished_recheck_keeps_the_parked_original() {
        assert!(parked_unchanged(Ok(7), 7));
        assert!(!parked_unchanged(Ok(8), 7));
        // A cancelled re-walk checked nothing: it must not pass for an unchanged source.
        assert!(!parked_unchanged(Err(cancelled()), 7));
        assert!(!parked_unchanged(Err(io::Error::other("unreadable")), 7));
    }

    #[test]
    fn copy_undo_trashes_and_redo_copies_again_with_bounded_history() {
        let scratch = Scratch::new("history");
        let src = scratch.path().join("src.txt");
        fs::write(&src, b"data").unwrap();
        let dest_dir = scratch.path().join("dest");
        fs::create_dir(&dest_dir).unwrap();
        // Stand-in for the Trash: moves the path aside and reports it restorable.
        let trash_dir = scratch.path().join("trash");
        fs::create_dir(&trash_dir).unwrap();
        let mut fake_trash = |path: &Path| -> io::Result<Undo> {
            let stored = trash_dir.join(path.file_name().unwrap());
            fs::rename(path, &stored)?;
            let id = FileId::of(&stored);
            Ok(Undo::Trashed {
                original: path.to_path_buf(),
                stored,
                info: trash_dir.join("info"),
                id,
            })
        };
        let report = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        let copy = dest_dir.join("src.txt");
        let copied = Undo::Copied { from: src.clone(), to: copy.clone(), id: FileId::of(&copy) };
        assert_eq!(report.undo, vec![copied]);

        let mut journal = Journal::default();
        journal.record(report.undo.clone());
        // Undo trashes the copy and keeps the original.
        let group = journal.take_last().unwrap();
        undo_with(&group[0], &mut fake_trash).unwrap();
        assert!(!copy.exists() && src.exists());
        journal.push_redo(group);
        // Redo copies it back from the source.
        let group = journal.take_redo().unwrap();
        let (next, _) = redo_with(&group[0], &mut fake_trash).unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b"data");
        // The redo copy is a new object, so the entry carries its fresh identity.
        let copied = Undo::Copied { from: src.clone(), to: copy.clone(), id: FileId::of(&copy) };
        assert_eq!(next, copied);
        journal.push_undo(vec![next]);
        assert_eq!(journal.len(), 1);
        assert!(journal.take_redo().is_none());
        // A new operation drops the redo history; the undo stack is capped in operations.
        journal.push_redo(vec![Undo::Created { path: scratch.path().join("gone") }]);
        journal.record([Undo::Created { path: scratch.path().join("new") }]);
        assert!(journal.take_redo().is_none());
        for n in 0..MAX_UNDO + 10 {
            journal.record([Undo::Created { path: scratch.path().join(n.to_string()) }]);
        }
        assert_eq!(journal.len(), MAX_UNDO);
        assert_eq!(describe(&Undo::Copied { from: src, to: copy, id: None }), "copy src.txt");
    }

    #[test]
    fn created_folder_undo_only_removes_empty_directories() {
        let scratch = Scratch::new("newfolder");
        let folder = scratch.path().join("New Folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("keep"), b"x").unwrap();
        assert!(undo(&Undo::Created { path: folder.clone() }).is_err());
        assert!(folder.join("keep").exists());
        fs::remove_file(folder.join("keep")).unwrap();
        undo(&Undo::Created { path: folder.clone() }).unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn trashed_item_undo_restores_original_path() {
        let scratch = Scratch::new("trash");
        let stored = scratch.path().join("files/item");
        let info = scratch.path().join("info/item.trashinfo");
        let original = scratch.path().join("item");
        fs::create_dir_all(stored.parent().unwrap()).unwrap();
        fs::create_dir_all(info.parent().unwrap()).unwrap();
        fs::write(&stored, b"t").unwrap();
        fs::write(&info, b"[Trash Info]").unwrap();
        let trashed = Undo::Trashed {
            original: original.clone(),
            stored: stored.clone(),
            info: info.clone(),
            id: None,
        };
        undo(&trashed).unwrap();
        assert_eq!(fs::read(&original).unwrap(), b"t");
        assert!(!stored.exists());
        assert!(!info.exists());
    }

    #[test]
    fn undo_refuses_when_the_recorded_object_was_replaced() {
        let scratch = Scratch::new("idmismatch");
        let from = scratch.path().join("a.txt");
        let to = scratch.path().join("b.txt");
        let other = scratch.path().join("other.txt");
        fs::write(&from, b"first").unwrap();
        fs::rename(&from, &to).unwrap();
        let entry = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&to) };
        // Another program puts a different file at the recorded path.
        fs::write(&other, b"replacement, longer").unwrap();
        fs::rename(&other, &to).unwrap();
        let mut no_trash = |_: &Path| -> io::Result<Undo> {
            Err(io::Error::other("no trash in test"))
        };
        assert!(undo_with(&entry, &mut no_trash).is_err());
        assert_eq!(fs::read(&to).unwrap(), b"replacement, longer");
        assert!(!from.exists());
    }

    #[test]
    fn undo_proceeds_on_matching_identity_and_redo_keeps_tracking_it() {
        let scratch = Scratch::new("idmatch");
        let from = scratch.path().join("a.txt");
        let to = scratch.path().join("b.txt");
        fs::write(&from, b"data").unwrap();
        fs::rename(&from, &to).unwrap();
        let entry = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&to) };
        let mut no_trash = |_: &Path| -> io::Result<Undo> {
            Err(io::Error::other("no trash in test"))
        };
        let (undone, _) = undo_with(&entry, &mut no_trash).unwrap();
        assert_eq!(fs::read(&from).unwrap(), b"data");
        assert!(!to.exists());
        let moved_back = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&from) };
        assert_eq!(undone, moved_back);
        let (redone, _) = redo_with(&undone, &mut no_trash).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"data");
        assert_eq!(redone, Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&to) });
    }

    #[test]
    fn cross_device_move_verifies_then_removes_source() {
        let shm = Path::new("/dev/shm");
        let scratch = Scratch::new("xdev");
        if !shm.is_dir() || fs::metadata(shm).unwrap().dev() == fs::metadata(scratch.path()).unwrap().dev() {
            eprintln!("skipped: no second filesystem available at /dev/shm");
            return;
        }
        let src = shm.join(format!("flamewm-jobs-xdev-{}", std::process::id()));
        let _ = fs::remove_dir_all(&src);
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub/f"), b"cross").unwrap();
        let dest = scratch.path().join("moved");
        let result = move_publish(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
        let _ = fs::remove_dir_all(&src);
        result.unwrap();
        assert_eq!(fs::read(dest.join("sub/f")).unwrap(), b"cross");
    }

    fn leftover_staging(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".flamewm-")).count()
    }

    #[test]
    fn cross_device_move_refuses_unremovable_child_before_copying() {
        if rustix::process::geteuid().as_raw() == 0 { return; }
        let scratch = Scratch::new("xdev-locked");
        let src = scratch.path().join("tree");
        let locked = src.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(src.join("open.txt"), b"open").unwrap();
        fs::write(locked.join("f.txt"), b"stuck").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let dest_dir = scratch.path().join("dst");
        fs::create_dir(&dest_dir).unwrap();

        let result = cross_device_move(&src, &dest_dir.join("tree"), false, &CancellationToken::new(), &mut |_| {});
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let message = result.unwrap_err().to_string();
        assert!(message.contains("locked/f.txt"), "{message}");
        assert_eq!(fs::read_dir(&dest_dir).unwrap().count(), 0);
        assert_eq!(fs::read(locked.join("f.txt")).unwrap(), b"stuck");
        assert_eq!(fs::read(src.join("open.txt")).unwrap(), b"open");
    }

    #[test]
    fn cross_device_move_refused_publish_restores_source() {
        let scratch = Scratch::new("xdev-restore");
        let src = scratch.path().join("a.txt");
        fs::write(&src, b"source").unwrap();
        let dest = scratch.path().join("taken.txt");
        fs::write(&dest, b"existing").unwrap();

        let result = cross_device_move(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
        assert!(result.is_err());
        assert_eq!(fs::read(&src).unwrap(), b"source");
        assert_eq!(fs::read(&dest).unwrap(), b"existing");
        assert_eq!(leftover_staging(scratch.path()), 0);
    }

    #[test]
    fn move_whose_parked_removal_fails_is_journaled_and_names_the_parked_path() {
        let scratch = Scratch::new("xdev-warn");
        let src_dir = scratch.path().join("src");
        let dest_dir = scratch.path().join("dest");
        let src = src_dir.join("tree");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir(&dest_dir).unwrap();
        fs::write(src.join("sub/f"), b"kept").unwrap();

        FORCE_CROSS_DEVICE.with(|flag| flag.set(true));
        FAIL_REMOVE.with(|flag| flag.set(true));
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, true, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        FORCE_CROSS_DEVICE.with(|flag| flag.set(false));
        FAIL_REMOVE.with(|flag| flag.set(false));

        let to = dest_dir.join("tree");
        let parked = fs::read_dir(&src_dir).unwrap().filter_map(Result::ok).map(|entry| entry.path())
            .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".flamewm-part-"))
            .expect("the original is parked beside the source");
        assert_eq!(outcome.completed, 1, "{outcome:?}");
        assert!(outcome.unmoved.is_empty(), "a published move must leave the cut clipboard: {outcome:?}");
        assert_eq!(outcome.undo, vec![Undo::Moved { from: src.clone(), to: to.clone(), id: FileId::of(&to) }]);
        assert_eq!(outcome.warnings.len(), 1, "{outcome:?}");
        assert!(outcome.warnings[0].contains(&parked.display().to_string()), "{outcome:?}");
        assert!(outcome.message("Moved").contains(&parked.display().to_string()));
        assert_eq!(fs::read(to.join("sub/f")).unwrap(), b"kept");
        assert_eq!(fs::read(parked.join("sub/f")).unwrap(), b"kept");
        assert!(!src.exists());
    }

    #[test]
    fn undo_of_a_cross_device_move_surfaces_the_parked_original_warning() {
        let scratch = Scratch::new("undo-warn");
        let src_dir = scratch.path().join("src");
        let dest_dir = scratch.path().join("dest");
        let src = src_dir.join("tree");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir(&dest_dir).unwrap();
        fs::write(src.join("sub/f"), b"kept").unwrap();
        let to = dest_dir.join("tree");

        FORCE_CROSS_DEVICE.with(|flag| flag.set(true));
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, true, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.completed, 1, "{outcome:?}");
        FAIL_REMOVE.with(|flag| flag.set(true));
        let mut no_trash = |_: &Path| -> io::Result<Undo> { Err(io::Error::other("no trash in test")) };
        let applied = apply_group(&outcome.undo, true, &mut no_trash);
        FORCE_CROSS_DEVICE.with(|flag| flag.set(false));
        FAIL_REMOVE.with(|flag| flag.set(false));

        let parked = fs::read_dir(&dest_dir).unwrap().filter_map(Result::ok).map(|entry| entry.path())
            .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".flamewm-part-"))
            .expect("the reversed move leaves its parked original beside the destination");
        assert!(applied.error.is_none(), "{applied:?}");
        assert_eq!(applied.done.len(), 1, "{applied:?}");
        assert_eq!(applied.warnings.len(), 1, "{applied:?}");
        assert!(applied.warnings[0].contains(&parked.display().to_string()), "{applied:?}");
        assert_eq!(fs::read(src.join("sub/f")).unwrap(), b"kept");
        assert_eq!(fs::read(parked.join("sub/f")).unwrap(), b"kept");
        assert!(!to.exists());
    }

    #[test]
    fn counting_reports_symlink_as_item_and_is_cancellable() {
        let scratch = Scratch::new("count");
        let dir = scratch.path().join("d");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("f"), b"12345").unwrap();
        symlink("/", dir.join("root")).unwrap();
        let cancel = CancellationToken::new();
        assert_eq!(count_tree(&dir, &cancel).unwrap(), Totals { items: 3, bytes: 5, errors: 0 });
        cancel.cancel();
        assert!(count_tree(&dir, &cancel).is_err());
    }

    #[test]
    fn copy_chunk_is_bounded_and_power_of_two() {
        // An unmapped device number falls back to the unknown-device chunk.
        let chunk = chunk_for_device(u64::MAX);
        assert!((CHUNK_UNKNOWN..=CHUNK_ROTATIONAL).contains(&chunk));
        assert!(chunk.is_power_of_two());
        // A real scratch path resolves through sysfs or falls back, but never leaves the bounds.
        let scratch = Scratch::new("chunk");
        let chunk = copy_chunk(scratch.path(), scratch.path());
        assert!((CHUNK_UNKNOWN..=CHUNK_ROTATIONAL).contains(&chunk));
        assert!(chunk.is_power_of_two());
    }

    fn no_trash(_: &Path) -> io::Result<Undo> {
        Err(io::Error::other("no trash in test"))
    }

    #[test]
    fn batch_is_one_journal_group_and_undo_reverts_every_item() {
        let scratch = Scratch::new("group");
        let src = scratch.path().join("src");
        let dest = scratch.path().join("dest");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let sources: Vec<PathBuf> = (0..3).map(|n| {
            let path = src.join(format!("f{n}"));
            fs::write(&path, b"x").unwrap();
            path
        }).collect();
        let outcome = transfer_batch_with(&sources, &dest, true, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.completed, 3, "{outcome:?}");

        let mut journal = Journal::default();
        journal.record(outcome.undo);
        assert_eq!(journal.len(), 1, "a batch is one operation");
        let group = journal.take_last().unwrap();
        let undone = apply_group(&group, true, &mut no_trash);
        assert!(undone.error.is_none(), "{undone:?}");
        assert_eq!(undone.done.len(), 3);
        assert_eq!(undone.rest.len(), 0);
        assert!(sources.iter().all(|path| path.exists()));
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);

        // Redo replays the same group forwards, so the batch moves again in one step.
        let redone = apply_group(&undone.done, false, &mut no_trash);
        assert!(redone.error.is_none(), "{redone:?}");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
        assert!(sources.iter().all(|path| !path.exists()));
    }

    #[test]
    fn partial_undo_reverts_what_it_reached_and_keeps_the_rest_in_order() {
        let scratch = Scratch::new("partial-undo");
        let src = scratch.path().join("src");
        let dest = scratch.path().join("dest");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let sources: Vec<PathBuf> = (0..3).map(|n| {
            let path = src.join(format!("f{n}"));
            fs::write(&path, b"x").unwrap();
            path
        }).collect();
        let outcome = transfer_batch_with(&sources, &dest, true, Conflict::KeepBoth,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.completed, 3, "{outcome:?}");
        let recorded = outcome.undo.clone();

        // Another program rewrites f1 in the destination: its undo refuses, so undo stops there.
        fs::write(dest.join("f1"), b"replaced with a longer body").unwrap();
        let applied = apply_group(&recorded, true, &mut no_trash);
        assert!(applied.error.is_some());
        assert_eq!(applied.done.len(), 1, "only f2 was reversed");
        assert_eq!(applied.rest, recorded[..2].to_vec(), "f0 and f1 stay in recorded order");
        assert!(src.join("f2").exists());
        assert!(!src.join("f0").exists() && !src.join("f1").exists());
        assert!(dest.join("f0").exists() && dest.join("f1").exists());
    }

    #[test]
    fn empty_operation_changes_nothing_in_the_journal() {
        let mut journal = Journal::default();
        journal.push_redo(vec![Undo::Created { path: PathBuf::from("/redo") }]);
        journal.record(std::iter::empty());
        assert_eq!(journal.len(), 0);
        assert!(journal.take_redo().is_some(), "an empty operation keeps the redo history");
    }

    #[test]
    fn cancelled_batch_reports_every_unreached_source_as_unmoved() {
        let scratch = Scratch::new("unmoved-cancel");
        let src = scratch.path().join("src");
        fs::create_dir(&src).unwrap();
        let sources: Vec<PathBuf> = ["a", "b", "c"].iter().map(|name| src.join(name)).collect();
        for path in &sources {
            fs::write(path, vec![1_u8; 4096]).unwrap();
        }
        let dest = scratch.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        // The first written chunk cancels: `a` is cut short and `b` and `c` are never attempted.
        let outcome = transfer_batch_with(&sources, &dest, false, Conflict::KeepBoth, &cancel,
            &mut |_: u64| trigger.cancel());
        assert!(outcome.cancelled, "{outcome:?}");
        assert_eq!(outcome.completed, 0);
        assert_eq!(outcome.unmoved, sources, "nothing moved, so every source stays cut");
        assert_eq!(staging_left(&dest), 0);
    }

    #[test]
    fn skipped_source_is_reported_unmoved_while_the_rest_moves() {
        let scratch = Scratch::new("unmoved-skip");
        let src = scratch.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("taken"), b"new").unwrap();
        fs::write(src.join("free"), b"new").unwrap();
        let dest = scratch.path().join("dest");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("taken"), b"old").unwrap();
        let sources = vec![src.join("taken"), src.join("free")];
        let outcome = transfer_batch_with(&sources, &dest, true, Conflict::Skip,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!((outcome.completed, outcome.skipped), (1, 1), "{outcome:?}");
        assert_eq!(outcome.unmoved, vec![src.join("taken")]);
        assert!(src.join("taken").exists());
        assert!(!src.join("free").exists());
    }

    #[test]
    fn cross_device_style_copy_keeps_extended_attributes() {
        let scratch = Scratch::new("xattr");
        let src = scratch.path().join("tagged.txt");
        fs::write(&src, b"tag").unwrap();
        if rustix::fs::lsetxattr(&src, "user.flamewm.test", b"kept", XattrFlags::empty()).is_err() {
            eprintln!("skipped: filesystem has no user extended attributes");
            return;
        }
        let kept = scratch.path().join("kept.txt");
        copy_tree(&src, &kept, &CancellationToken::new(), &mut |_| {}, CopyKind::MoveSource).unwrap();
        let mut value = [0_u8; 16];
        let len = rustix::fs::lgetxattr(&kept, "user.flamewm.test", &mut value[..]).unwrap();
        assert_eq!(&value[..len], b"kept");
    }
}
