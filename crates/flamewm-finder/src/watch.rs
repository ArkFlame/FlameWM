//! Live index updates. Every indexed folder, up to [`MAX_WATCHES`], gets one inotify watch. The
//! worker blocks in `read`, so no timer runs and an idle finder costs no wakeups (the sole
//! exception is a deferred overflow rebuild; see [`Watcher::overflow_deadline`]). The events of one
//! read form one batch: they are applied to the shared index under a single write lock, and
//! `on_change` runs once for the batch.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

use crate::index::{self, Entry, Shared};

/// Watches kept at once. Folders beyond this stay unwatched until the next full walk.
pub const MAX_WATCHES: usize = 4096;
/// Read buffer for the inotify reader. The kernel returns only complete
/// events per `read(2)`: an event that does not fit stays queued, and a buffer
/// too small for the first pending event fails with `EINVAL` instead of a
/// split event (inotify(7), since Linux 2.6.21). The rustix reader refills this
/// whole buffer once drained and parses events contiguously within one read,
/// so no event is ever split across reads as long as the buffer can hold the
/// largest event, `sizeof(struct inotify_event) + NAME_MAX + 1` (272 bytes).
/// Shrinking this below that bound would turn reads of long-named events into
/// errors rather than partial parses.
const BUFFER_BYTES: usize = 16 * 1024;
/// Events applied per commit. A burst (an unpacked archive, a build) is split into bounded batches
/// so the window sees progress and the batch's memory stays bounded; unread events stay buffered
/// in the kernel reader for the next step.
pub const MAX_EVENTS_PER_STEP: usize = 4096;
/// Minimum gap between two overflow rebuilds. A sustained burst can overflow the
/// kernel queue again on the step right after a rebuild finishes; rebuilding on
/// every such step would rescan the whole index per burst segment. Repeat
/// overflows inside the window are coalesced into one rebuild on the first step
/// after the window, instead of one full walk each. `run` polls the descriptor
/// until that deadline (or an event, whichever comes first) and `step` checks the
/// pending rebuild before reading, so it resolves without a new filesystem event
/// while events arriving in the window are still applied promptly.
const OVERFLOW_REBUILD_COALESCE: Duration = Duration::from_secs(5);

fn watch_flags() -> WatchFlags {
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::ATTRIB
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
        | WatchFlags::DONT_FOLLOW
}

struct Event {
    wd: i32,
    flags: ReadFlags,
    name: Option<String>,
}

struct Change {
    reload: bool,
    tree: bool,
}

/// Resolve final state once per path, after collecting events. An affected subtree subsumes its
/// children's events, including events queued against watches at its old location.
#[derive(Default)]
struct Batch {
    paths: BTreeMap<String, Change>,
    overflow: bool,
}

impl Batch {
    fn record(&mut self, path: String, reload: bool, tree: bool) {
        let change = self.paths.entry(path).or_insert(Change { reload, tree });
        change.reload = reload;
        change.tree |= tree;
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop()
                    && !path.is_absolute()
                    && (normalized.as_os_str().is_empty()
                        || normalized.file_name().is_some_and(|name| name == ".."))
                {
                    normalized.push(component.as_os_str());
                }
            }
            std::path::Component::RootDir => normalized.push(component.as_os_str()),
            std::path::Component::Prefix(_) => normalized.push(component.as_os_str()),
            std::path::Component::Normal(_) => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

/// `None` only for a relative path when the process cwd is gone (deleted):
/// no absolute form exists to match against the roots. Returning the
/// relative path instead made `depth` miss every root, so `commit` dropped
/// the change with no retry guaranteed (a static file never re-events).
fn absolute(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        Some(normalize(path))
    } else {
        std::env::current_dir()
            .ok()
            .map(|cwd| normalize(&cwd.join(path)))
    }
}

fn beneath(path: &Path, roots: &HashSet<PathBuf>, include_self: bool) -> bool {
    !roots.is_empty()
        && path
            .ancestors()
            .skip(usize::from(!include_self))
            .any(|ancestor| roots.contains(&normalize(ancestor)))
}

