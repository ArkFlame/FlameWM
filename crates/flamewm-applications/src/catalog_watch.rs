//! inotify watch over the XDG application directories. Kernel events replace the periodic stat
//! sweep of the shared catalog: a change makes the descriptor readable, the shell reactor calls
//! [`drain_catalog_watch`], and the drain invalidates the changed paths and queues a background
//! refresh of the catalog (never a scan on the reactor turn).
//!
//! The watch mirrors what the scan reads. A root is followed even when it is a symlink; a symlinked
//! subdirectory is not (the scan skips it too). A missing root is covered by its nearest existing
//! ancestor, so its creation is seen. Queue overflow, a full watch budget (`ENOSPC`) and a dead
//! descriptor leave the watch inactive: callers then use their slow fallback revalidation (see
//! [`catalog_watch_active`]). Changes that inotify cannot report (a symlinked `.desktop` file whose
//! target changes, a network mount) are still caught by that fallback.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

use crate::app_catalog::{
    CatalogWatchInvalidation, ready_shared_application_catalog,
};
use crate::desktop_entry::MAX_DESKTOP_SCAN_DEPTH;

/// Read buffer. The kernel never splits an event across `read` calls as long as the buffer holds
/// the largest event (16 bytes plus a 256-byte name), so this only sets how many events one read
/// returns.
const BUFFER_BYTES: usize = 16 * 1024;
/// Directories watched at once. Past this the watch goes inactive and the fallback covers the rest.
const MAX_WATCHES: usize = 1024;
/// `ENOSPC` from `inotify_add_watch`: the per-user watch limit is exhausted.
const ENOSPC: i32 = 28;

struct CatalogWatchState {
    fd: OwnedFd,
    watch: Mutex<Watch>,
}

static STATE: OnceLock<CatalogWatchState> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static CLAIMED: AtomicBool = AtomicBool::new(false);

/// Watch bookkeeping. Descriptors map to the directory path they were added under; the kernel
/// removes a descriptor itself (`IN_IGNORED`) when its directory goes away.
#[derive(Default)]
struct Watch {
    roots: Vec<PathBuf>,
    by_wd: HashMap<i32, PathBuf>,
    by_dir: BTreeMap<PathBuf, i32>,
    degraded: bool,
}

/// What one drain learned from the events it read.
#[derive(Default)]
struct Batch {
    changed: BTreeSet<PathBuf>,
    overflow: bool,
    rearm: bool,
}

/// Starts the watch over `roots` before the shared catalog is first scanned, so a change made during
/// that scan is already queued. A failure (no inotify, or no watch budget) leaves the watch inactive
/// and the callers on their fallback revalidation.
pub(crate) fn install_catalog_watch(roots: &[PathBuf]) {
    if STATE.get().is_some() {
        return;
    }
    let fd = match inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK) {
        Ok(fd) => fd,
        Err(error) => {
            eprintln!("flamewm-applications: catalog watch unavailable: {error}");
            return;
        }
    };
    let mut watch = Watch {
        roots: roots.to_vec(),
        ..Watch::default()
    };
    watch.sync(&fd);
    ACTIVE.store(!watch.degraded, Ordering::Release);
    // `set` fails only if another install won the race, which the `get` above already excludes
    // for this single caller; the loser's descriptor is dropped and closed.
    let _ = STATE.set(CatalogWatchState {
        fd,
        watch: Mutex::new(watch),
    });
}

/// True while the watch covers every application directory. Callers then revalidate on a long
/// safety-net interval; otherwise they use the shorter polled fallback.
#[must_use]
pub fn catalog_watch_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// Marks the watch unusable, so callers switch to the polled fallback. Used when the reactor cannot
/// take the descriptor; the watch itself stays installed and is never read again.
pub fn deactivate_catalog_watch() {
    ACTIVE.store(false, Ordering::Release);
}

/// Hands the descriptor to the reactor exactly once. `None` before the watch is installed, after
/// the first claim, or when no watch exists.
#[must_use]
pub fn claim_catalog_watch_fd() -> Option<RawFd> {
    let state = STATE.get()?;
    if CLAIMED.swap(true, Ordering::AcqRel) {
        None
    } else {
        Some(state.fd.as_raw_fd())
    }
}