fn file_id(path: &Path) -> Option<(u64, u64)> {
    // `symlink_metadata` never follows the final component, matching the
    // `DONT_FOLLOW | ONLYDIR` watch: a symlink-to-dir records the link's own
    // id, `add_watch` refuses it as ENOTDIR, and the walk marks it non-dir,
    // so a dir replaced by a symlink-to-dir loses its watch instead of
    // following the link.
    std::fs::symlink_metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

fn depth(path: &Path, roots: &[PathBuf]) -> Option<usize> {
    roots
        .iter()
        .filter_map(|root| path.strip_prefix(root).ok())
        .map(|relative| relative.components().count())
        .min()
}

#[derive(Default)]
struct Watcher {
    dirs: HashMap<i32, PathBuf>,
    /// Device/inode per descriptor, recorded at watch time so a rebuild can tell a
    /// kept pathname whose inode changed (moved away and recreated) from a live watch.
    ids: HashMap<i32, (u64, u64)>,
    /// Reverse index of `ids` for constant-time alias detection in `watch`.
    ids_rev: HashMap<(u64, u64), usize>,
    /// Descriptors removed with `remove_watch` whose `IGNORED` event is still
    /// queued, per descriptor. The kernel may reuse a freed descriptor for a
    /// new folder before that `IGNORED` is read, so events for a retired
    /// descriptor are dropped and its `IGNORED` must not drop the new mapping.
    retired: HashMap<i32, usize>,
    warned: bool,
    watch_warned: bool,
    /// During `rebuild`, a spent limit must not re-arm that same rebuild.
    in_rebuild: bool,
    /// An overflow whose rebuild was deferred by the coalesce window.
    overflow_pending: bool,
    last_overflow_rebuild: Option<Instant>,
}

impl Watcher {
    /// Watches `dir` unless the budget is spent or the kernel refuses. Returns whether it is watched.
    fn watch(&mut self, fd: &OwnedFd, dir: &Path) -> bool {
        // Stat before adding: an id recorded after `add_watch` could name a
        // replacement inode the descriptor does not watch, hiding the change
        // from the next diff. Stat-first can only over-report a change, which
        // the diff then repairs by re-adding (the kernel merges by inode).
        let id = file_id(dir);
        // One descriptor per inode: an alias path (bind mount; dirs cannot be
        // hardlinked) to an already-watched inode is covered by that watch.
        // Returning here keeps the first path's attribution stable instead of
        // `dirs.insert` overwriting it on every rebuild.
        if id.is_some_and(|id| self.ids_rev.contains_key(&id)) {
            return true;
        }
        if self.dirs.len() >= MAX_WATCHES {
            if !self.warned {
                self.warned = true;
                eprintln!("flamewm-finder: watch budget of {MAX_WATCHES} folders reached");
            }
            self.schedule_rebuild();
            return false;
        }
        match inotify::add_watch(fd.as_fd(), dir, watch_flags()) {
            Ok(wd) => {
                // Same-wd alias whose id was never recorded: keep the
                // existing path rather than flipping attribution.
                if self.dirs.contains_key(&wd) {
                    return true;
                }
                self.dirs.insert(wd, dir.to_path_buf());
                if let Some(id) = id {
                    if self.ids.insert(wd, id).is_none() {
                        *self.ids_rev.entry(id).or_default() += 1;
                    }
                }
                true
            }
            Err(error) if error.raw_os_error() == 28 => {
                // ENOSPC (`max_user_watches`): resync instead of silently
                // freezing this subtree until an unrelated rebuild.
                if !self.watch_warned {
                    self.watch_warned = true;
                    eprintln!("flamewm-finder: kernel inotify watch limit reached");
                }
                self.schedule_rebuild();
                false
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                // EACCES: the walk cannot read it either; restored permission
                // arrives via the parent watch's ATTRIB and retries there.
                if !self.watch_warned {
                    self.watch_warned = true;
                    eprintln!(
                        "flamewm-finder: cannot watch unreadable folder {}",
                        dir.display()
                    );
                }
                false
            }
            Err(_) => false,
        }
    }

    /// Schedules a coalesced rebuild (the overflow path) unless one is
    /// already running and has just synced the index.
    fn schedule_rebuild(&mut self) {
        if !self.in_rebuild {
            self.overflow_pending = true;
        }
    }

    /// Diffs the live watches against the folders of `entries` (and the roots): unwatches
    /// only folders the fresh walk no longer has, re-adds only kept folders whose inode
    /// changed under the same pathname, and watches only new folders. Kept watches stay
    /// live across the walk, so their events queue instead of being lost.
    fn watch_all(&mut self, fd: &OwnedFd, roots: &[PathBuf], entries: &[Entry]) {
        let mut desired: HashSet<PathBuf> = HashSet::new();
        let mut ordered: Vec<PathBuf> = Vec::new();
        for path in
            roots
                .iter()
                .cloned()
                .chain(
                    entries
                        .iter()
                        .filter(|entry| entry.is_dir)
                        .filter_map(|entry| {
                            let path = Path::new(&*entry.path);
                            depth(path, roots)
                                .filter(|&depth| depth < index::MAX_DEPTH)
                                .map(|_| path.to_path_buf())
                        }),
                )
        {
            if desired.insert(path.clone()) {
                ordered.push(path.clone());
            }
        }
        self.unwatch(fd, |path| !desired.contains(path));
        let kept: Vec<(i32, PathBuf)> = self
            .dirs
            .iter()
            .filter(|(_, path)| desired.contains(*path))
            .map(|(&wd, path)| (wd, path.clone()))
            .collect();
        for (wd, path) in kept {
            // Stat failed (e.g. permissions revoked): that is not proof
            // the inode changed. The kernel watch stays live and queues
            // events regardless of userspace stat permission, so keep
            // it; dropping it would lose those events and, while the
            // stat keeps failing, `add_watch` below cannot re-add it.
            // A truly deleted dir reports IGNORED/DELETE_SELF, which
            // `collect` removes; a replacement is caught by the next
            // successful stat mismatching the stored id.
            let Some(id) = file_id(&path) else {
                continue;
            };
            if Some(id) == self.ids.get(&wd).copied() {
                continue;
            }
            let stale = self.dirs.get(&wd) == Some(&path);
            // Retire the old watch before adding the replacement: if the old
            // watch was already auto-removed (a deleted dir) and the kernel
            // reuses `wd` for the new inode, `retire` has counted the pending
            // `IGNORED` (EINVAL still queues one), so `collect` absorbs it
            // instead of deleting the new mapping. Retiring after the add
            // missed that case (`new_wd == wd` skipped the retire).
            if stale {
                self.retire(fd, wd);
                self.dirs.remove(&wd);
                self.forget_id(wd);
            }
            match inotify::add_watch(fd.as_fd(), &path, watch_flags()) {
                Ok(new_wd) => {
                    // A wd already attributed to another folder is an alias
                    // watch on this inode; keep its stable attribution.
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        self.dirs.entry(new_wd)
                    {
                        entry.insert(path);
                        if self.ids.insert(new_wd, id).is_none() {
                            *self.ids_rev.entry(id).or_default() += 1;
                        }
                    }
                }
                Err(error) => {
                    if error.raw_os_error() == 28 {
                        self.schedule_rebuild();
                    }
                }
            }
        }
        let mut watched: HashSet<PathBuf> = self.dirs.values().cloned().collect();
        for path in &ordered {
            if watched.insert(path.clone()) {
                self.watch(fd, path);
            }
        }
    }

    /// Removes a watch and marks its descriptor retired until the queued
    /// `IGNORED` is consumed (see `retired`).
    fn retire(&mut self, fd: &OwnedFd, wd: i32) {
        // Count the pending `IGNORED` only when the kernel has queued one:
        // on success, and on `EINVAL`, where the watch was already
        // auto-removed (for example on delete) and its `IGNORED` is still
        // unread while `dirs` holds `wd`. Skipping the count in that case
        // would let that `IGNORED` delete a new mapping if the kernel reuses
        // `wd` before it is consumed. Queue order protects new events: the
        // `IGNORED` precedes any event of a watch added after the reuse, so
        // it drains before they flow.
        //
        // Any other error (for example `EBADF` or `EIO`) leaves the watch
        // live and queues no `IGNORED`, so counting a retirement would
        // swallow the next genuine event for `wd` in `collect` and a later
        // real `IGNORED` would be absorbed by the phantom count instead of
        // removing the mapping.
        let queued = match inotify::remove_watch(fd.as_fd(), wd) {
            Ok(()) => true,
            Err(error) => error.kind() == io::ErrorKind::InvalidInput,
        };
        if queued {
            *self.retired.entry(wd).or_default() += 1;
        }
    }

    fn unwatch(&mut self, fd: &OwnedFd, mut remove: impl FnMut(&Path) -> bool) {
        let mut stale = Vec::new();
        self.dirs.retain(|&wd, path| {
            if !remove(path) {
                return true;
            }
            stale.push(wd);
            false
        });
        for wd in stale {
            self.retire(fd, wd);
        }
        self.ids.retain(|wd, _| self.dirs.contains_key(wd));
        self.ids_rev.clear();
        for &id in self.ids.values() {
            *self.ids_rev.entry(id).or_default() += 1;
        }
    }

    fn forget_id(&mut self, wd: i32) {
        let Some(id) = self.ids.remove(&wd) else {
            return;
        };
        let remove = match self.ids_rev.get_mut(&id) {
            Some(count) => {
                *count -= 1;
                *count == 0
            }
            None => false,
        };
        if remove {
            self.ids_rev.remove(&id);
        }
    }

    fn collect(&mut self, batch: &mut Batch, event: Event) {
        if event.flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            batch.overflow = true;
            // The overflow may have dropped a queued `IGNORED`; the rebuild it
            // triggers resyncs the watches, so no retired descriptor is awaited.
            self.retired.clear();
            return;
        }
        if event.flags.contains(ReadFlags::IGNORED) {
            if self.retired.contains_key(&event.wd) {
                let drained = {
                    let pending = self.retired.get_mut(&event.wd).unwrap();
                    *pending -= 1;
                    *pending == 0
                };
                if drained {
                    self.retired.remove(&event.wd);
                }
                return;
            }
            // `IGNORED` identifies the inode watch, not a pathname. If an
            // alias path is removed, its event must not invalidate the
            // descriptor still attributed to another live alias.
            if let Some(id) = self.ids.get(&event.wd).copied() {
                let path = self.dirs.get(&event.wd);
                if let Some(path) = path {
                    match file_id(path) {
                        Some(current) if current == id => return,
                        None => {
                            if let Some(text) = path.to_str() {
                                batch.record(text.to_owned(), true, true);
                            } else {
                                batch.overflow = true;
                            }
                            return;
                        }
                        Some(_) => {}
                    }
                }
            }
            self.dirs.remove(&event.wd);
            self.forget_id(event.wd);
            return;
        }
        if self.retired.contains_key(&event.wd) {
            return;
        }
        let Some(dir) = self.dirs.get(&event.wd) else {
            return;
        };
        if event
            .flags
            .intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF)
        {
            if let Some(text) = dir.to_str() {
                // The old watch may have moved with its inode. Reconcile the pathname instead.
                batch.record(text.to_owned(), true, true);
            }
            return;
        }
        let Some(name) = event.name else {
            return;
        };
        if !index::accept_name(&name) {
            return;
        }
        let path = dir.join(&name);
        let Some(text) = path.to_str().filter(|text| !text.contains(['\t', '\n'])) else {
            return;
        };
        let removed = event
            .flags
            .intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM);
        let created = event
            .flags
            .intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO);
        let updated = event
            .flags
            .intersects(ReadFlags::CLOSE_WRITE | ReadFlags::ATTRIB);
        if removed || created || updated {
            batch.record(
                text.to_owned(),
                !removed,
                (removed || created) && event.flags.contains(ReadFlags::ISDIR),
            );
        }
    }

    fn commit(&mut self, fd: &OwnedFd, shared: &Shared, roots: &[PathBuf], batch: Batch) -> bool {
        let trees: HashSet<PathBuf> = batch
            .paths
            .iter()
            .filter(|(_, change)| change.tree)
            .filter_map(|(path, _)| absolute(Path::new(path)))
            .collect();
        if !trees.is_empty() {
            self.unwatch(fd, |path| beneath(path, &trees, true));
        }
        let mut removals = Vec::new();
        let mut upserts = Vec::new();
        let mut scans = Vec::new();
        let deadline = Instant::now() + index::WALK_BUDGET;
        for (text, change) in &batch.paths {
            // Unresolvable against a deleted cwd: do not drop the change.
            // A rebuild walks the roots directly and reconciles the index.
            let Some(path) = absolute(Path::new(text)) else {
                self.schedule_rebuild();
                continue;
            };
            if beneath(&path, &trees, false) {
                continue;
            }
            let Some(depth) = depth(&path, roots).filter(|&depth| depth <= index::MAX_DEPTH) else {
                continue;
            };
            let entry = change.reload.then(|| index::stat(&path)).flatten();
            if change.tree || entry.is_none() {
                removals.push((path.to_string_lossy().into_owned(), change.tree));
            }
            if change.tree
                && depth < index::MAX_DEPTH
                && entry.as_ref().is_some_and(|entry| entry.is_dir)
            {
                scans.push((path.clone(), index::MAX_DEPTH - depth));
            }
            if let Some(entry) = entry.filter(|_| depth != 0) {
                upserts.push(entry);
            }
        }
        let mut truncated = false;
        let mut room = if scans.is_empty() {
            0
        } else {
            let removal_refs: Vec<(&str, bool)> = removals
                .iter()
                .map(|(path, tree)| (path.as_str(), *tree))
                .collect();
            shared.read().scan_room(&removal_refs, &upserts)
        };
        for (path, depth) in scans {
            let (entries, limited) = index::walk_entries(&[path], room, depth, deadline, |dir| {
                self.watch(fd, dir);
            });
            room -= entries.len();
            upserts.extend(entries);
            truncated |= limited;
        }
        if removals.is_empty() && upserts.is_empty() && !truncated {
            return false;
        }
        let mut index = shared.write();
        let mut changed = truncated && !index.truncated;
        index.truncated |= truncated;
        for (path, tree) in removals {
            changed |= if tree {
                index.remove_tree(&path)
            } else {
                index.remove(&path)
            };
        }
        for entry in upserts {
            changed |= index.upsert(entry);
        }
        if changed {
            index.publish();
        }
        changed
    }

    /// Whether a deferred overflow rebuild is due (pending, window elapsed).
    fn overflow_ready(&self) -> bool {
        self.overflow_pending
            && self
                .last_overflow_rebuild
                .is_none_or(|at| at.elapsed() >= OVERFLOW_REBUILD_COALESCE)
    }

    /// When the deferred rebuild falls due, if pending. `run` polls the
    /// descriptor until it instead of blocking in `read`. (Pending with no
    /// predecessor is due at once and never reaches `run`: that step rebuilds
    /// in the same call.)
    fn overflow_deadline(&self) -> Option<Instant> {
        if !self.overflow_pending {
            return None;
        }
        self.last_overflow_rebuild
            .map(|at| at + OVERFLOW_REBUILD_COALESCE)
    }

    /// Rebuilds from a fresh walk. Watches stay live during the walk, so events
    /// queue for the next step; watches the walk made obsolete are then dropped
    /// and their buffered events ignored (`collect` drops unknown descriptors).
    fn rebuild(&mut self, fd: &OwnedFd, shared: &Shared, roots: &[PathBuf]) -> bool {
        self.overflow_pending = false;
        self.last_overflow_rebuild = Some(Instant::now());
        let docs = shared.read().doc_paths.clone();
        let mut fresh = index::walk(
            roots,
            index::MAX_ENTRIES,
            index::MAX_DEPTH,
            index::WALK_BUDGET,
        );
        fresh.set_docs(docs);
        self.in_rebuild = true;
        self.watch_all(fd, roots, &fresh.entries);
        self.in_rebuild = false;
        // A deferred rebuild can land on the state the already-committed batch
        // reached (no lost event actually diverged). Installing the fresh walk
        // would then republish identical content: a second revision bump and
        // `on_change` for no observable change, which `commit` avoids by
        // reporting no-ops. Paths are unique in both indexes, so equality of
        // the path-sorted entries (plus `truncated`; `doc_paths` was just
        // copied from the current index) is content equality, whatever the
        // walk order. Neither side is path-sorted to begin with (walk is
        // breadth-first over `read_dir` order; `upsert` appends and removals
        // `swap_remove`), so the sort is not redundant — but stability is:
        // unique keys make the unstable order identical, without merge
        // sort's auxiliary buffer. The cost is two sorts of at most
        // `MAX_ENTRIES` path references, paid only here — a deferred
        // overflow rebuild, coalesced by `OVERFLOW_REBUILD_COALESCE` and
        // already dominated by the fresh walk and watch diff above.
        // Entries and watches need no such guard: `upsert` is
        // keyed by path, the rebuild replaces the whole index, and watches
        // were synced above by pathname and inode.
        let unchanged = {
            let current = shared.read();
            current.truncated == fresh.truncated
                && current.doc_paths == fresh.doc_paths
                && current.entries.len() == fresh.entries.len()
                && {
                    let mut old: Vec<&Entry> = current.entries.iter().collect();
                    let mut new: Vec<&Entry> = fresh.entries.iter().collect();
                    old.sort_unstable_by(|a, b| a.path.cmp(&b.path));
                    new.sort_unstable_by(|a, b| a.path.cmp(&b.path));
                    old == new
                }
        };
        if unchanged {
            return false;
        }
        *shared.write() = fresh;
        true
    }

    /// Reads one batch of events, applies it, and reports whether the index changed.
    fn step<Fd: AsFd>(
        &mut self,
        fd: &OwnedFd,
        reader: &mut inotify::Reader<'_, Fd>,
        shared: &Shared,
        roots: &[PathBuf],
    ) -> io::Result<bool> {
        // A due deferred rebuild runs before any read: it never waits for the next event.
        if self.overflow_ready() {
            return Ok(self.rebuild(fd, shared, roots));
        }
        let mut batch = Batch::default();
        self.collect(&mut batch, next_event(reader)?);
        for _ in 1..MAX_EVENTS_PER_STEP {
            if reader.is_buffer_empty() {
                break;
            }
            self.collect(&mut batch, next_event(reader)?);
        }
        self.overflow_pending |= batch.overflow;
        // The kernel dropped events, so the index is rebuilt from a fresh walk.
        // Within one read several overflows already coalesce via `batch.overflow`;
        // across steps, a repeat overflow inside the coalesce window only marks
        // the rebuild pending. The pending rebuild runs on the first step after
        // the window, once the burst has had a chance to subside. Events already
        // read in this batch are still committed now: the read consumed them, so
        // discarding the batch would ACK events no path applied (the deferred
        // walk does not watch folders created in the window until it runs).
        if self.overflow_pending && !self.overflow_ready() {
            return Ok(self.commit(fd, shared, roots, batch));
        }
        if self.overflow_pending {
            return Ok(self.rebuild(fd, shared, roots));
        }
        Ok(self.commit(fd, shared, roots, batch))
    }
}

fn next_event<Fd: AsFd>(reader: &mut inotify::Reader<'_, Fd>) -> io::Result<Event> {
    let event = reader.next()?;
    Ok(Event {
        wd: event.wd(),
        flags: event.events(),
        name: event
            .file_name()
            .and_then(|name| name.to_str().ok().map(str::to_owned)),
    })
}

/// The inotify descriptor and its watches. Created before the initial walk so that changes made
/// while the walk runs are queued in the kernel and applied by the first batch.
pub struct Session {
    fd: OwnedFd,
    watcher: Watcher,
}

impl Session {
    /// Opens the descriptor and watches the roots.
    pub fn new(roots: &[PathBuf]) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::CLOEXEC)?;
        let mut watcher = Watcher::default();
        for root in roots {
            watcher.watch(&fd, root);
        }
        Ok(Self { fd, watcher })
    }

    /// Watches one folder the walk has read. Folders beyond the budget stay unwatched.
    pub fn watch_dir(&mut self, dir: &Path) {
        self.watcher.watch(&self.fd, dir);
    }

    /// Runs the watcher until the kernel fails the descriptor. `on_change` runs after each batch
    /// that changed the index. Blocks the calling thread, which is meant to be the index worker.
    pub fn run(
        mut self,
        shared: Shared,
        roots: Vec<PathBuf>,
        mut on_change: impl FnMut(),
    ) -> io::Result<()> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        loop {
            // Wait to a pending rebuild's deadline so it falls due even if no
            // further event unblocks `read`, but poll the descriptor instead of
            // sleeping: an event arriving during the window wakes the poll at
            // once and `step` applies it promptly, not only at the deadline.
            // With nothing pending, block in `read` as before: no idle wakeups.
            // A passed deadline skips the poll entirely, so a due rebuild runs
            // in `step` on this pass and cannot spin.
            if let Some(deadline) = self.watcher.overflow_deadline() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if !remaining.is_zero()
                    && !flamewm_reactor::pidfd::wait_readable(self.fd.as_fd(), remaining)?
                    && Instant::now() < deadline
                {
                    // The poll timed out marginally early: wait out the rest
                    // rather than blocking in `read` past the deadline.
                    continue;
                }
            }
            if self.watcher.step(&self.fd, &mut reader, &shared, &roots)? {
                on_change();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("finder-watch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs")).unwrap();
        root
    }

    /// Runs the watcher over `root` with one indexed folder, returning the reader's parts.
    fn setup(root: &Path) -> (OwnedFd, Watcher, Shared, Vec<PathBuf>) {
        let roots = vec![root.to_path_buf()];
        let shared = Shared::default();
        *shared.write() = index::walk(
            &roots,
            index::MAX_ENTRIES,
            index::MAX_DEPTH,
            index::WALK_BUDGET,
        );
        let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
        let mut watcher = Watcher::default();
        let entries = shared.read().entries.clone();
        watcher.watch_all(&fd, &roots, &entries);
        (fd, watcher, shared, roots)
    }

    fn paths(shared: &Shared) -> Vec<String> {
        let mut paths: Vec<String> = shared
            .read()
            .entries
            .iter()
            .map(|e| e.path.to_string())
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn created_and_removed_files_reach_the_index_in_one_step() {
        let root = scratch("files");
        let (fd, mut watcher, shared, roots) = setup(&root);
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);

        let made = root.join("notes.txt");
        fs::write(&made, "hello").unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        assert!(paths(&shared).contains(&made.to_string_lossy().into_owned()));

        fs::remove_file(&made).unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        assert!(!paths(&shared).contains(&made.to_string_lossy().into_owned()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn new_folders_are_scanned_and_removed_with_their_contents() {
        let root = scratch("tree");
        let (fd, mut watcher, shared, roots) = setup(&root);
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);

        let nested = root.join("project/src");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("main.rs"), "fn main() {}").unwrap();
        // The folder appears first; the file may land in the same or a later batch.
        while !paths(&shared).iter().any(|p| p.ends_with("main.rs")) {
            assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        }

        fs::remove_dir_all(root.join("project")).unwrap();
        while paths(&shared).iter().any(|p| p.contains("/project")) {
            assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hidden_names_are_never_added() {
        let root = scratch("hidden");
        let (fd, mut watcher, shared, roots) = setup(&root);
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);

        fs::write(root.join(".secret"), "x").unwrap();
        fs::write(root.join("visible.txt"), "x").unwrap();
        while !paths(&shared).iter().any(|p| p.ends_with("visible.txt")) {
            assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        }
        assert!(!paths(&shared).iter().any(|p| p.ends_with(".secret")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn subtree_check_matches_whole_components_only() {
        let roots: HashSet<PathBuf> = [PathBuf::from("/home/a/proj")].into_iter().collect();
        assert!(beneath(Path::new("/home/a/proj"), &roots, true));
        assert!(!beneath(Path::new("/home/a/proj"), &roots, false));
        assert!(beneath(
            Path::new("/home/a/proj/src/main.rs"),
            &roots,
            false
        ));
        assert!(!beneath(Path::new("/home/a/project"), &roots, true));
    }

    #[test]
    fn an_empty_batch_reports_no_change() {
        let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
        assert!(!Watcher::default().commit(&fd, &Shared::default(), &[], Batch::default()));
    }

    #[test]
    fn coalesced_events_publish_once_and_skip_no_op_revisions() {
        let root = scratch("coalesce");
        let (fd, mut watcher, shared, roots) = setup(&root);
        let wd = *watcher
            .dirs
            .iter()
            .find(|(_, path)| *path == &root)
            .unwrap()
            .0;
        let file = root.join("notes.txt");
        fs::write(&file, "new").unwrap();
        for changed in [true, false] {
            let revision = shared.read().revision;
            let mut batch = Batch::default();
            for flags in [ReadFlags::CREATE, ReadFlags::CLOSE_WRITE, ReadFlags::ATTRIB] {
                watcher.collect(
                    &mut batch,
                    Event {
                        wd,
                        flags,
                        name: Some("notes.txt".into()),
                    },
                );
            }
            assert_eq!(batch.paths.len(), 1);
            assert_eq!(watcher.commit(&fd, &shared, &roots, batch), changed);
            assert_eq!(shared.read().revision != revision, changed);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_retains_identity_and_writes_refresh_hard_link_aliases() {
        let root = scratch("identity");
        let original = root.join("original.txt");
        let alias = root.join("alias.txt");
        let renamed = root.join("renamed.txt");
        fs::write(&original, "old").unwrap();
        fs::hard_link(&original, &alias).unwrap();
        let (fd, mut watcher, shared, roots) = setup(&root);
        let original_id = shared
            .read()
            .entries
            .iter()
            .find(|entry| entry.path.as_ref() == original.to_str().unwrap())
            .unwrap()
            .file_id();
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);

        fs::rename(&original, &renamed).unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        assert!(!paths(&shared).contains(&original.to_string_lossy().into_owned()));
        fs::write(&renamed, "updated").unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        for path in [&alias, &renamed] {
            let view = shared.read();
            let entry = view
                .entries
                .iter()
                .find(|entry| entry.path.as_ref() == path.to_str().unwrap())
                .unwrap();
            assert_eq!(entry.size, 7);
            assert!(original_id.is_some());
            assert_eq!(entry.file_id(), original_id);
        }

        fs::remove_file(&renamed).unwrap();
        fs::write(&renamed, "replacement").unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        let view = shared.read();
        assert_eq!(
            view.entries
                .iter()
                .find(|entry| entry.name() == "alias.txt")
                .unwrap()
                .size,
            7
        );
        let replacement = view
            .entries
            .iter()
            .find(|entry| entry.name() == "renamed.txt")
            .unwrap();
        assert_ne!(replacement.file_id(), original_id);
        assert_eq!(replacement.size, 11);
        drop(view);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn directory_rename_retires_old_paths_and_watches_the_destination() {
        let root = scratch("directory-rename");
        let docs = root.join("docs");
        fs::write(docs.join("old.txt"), "x").unwrap();
        let (fd, mut watcher, shared, roots) = setup(&root);
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&fd, &mut buffer);
        let moved = root.join("moved");
        fs::rename(docs, &moved).unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        assert!(paths(&shared).contains(&moved.join("old.txt").to_string_lossy().into_owned()));
        assert!(!paths(&shared).iter().any(|path| path.contains("/docs")));

        let new = moved.join("new.txt");
        fs::write(&new, "x").unwrap();
        assert!(watcher.step(&fd, &mut reader, &shared, &roots).unwrap());
        assert!(paths(&shared).contains(&new.to_string_lossy().into_owned()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn watch_budget_is_enforced() {
        let root = scratch("budget");
        let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
        let mut watcher = Watcher::default();
        for i in 0..MAX_WATCHES {
            watcher
                .dirs
                .insert(i as i32 + 1_000_000, PathBuf::from(i.to_string()));
        }
        assert!(
            !watcher.watch(&fd, &root.join("docs")),
            "a full budget refuses new watches"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn walk_arms_one_watch_per_folder_and_catches_changes_made_during_it() {
        let root = scratch("armed");
        fs::create_dir_all(root.join("a/b")).unwrap();
        let roots = vec![root.clone()];
        let mut session = Session::new(&roots).unwrap();
        let mut visits = 0;
        let shared = Shared::default();
        *shared.write() = index::walk_watched(
            &roots,
            index::MAX_ENTRIES,
            index::MAX_DEPTH,
            index::WALK_BUDGET,
            |dir| {
                visits += 1;
                session.watch_dir(dir);
            },
        );
        // Work count: root, docs, a and a/b are each read once and each gets one watch.
        assert_eq!(visits, 4);
        assert_eq!(session.watcher.dirs.len(), 4);

        // A file created after the walk is queued by the kernel and applied by the first step.
        fs::write(root.join("a/b/late.txt"), "x").unwrap();
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(&session.fd, &mut buffer);
        assert!(
            session
                .watcher
                .step(&session.fd, &mut reader, &shared, &roots)
                .unwrap()
        );
        assert!(paths(&shared).iter().any(|p| p.ends_with("late.txt")));
        fs::remove_dir_all(root).unwrap();
    }
}