/// Reads every queued event, applies it to the shared catalog and re-arms the watches. The reactor
/// calls this when the descriptor is readable; the tick that follows in the same turn publishes
/// the refreshed snapshot to the dock. Returns `false` once the descriptor is unusable, which turns
/// the watch inactive for good.
#[must_use]
pub fn drain_catalog_watch() -> bool {
    let Some(state) = STATE.get() else {
        return false;
    };
    let batch = {
        let mut watch = state.watch.lock().unwrap_or_else(PoisonError::into_inner);
        let batch = watch.drain(&state.fd);
        // A re-arm can exhaust the watch budget (`ENOSPC`, or `MAX_WATCHES`) mid-session. Without
        // this the callers would keep the long watched interval and miss changes in the new dirs.
        if watch.degraded {
            ACTIVE.store(false, Ordering::Release);
        }
        batch
    };
    let batch = match batch {
        Ok(batch) => batch,
        Err(error) => {
            eprintln!("flamewm-applications: catalog watch stopped: {error}");
            ACTIVE.store(false, Ordering::Release);
            return false;
        }
    };
    if batch.changed.is_empty() && !batch.overflow {
        return true;
    }
    // Events are consumed even before the shared catalog is ready. Readiness scans the roots after
    // the watch was installed, so anything an earlier drain consumed is already in that scan.
    if let Some(shared) = ready_shared_application_catalog() {
        let changed: Vec<PathBuf> = batch.changed.into_iter().collect();
        if batch.overflow {
            shared.invalidate_from_watch(CatalogWatchInvalidation::Overflow);
        } else {
            shared.invalidate_from_watch(CatalogWatchInvalidation::Paths(changed.as_slice()));
        }
        // The stat walk and parse of the changed dirs run on a worker: this callback is on the
        // shell's UI turn. The dock polls `catalog_refresh_in_flight` until the snapshot lands.
        crate::app_catalog::refresh_installed_applications_in_background();
    }
    true
}

impl Watch {
    /// Reads and classifies every queued event, then re-arms the watches when the tree changed shape.
    fn drain(&mut self, fd: &OwnedFd) -> io::Result<Batch> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); BUFFER_BYTES];
        let mut reader = inotify::Reader::new(fd, &mut buffer);
        let mut batch = Batch::default();
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            let (wd, flags) = (event.wd(), event.events());
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                batch.overflow = true;
                batch.rearm = true;
                continue;
            }
            if flags.contains(ReadFlags::IGNORED) {
                // The kernel dropped this watch (directory deleted or unmounted). Forget it so a
                // later `sync` re-adds the directory if it comes back.
                if let Some(dir) = self.by_wd.remove(&wd) {
                    self.by_dir.retain(|_, watched| *watched != wd);
                    if self.is_relevant(&dir) {
                        batch.changed.insert(dir);
                    }
                }
                batch.rearm = true;
                continue;
            }
            let Some(dir) = self.by_wd.get(&wd) else {
                continue;
            };
            let path = match event.file_name().and_then(|name| name.to_str().ok()) {
                Some(name) => dir.join(name),
                None => dir.clone(),
            };
            // Only paths on the way to, or inside, a root matter. Everything else in an ancestor
            // directory (the watch on a missing root's parent) is noise.
            if !self.is_relevant(&path) {
                continue;
            }
            if flags.contains(ReadFlags::ISDIR) {
                batch.rearm = true;
            }
            batch.changed.insert(path);
        }
        if batch.rearm {
            self.sync(fd);
        }
        Ok(batch)
    }

    fn is_relevant(&self, path: &Path) -> bool {
        self.roots
            .iter()
            .any(|root| path.starts_with(root) || root.starts_with(path))
    }

    /// Brings the watch set in line with the roots: every directory the scan would walk, and the
    /// nearest existing ancestor of each missing root.
    fn sync(&mut self, fd: &OwnedFd) {
        let roots = std::mem::take(&mut self.roots);
        for root in &roots {
            if root.is_dir() {
                // The root itself is followed (it may be a symlink), exactly as the scan follows it.
                self.add(fd, root, true);
                self.watch_subtree(fd, root, 0);
            } else if let Some(ancestor) = root.ancestors().skip(1).find(|path| path.is_dir()) {
                self.add(fd, ancestor, true);
            }
        }
        self.roots = roots;
    }

    fn watch_subtree(&mut self, fd: &OwnedFd, dir: &Path, depth: usize) {
        // Once the budget is out, `add` refuses every directory, so walking the rest of the tree on
        // each re-arm only costs `read_dir` calls. The degraded watch is inactive and the fallback runs.
        if depth >= MAX_DESKTOP_SCAN_DEPTH || self.degraded {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            // `file_type` does not follow links, so a symlinked subdirectory is skipped as in the scan.
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = entry.path();
            self.add(fd, &path, false);
            self.watch_subtree(fd, &path, depth + 1);
        }
    }

    fn add(&mut self, fd: &OwnedFd, dir: &Path, follow_symlink: bool) {
        if self.by_dir.contains_key(dir) {
            return;
        }
        if self.by_dir.len() >= MAX_WATCHES {
            self.degraded = true;
            return;
        }
        let mut flags = watch_flags();
        if !follow_symlink {
            flags |= WatchFlags::DONT_FOLLOW;
        }
        match inotify::add_watch(fd, dir, flags) {
            Ok(wd) => {
                // A second path naming an inode already watched shares its descriptor; events are
                // attributed to the first path, and the fallback still revalidates the second.
                self.by_wd.entry(wd).or_insert_with(|| dir.to_path_buf());
                self.by_dir.insert(dir.to_path_buf(), wd);
            }
            Err(error) => {
                if error.raw_os_error() == ENOSPC {
                    self.degraded = true;
                }
                eprintln!(
                    "flamewm-applications: catalog watch skipped {}: {error}",
                    dir.display()
                );
            }
        }
    }
}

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
}
