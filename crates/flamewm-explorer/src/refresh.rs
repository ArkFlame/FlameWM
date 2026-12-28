//! Live directory refresh: an inotify watch on the visible directory on a helper thread.
//! Bursts of events are coalesced on the trailing edge; `notify` runs once, `QUIET` after the last
//! drained batch, so a burst (archive extraction, large copy) flushes its final event instead of
//! firing once per `QUIET` mid-burst. A burst that never goes quiet (continuous `MODIFY` events)
//! still repaints once per `MAX_WAIT` so the listing never freezes behind it.
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::Entry;
use flamewm_desktop_core::watcher::{WatchEvent, WatchEventKind, reduce};
use flamewm_integrations_linux::device_watch::{
    POLL_RETRY_PAUSE, stop_and_join, stop_requested_within,
};
use inotify::{Inotify, WatchMask};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

pub const QUIET: Duration = Duration::from_millis(200);

/// Upper bound on how long a burst may defer its refresh. `MASK` includes `MODIFY`, so a large
/// copy into the visible directory emits events continuously; without this cap the listing would
/// not repaint until the copy ended. One refresh per second during such a burst keeps the view
/// live while still coalescing the hundreds of events behind it.
pub const MAX_WAIT: Duration = Duration::from_secs(1);

/// Reads per `poll` wakeup (each fills at most the 4 KiB buffer). The inotify fd is level-triggered,
/// so events left in the kernel queue wake the next `poll` at once; the cap only stops a flood from
/// holding the thread (and the stop check, and the quiet-window clock) inside one drain.
const MAX_READS_PER_WAKE: usize = 16;

/// Delay before a watch that could not be re-armed is tried again. A folder that is gone stays
/// unwatched until it returns or the watch is dropped.
const REARM_RETRY: Duration = Duration::from_secs(2);

const MASK: WatchMask = WatchMask::CREATE
    .union(WatchMask::DELETE)
    .union(WatchMask::MODIFY)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::ATTRIB)
    .union(WatchMask::CLOSE_WRITE)
    .union(WatchMask::DELETE_SELF)
    .union(WatchMask::MOVE_SELF);

/// Opens an inotify instance and watches `dir` with [`MASK`]. Used at spawn and to re-arm after a
/// failed read, so both paths watch the same way.
fn open_watch(dir: &Path) -> io::Result<Inotify> {
    let inotify = Inotify::init()?;
    inotify.watches().add(dir, MASK)?;
    Ok(inotify)
}

/// Replaces the instance with a fresh watch on `dir`. Dropping the old instance removes its watch,
/// so a folder that moved away stops reporting. Returns whether `dir` is watched again.
fn rearm(inotify: &mut Inotify, dir: &Path) -> bool {
    match open_watch(dir) {
        Ok(fresh) => {
            *inotify = fresh;
            true
        }
        Err(_) => false,
    }
}

/// Whether a burst says the watch itself ended: `IN_IGNORED` after a delete or unmount, or
/// `IN_DELETE_SELF` and `IN_MOVE_SELF`. The instance reports nothing about the path after that.
fn watch_invalidated(events: &[WatchEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event.kind, WatchEventKind::Invalidated))
}

/// Pure coalescing rule: fire once there is a pending change and the quiet period has elapsed
/// since the last drained batch.
#[must_use]
pub fn should_fire(pending_since: Option<Instant>, now: Instant) -> bool {
    pending_since.is_some_and(|since| now.duration_since(since) >= QUIET)
}

/// Liveness bound for a burst that never goes quiet: fire once the burst has run for `MAX_WAIT`.
#[must_use]
pub fn burst_forced(burst_start: Option<Instant>, now: Instant) -> bool {
    burst_start.is_some_and(|since| now.duration_since(since) >= MAX_WAIT)
}

/// Whether a directory change must wait instead of relisting now. A hidden window paints nothing, so
/// its relist is deferred to uncover; a navigation, a running batch job or an open dialog would be
/// overwritten or interrupted by a relist, so those defer too.
#[must_use]
pub fn defer_directory_change(
    hidden: bool,
    navigating: bool,
    busy: bool,
    dialog_open: bool,
) -> bool {
    hidden || navigating || busy || dialog_open
}

/// Native event to the shared watcher contract. Cookie-bearing moves keep their pair identity;
/// overflow and watch invalidation become rescan signals with no path.
fn watch_event(event: &inotify::Event<&OsStr>) -> Option<WatchEvent> {
    let kind = if event.mask.intersects(inotify::EventMask::Q_OVERFLOW) {
        WatchEventKind::Overflow
    } else if event.mask.intersects(
        inotify::EventMask::IGNORED
            | inotify::EventMask::DELETE_SELF
            | inotify::EventMask::MOVE_SELF,
    ) {
        WatchEventKind::Invalidated
    } else if event.mask.intersects(inotify::EventMask::MOVED_FROM) {
        WatchEventKind::MoveFrom
    } else if event.mask.intersects(inotify::EventMask::MOVED_TO) {
        WatchEventKind::MoveTo
    } else if event.mask.intersects(inotify::EventMask::CREATE) {
        WatchEventKind::Create
    } else if event.mask.intersects(inotify::EventMask::DELETE) {
        WatchEventKind::Delete
    } else if event.mask.intersects(
        inotify::EventMask::MODIFY | inotify::EventMask::CLOSE_WRITE | inotify::EventMask::ATTRIB,
    ) {
        WatchEventKind::Modify
    } else {
        return None;
    };
    Some(WatchEvent {
        kind,
        path: event.name.map(PathBuf::from).unwrap_or_default(),
        cookie: event.cookie,
    })
}

/// What the reduced burst asks the UI to do. `Rescan` means the bounded reducer lost paths, so
/// only a complete listing recovers the final filesystem state; `Touched` keeps the affected
/// paths for an incremental consumer when no rescan is needed.
#[derive(Debug, PartialEq, Eq)]
enum RefreshPlan {
    Rescan,
    Touched(Vec<PathBuf>),
}

impl RefreshPlan {
    fn apply(self, rescan: impl FnOnce(), apply_touched: impl FnOnce(&[PathBuf])) {
        match self {
            Self::Rescan => rescan(),
            Self::Touched(paths) => apply_touched(&paths),
        }
    }
}

/// Append one drained inotify chunk to the pending burst. `read_any` counts raw events, including
/// masks with no typed meaning, so the refresh cadence does not depend on event classification.
fn drain_watch_chunk<E>(
    pending: &mut Vec<WatchEvent>,
    events: impl IntoIterator<Item = E>,
    map: impl Fn(&E) -> Option<WatchEvent>,
) -> bool {
    let mut read_any = false;
    for event in events {
        read_any = true;
        if let Some(typed) = map(&event) {
            pending.push(typed);
        }
    }
    read_any
}

fn plan_refresh(events: &[WatchEvent]) -> RefreshPlan {
    let batch = reduce(events);
    if batch.requires_rescan || batch.watcher_invalidated {
        // The capped set is intentionally discarded: one authoritative listing wins.
        return RefreshPlan::Rescan;
    }
    let mut paths = batch.touched;
    for (from, to) in batch.renames {
        paths.push(from);
        paths.push(to);
    }
    if paths.is_empty() {
        // An unmapped or empty burst keeps the old cadence with one full listing.
        RefreshPlan::Rescan
    } else {
        RefreshPlan::Touched(paths)
    }
}

/// Poll timeout in milliseconds: block indefinitely while idle, otherwise wake at the earlier of
/// the quiet deadline (last batch + `QUIET`) and the burst's max-wait deadline.
fn poll_timeout_ms(
    pending: Option<Instant>,
    burst_start: Option<Instant>,
    now: Instant,
) -> Option<i64> {
    let next = pending
        .map(|since| since + QUIET)
        .into_iter()
        .chain(burst_start.map(|since| since + MAX_WAIT))
        .min()?;
    Some(next.saturating_duration_since(now).as_millis() as i64 + 1)
}

/// Listings up to this many rows are fully re-statted by every live refresh: the cost is small and a
/// size or time change under an unchanged name shows at once.
pub const FULL_RESTAT_ROWS: usize = 500;
/// Above `FULL_RESTAT_ROWS`, a refresh re-stats this many rows past a rotating cursor. The cursor
/// advances one window per refresh and wraps to the top once the next window would pass the last
/// row, so every row is re-statted within one lap (at most `rows / ROTATING_RESTAT_ROWS + 2`
/// refreshes, counting the wrap): a stale fact is bounded, never kept for good.
pub const ROTATING_RESTAT_ROWS: usize = 200;

/// Sorted-listing indexes that a live refresh must lstat even when a cached fact exists. Named
/// changes (see `FactCache::carry_into`) are lstat'ed on top of this window.
#[must_use]
pub fn restat_window(total: usize, rotation: usize) -> Range<usize> {
    if total <= FULL_RESTAT_ROWS {
        return 0..total;
    }
    let start = rotation % total;
    start..(start + ROTATING_RESTAT_ROWS).min(total)
}

/// Cursor for the next refresh. Small listings keep no cursor.
#[must_use]
pub fn next_rotation(total: usize, rotation: usize) -> usize {
    if total <= FULL_RESTAT_ROWS {
        return 0;
    }
    let next = rotation % total + ROTATING_RESTAT_ROWS;
    if next >= total { 0 } else { next }
}

/// The facts a cache keeps for one row: exactly what a live refresh copies back (size, time, lock)
/// and what decides whether they still apply (kind). The name is the map key, so the row's path is
/// not stored.
#[derive(Debug, Clone, Copy)]
pub struct CachedFacts {
    size: u64,
    modified: Option<SystemTime>,
    locked: bool,
    directory: bool,
    symlink: bool,
    facts_pending: bool,
}

impl From<&Entry> for CachedFacts {
    fn from(row: &Entry) -> Self {
        Self {
            size: row.size,
            modified: row.modified,
            locked: row.locked,
            directory: row.directory,
            symlink: row.symlink,
            facts_pending: row.facts_pending,
        }
    }
}

/// A cached row may supply facts only when the fresh readdir row has the same kind. Symlinks always
/// re-stat: a link's target folder-ness can change while the link itself does not.
#[must_use]
pub fn reusable(fresh: &Entry, known: &CachedFacts) -> bool {
    !fresh.symlink && !known.symlink && !known.facts_pending && fresh.directory == known.directory
}

/// Whether a fresh listing would paint exactly what the shown one paints: same rows in the same order,
/// with the same name, kind, size, time and lock badge. A burst that changes nothing visible (a write
/// that leaves size and time equal, an attribute touch) then skips the repaint and the row rebuild.
/// Pairwise on purpose: the order is part of what is shown.
#[must_use]
pub fn listing_unchanged(shown: &[Entry], fresh: &[Entry]) -> bool {
    shown.len() == fresh.len()
        && shown.iter().zip(fresh).all(|(a, b)| {
            a.path == b.path
                && a.name == b.name
                && a.directory == b.directory
                && a.symlink == b.symlink
                && a.size == b.size
                && a.modified == b.modified
                && a.locked == b.locked
                && a.facts_pending == b.facts_pending
        })
}

/// Typed events one burst may hold before it collapses to a single `Overflow`. A burst flushes at
/// `MAX_WAIT`, so without this cap a sustained flood (a large copy) grows the pending vector without
/// bound. `Overflow` makes the reducer demand one authoritative rescan, which is what the flood needs.
const MAX_PENDING_EVENTS: usize = 4096;

/// Collapses an oversized burst to one `Overflow` sentinel; the rescan it forces reads the final state.
fn cap_pending_events(pending: &mut Vec<WatchEvent>) {
    if pending.len() > MAX_PENDING_EVENTS {
        pending.clear();
        pending.push(WatchEvent {
            kind: WatchEventKind::Overflow,
            path: PathBuf::new(),
            cookie: 0,
        });
    }
}

/// Most entry names one refresh may re-stat by name. Past this (or any overflow, invalidation, or
/// name that is not UTF-8) the change set is unknown and the rotating window bounds staleness.
pub const MAX_CHANGED_NAMES: usize = 256;

/// Names of the direct children the burst changed, or `None` when they are unknown. Overflow,
/// invalidation, an empty or non-UTF-8 name, and passing the cap all yield `None` (unknown), which
/// is the safe fallback: the rotating window then bounds staleness.
#[must_use]
pub fn changed_names(events: &[WatchEvent]) -> Option<Vec<OsString>> {
    let mut names: Vec<OsString> = Vec::new();
    for event in events {
        if matches!(
            event.kind,
            WatchEventKind::Overflow | WatchEventKind::Invalidated
        ) {
            return None;
        }
        let name = event.path.as_os_str();
        if name.is_empty() || name.to_str().is_none() {
            return None;
        }
        if !names.iter().any(|known| known == name) {
            names.push(name.to_os_string());
        }
        if names.len() > MAX_CHANGED_NAMES {
            return None;
        }
    }
    (!names.is_empty()).then_some(names)
}

/// Unions two change sets for coalesced refreshes. `None` is unknown and absorbs the other side:
/// an unknown set stays unknown, and a union that passes the cap becomes unknown.
#[must_use]
pub fn union_changed(
    carried: Option<Vec<OsString>>,
    next: Option<Vec<OsString>>,
) -> Option<Vec<OsString>> {
    let mut names = carried?;
    for name in next? {
        if !names.contains(&name) {
            names.push(name);
        }
        if names.len() > MAX_CHANGED_NAMES {
            return None;
        }
    }
    Some(names)
}

/// Facts of the last complete listing of one folder, kept by the scan worker. A live refresh lists
/// names again (cheap readdir) and copies the cached size, time and lock state onto rows whose name
/// and kind are unchanged. Only new names, the changed names and the rotating window are lstat'ed.
/// When the watcher cannot name the changes (overflow, invalidation, cap), the window alone bounds
/// staleness.
#[derive(Debug, Default)]
pub struct FactCache {
    path: PathBuf,
    /// Keyed by the child's file name: every row is a direct child of `path`, so the name identifies it.
    rows: HashMap<OsString, CachedFacts>,
    rotation: usize,
}

impl FactCache {
    /// Copies cached facts onto a fresh, sorted listing whose rows are all still pending. The rotating
    /// window always stays pending, and the `changed` names (when known) stay pending too, so a named
    /// change is seen at once even when its row sits outside the window. Returns how many rows were
    /// carried.
    pub fn carry_into(
        &self,
        dir: &Path,
        listing: &mut [Entry],
        changed: Option<&[OsString]>,
    ) -> usize {
        if self.path != dir {
            return 0;
        }
        let window = restat_window(listing.len(), self.rotation);
        let named: HashSet<&OsStr> = changed
            .unwrap_or_default()
            .iter()
            .map(OsString::as_os_str)
            .collect();
        let mut carried = 0;
        for (index, row) in listing.iter_mut().enumerate() {
            // Match the exact OS name: `row.name` is lossy, so a non-UTF-8 change would miss.
            let Some(name) = row.path.file_name() else {
                continue;
            };
            if window.contains(&index) || named.contains(name) {
                continue;
            }
            let Some(known) = self.rows.get(name) else {
                continue;
            };
            if !reusable(row, known) {
                continue;
            }
            row.size = known.size;
            row.modified = known.modified;
            row.locked = known.locked;
            row.facts_pending = false;
            carried += 1;
        }
        carried
    }

    /// Copies the last-known facts of `dir` onto rows that are still pending, keeping
    /// `facts_pending` set so the UI can label them provisional rather than fresh. A pending row is
    /// one the rotating window, a named change or an unusable cache entry left for the fill; when
    /// this folder was listed before, its last facts beat a blank placeholder. The visible-first
    /// fill re-stats every pending row and its Facts batch replaces these values by index, so a
    /// provisional fact never outlives revalidation. New names (no cached row) and the first
    /// listing of a folder stay placeholders. Returns how many rows were filled provisionally.
    pub fn carry_into_provisional(&self, dir: &Path, listing: &mut [Entry]) -> usize {
        if self.path != dir {
            return 0;
        }
        let mut carried = 0;
        for row in listing.iter_mut().filter(|row| row.facts_pending) {
            let Some(known) = row.path.file_name().and_then(|name| self.rows.get(name)) else {
                continue;
            };
            // Same kind and a filled known row only: reuse the carry rule so a cached file's facts
            // never paint a row that is now a folder or a symlink whose target changed.
            if !reusable(row, known) {
                continue;
            }
            row.size = known.size;
            row.modified = known.modified;
            row.locked = known.locked;
            carried += 1;
        }
        carried
    }

    /// Caches a fully filled `listing` of `dir`. Only the facts are kept, keyed by each row's file name,
    /// so the caller keeps its rows and can publish them without a copy. The rotation of `previous`
    /// advances when it is the same folder; any other folder starts again at the top.
    #[must_use]
    pub fn after_listing(previous: Option<&Self>, dir: &Path, listing: &[Entry]) -> Self {
        let rotation = match previous {
            Some(known) if known.path == dir => next_rotation(listing.len(), known.rotation),
            _ => 0,
        };
        let mut rows: HashMap<OsString, CachedFacts> = HashMap::with_capacity(listing.len());
        for row in listing {
            if let Some(name) = row.path.file_name() {
                rows.insert(name.to_os_string(), CachedFacts::from(row));
            }
        }
        Self {
            path: dir.to_path_buf(),
            rows,
            rotation,
        }
    }
}

/// Owns the watch thread. The thread blocks in `poll` on the inotify fd and a stop pipe, so an idle
/// watch costs no wakeups. Dropping it writes the stop pipe and joins the thread.
pub struct DirWatch {
    stop_tx: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl DirWatch {
    /// `notify` gets the changed child names of the burst, or `None` when they are unknown.
    pub fn spawn(
        dir: &Path,
        notify: impl Fn(Option<Vec<OsString>>) + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn_counting(dir, notify, None)
    }

    /// `wakeups` counts every return from `poll`; tests use it to prove an idle watch does not tick.
    fn spawn_counting(
        dir: &Path,
        notify: impl Fn(Option<Vec<OsString>>) + Send + 'static,
        wakeups: Option<Arc<AtomicUsize>>,
    ) -> io::Result<Self> {
        let watched = dir.to_path_buf();
        let mut inotify = open_watch(dir)?;
        let (stop_rx, stop_tx) = rustix::pipe::pipe().map_err(io::Error::from)?;
        let thread = thread::Builder::new()
            .name("explorer-refresh".into())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                let mut buffer = [0_u8; 4096];
                // True while `poll` keeps failing; one rescan per failure run, not one per retry.
                let mut poll_failing = false;
                // Last drained batch: the quiet deadline counts from here.
                let mut pending: Option<Instant> = None;
                // First batch of the current burst: bounds how long continuous churn may defer.
                let mut burst_start: Option<Instant> = None;
                // Typed events for the whole burst, held until the quiet/max-wait deadline so a
                // rename split across buffers or wakeups still reaches the reducer as one pair.
                let mut pending_events: Vec<WatchEvent> = Vec::new();
                // Set while the watch is invalid and not yet re-armed; retried every `REARM_RETRY`.
                let mut rearm_due = false;
                loop {
                    let now = Instant::now();
                    let mut timeout_ms = poll_timeout_ms(pending, burst_start, now);
                    if rearm_due {
                        let retry_ms = REARM_RETRY.as_millis() as i64;
                        timeout_ms = Some(timeout_ms.map_or(retry_ms, |ms| ms.min(retry_ms)));
                    }
                    let timeout = timeout_ms.map(|ms| Timespec {
                        tv_sec: (ms / 1000) as _,
                        tv_nsec: ((ms % 1000) * 1_000_000) as _,
                    });
                    let mut fds = [
                        PollFd::new(&inotify, PollFlags::IN),
                        PollFd::new(&stop_rx, PollFlags::IN),
                    ];
                    match poll(&mut fds, timeout.as_ref()) {
                        Ok(_) => poll_failing = false,
                        Err(Errno::INTR) => continue,
                        // A failed poll must not end the watch: the listing would stop following the
                        // directory for the rest of the session. Rescan once, then retry on a pause.
                        Err(_) => {
                            if !poll_failing {
                                notify(None);
                                poll_failing = true;
                            }
                            if stop_requested_within(&stop_rx, POLL_RETRY_PAUSE) {
                                break;
                            }
                            continue;
                        }
                    }
                    if let Some(wakeups) = &wakeups {
                        wakeups.fetch_add(1, Ordering::Relaxed);
                    }
                    let stop_ready = fds[1]
                        .revents()
                        .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR);
                    let inotify_ready = fds[0].revents().intersects(PollFlags::IN);
                    if stop_ready {
                        break;
                    }
                    if rearm_due && rearm(&mut inotify, &watched) {
                        // Events of the gap were never read, so the folder gets one full listing.
                        rearm_due = false;
                        notify(None);
                    }
                    if inotify_ready {
                        // Drain the whole kernel queue per wakeup instead of one 4 KiB buffer:
                        // a burst larger than the buffer used to return to `poll` for each chunk,
                        // rebuilding the poll set and re-reading the clock every time.
                        let mut had_events = false;
                        let mut read_failed = false;
                        for _ in 0..MAX_READS_PER_WAKE {
                            match inotify.read_events(&mut buffer) {
                                Ok(events) => {
                                    if !drain_watch_chunk(&mut pending_events, events, watch_event)
                                    {
                                        break;
                                    }
                                    had_events = true;
                                }
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                                Err(_) => {
                                    read_failed = true;
                                    break;
                                }
                            }
                        }
                        if read_failed {
                            // The instance is unusable, so the events it held are gone. Watch again on a
                            // fresh instance and rescan after it is armed. Only a directory that no
                            // longer exists ends the watch, and it gets one final listing first.
                            pending_events.clear();
                            pending = None;
                            burst_start = None;
                            match open_watch(&watched) {
                                Ok(fresh) => inotify = fresh,
                                Err(_) => {
                                    notify(None);
                                    break;
                                }
                            }
                            notify(None);
                            continue;
                        }
                        cap_pending_events(&mut pending_events);
                        if had_events {
                            // Trailing edge: restart the quiet window on every drained batch, so
                            // a burst still longer than `QUIET` settles into one refresh after it
                            // ends rather than firing every `QUIET` while it runs. Only drained
                            // batches move the deadline; the final event is never lost.
                            let now = Instant::now();
                            pending = Some(now);
                            burst_start.get_or_insert(now);
                        }
                    }
                    let now = Instant::now();
                    if should_fire(pending, now) || burst_forced(burst_start, now) {
                        pending = None;
                        burst_start = None;
                        let events = std::mem::take(&mut pending_events);
                        if watch_invalidated(&events) {
                            rearm_due = true;
                        }
                        // Re-arm before the listing is requested, so a change made after this point
                        // reaches the new watch. A re-arm that closes a gap lists the folder in full.
                        if rearm_due && rearm(&mut inotify, &watched) {
                            rearm_due = false;
                            notify(None);
                        } else {
                            // `notify` requests one complete listing either way; the names only pick
                            // which rows re-stat. A rescanned burst reports unknown names, so the
                            // rotating window takes over. The names are capped in `changed_names`.
                            let names = changed_names(&events);
                            plan_refresh(&events).apply(|| notify(None), |_| notify(names.clone()));
                        }
                    }
                }
            })?;
        Ok(Self {
            stop_tx,
            thread: Some(thread),
        })
    }
}

impl Drop for DirWatch {
    fn drop(&mut self) {
        stop_and_join(&self.stop_tx, self.thread.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    #[test]
    fn coalescing_waits_for_quiet_period() {
        let t0 = Instant::now();
        assert!(!should_fire(None, t0 + Duration::from_secs(5)));
        assert!(!should_fire(Some(t0), t0 + Duration::from_millis(50)));
        assert!(should_fire(Some(t0), t0 + QUIET));
    }

    #[test]
    fn a_burst_that_never_goes_quiet_repaints_every_max_wait() {
        let t0 = Instant::now();
        assert!(!burst_forced(None, t0 + Duration::from_secs(5)));
        assert!(!burst_forced(
            Some(t0),
            (t0 + MAX_WAIT)
                .checked_sub(Duration::from_millis(1))
                .unwrap()
        ));
        assert!(burst_forced(Some(t0), t0 + MAX_WAIT));
        // Max-wait counts from the first batch of the burst, so continuous `MODIFY` events
        // (a large copy) still repaint instead of deferring until the copy ends.
        let last_batch = t0 + Duration::from_millis(900);
        assert_eq!(
            poll_timeout_ms(Some(last_batch), Some(t0), last_batch),
            Some(101),
            "quiet is 200 ms away but max-wait only 100 ms, so the earlier deadline wins"
        );
        assert_eq!(
            poll_timeout_ms(None, None, t0),
            None,
            "an idle watch blocks with no timeout"
        );
    }

    #[test]
    fn hidden_or_busy_window_defers_directory_change() {
        assert!(!defer_directory_change(false, false, false, false));
        assert!(
            defer_directory_change(true, false, false, false),
            "hidden window relists on uncover"
        );
        assert!(
            defer_directory_change(false, true, false, false),
            "navigation owns the listing"
        );
        assert!(
            defer_directory_change(false, false, true, false),
            "a batch job must not be interrupted"
        );
        assert!(
            defer_directory_change(false, false, false, true),
            "an open dialog must not be relisted under"
        );
    }

    #[test]
    fn creating_a_file_triggers_one_refresh_callback() {
        let dir = std::env::temp_dir().join(format!("flamewm-refresh-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let watch = DirWatch::spawn(&dir, move |_| {
            let _ = tx.send(());
        })
        .unwrap();
        fs::write(dir.join("new.txt"), b"hello").unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("refresh callback should fire after a file is created");
        drop(watch);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_is_rearmed_after_the_folder_is_moved_away_and_recreated() {
        let root =
            std::env::temp_dir().join(format!("flamewm-refresh-rearm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("Watched");
        fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let watch = DirWatch::spawn(&dir, move |names| {
            let _ = tx.send(names);
        })
        .unwrap();
        // The folder leaves the path (IN_MOVE_SELF) and a new folder takes its place.
        fs::rename(&dir, root.join("Moved")).unwrap();
        fs::create_dir_all(&dir).unwrap();
        // Probes written to the new folder must come back as named changes. Without the re-arm the
        // old instance keeps reading the moved folder, so no probe is ever reported by name.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut named = false;
        let mut probe = 0;
        while !named && Instant::now() < deadline {
            probe += 1;
            fs::write(dir.join(format!("probe-{probe}.txt")), b"x").unwrap();
            while let Ok(names) = rx.recv_timeout(Duration::from_millis(300)) {
                if names.is_some_and(|names| {
                    names
                        .iter()
                        .any(|name| name.to_string_lossy().starts_with("probe-"))
                }) {
                    named = true;
                    break;
                }
            }
        }
        drop(watch);
        let _ = fs::remove_dir_all(&root);
        assert!(
            named,
            "a re-armed watch must report named changes in the recreated folder"
        );
    }

    #[test]
    fn idle_watch_does_not_wake_and_drop_returns_promptly() {
        let dir = std::env::temp_dir().join(format!("flamewm-refresh-idle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let fired = Arc::new(AtomicUsize::new(0));
        let fired_in = Arc::clone(&fired);
        let watch = DirWatch::spawn_counting(
            &dir,
            move |_| {
                fired_in.fetch_add(1, Ordering::Relaxed);
            },
            Some(Arc::clone(&wakeups)),
        )
        .unwrap();
        // The old 50 ms poll loop woke about six times in this window; a blocked poll wakes zero times.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(
            wakeups.load(Ordering::Relaxed),
            0,
            "idle watch must block, not poll"
        );
        assert_eq!(fired.load(Ordering::Relaxed), 0);
        let started = Instant::now();
        drop(watch);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "drop must wake the blocked thread"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_burst_of_writes_fires_one_callback() {
        let dir =
            std::env::temp_dir().join(format!("flamewm-refresh-burst-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fired = Arc::new(AtomicUsize::new(0));
        let fired_in = Arc::clone(&fired);
        let watch = DirWatch::spawn(&dir, move |_| {
            fired_in.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        for index in 0..20 {
            fs::write(dir.join(format!("f{index}.txt")), b"x").unwrap();
        }
        thread::sleep(QUIET * 4);
        assert_eq!(
            fired.load(Ordering::Relaxed),
            1,
            "a burst inside the quiet period is one refresh"
        );
        drop(watch);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capped_burst_gets_one_authoritative_rescan_and_no_touched_updates() {
        let events: Vec<_> = (0..512)
            .map(|index| WatchEvent {
                kind: WatchEventKind::Create,
                path: PathBuf::from(format!("new/{index}")),
                cookie: 0,
            })
            .collect();
        let plan = plan_refresh(&events);
        assert_eq!(plan, RefreshPlan::Rescan);
        let mut rescans = 0;
        let mut applied = Vec::new();
        plan.apply(|| rescans += 1, |paths| applied.extend_from_slice(paths));
        assert_eq!(rescans, 1, "one authoritative listing for the whole burst");
        assert!(applied.is_empty(), "touched must be ignored after a rescan");
    }

    #[test]
    fn paired_rename_applies_both_paths_without_rescan() {
        let from = PathBuf::from("old.txt");
        let to = PathBuf::from("new.txt");
        let events = [
            WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: from.clone(),
                cookie: 7,
            },
            WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: to.clone(),
                cookie: 7,
            },
        ];
        let plan = plan_refresh(&events);
        assert_eq!(plan, RefreshPlan::Touched(vec![from.clone(), to.clone()]));
        plan.apply(
            || panic!("paired rename must not rescan"),
            |paths| assert_eq!(paths.to_vec(), vec![from, to]),
        );
    }

    fn apply_plan(plan: RefreshPlan) -> (usize, Vec<PathBuf>) {
        let mut rescans = 0;
        let mut applied = Vec::new();
        plan.apply(|| rescans += 1, |paths| applied.extend_from_slice(paths));
        (rescans, applied)
    }

    #[test]
    fn invalidated_and_mixed_rename_burst_discards_stale_notes_with_one_rescan() {
        let invalidated = [
            WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from("old.txt"),
                cookie: 3,
            },
            WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: PathBuf::from("new.txt"),
                cookie: 3,
            },
            WatchEvent {
                kind: WatchEventKind::Invalidated,
                path: PathBuf::new(),
                cookie: 0,
            },
            WatchEvent {
                kind: WatchEventKind::Create,
                path: PathBuf::from("extra.txt"),
                cookie: 0,
            },
        ];
        let (rescans, applied) = apply_plan(plan_refresh(&invalidated));
        assert_eq!(
            rescans, 1,
            "watch invalidation is one authoritative listing"
        );
        assert!(
            applied.is_empty(),
            "stale rename/touched notes must be dropped"
        );

        let mut overflowed = invalidated.to_vec();
        overflowed[2].kind = WatchEventKind::Overflow;
        let (rescans, applied) = apply_plan(plan_refresh(&overflowed));
        assert_eq!(rescans, 1);
        assert_eq!(applied.len(), 0);
    }

    #[test]
    fn rename_split_across_chunks_still_pairs_from_one_pending_vec() {
        let from = PathBuf::from("old.txt");
        let to = PathBuf::from("new.txt");
        let mut pending = Vec::new();
        assert!(drain_watch_chunk(
            &mut pending,
            [
                WatchEvent {
                    kind: WatchEventKind::MoveFrom,
                    path: from.clone(),
                    cookie: 12,
                },
                WatchEvent {
                    kind: WatchEventKind::Create,
                    path: PathBuf::from("unrelated.txt"),
                    cookie: 0,
                },
            ],
            |event: &WatchEvent| Some(event.clone()),
        ));
        assert!(drain_watch_chunk(
            &mut pending,
            [WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: to.clone(),
                cookie: 12,
            }],
            |event: &WatchEvent| Some(event.clone()),
        ));
        assert_eq!(
            plan_refresh(&pending),
            RefreshPlan::Touched(vec![PathBuf::from("unrelated.txt"), from, to,])
        );
    }
}

#[cfg(test)]
mod fact_cache_tests {
    use super::*;

    /// A readdir-only row: facts pending, as the lister returns it.
    fn pending(name: &str, directory: bool) -> Entry {
        let mut entry = Entry::new(
            PathBuf::from("/d").join(name),
            name.into(),
            directory,
            false,
            0,
            None,
        );
        // `Entry::new` defaults `facts_pending` to false; the lister sets it true for readdir rows.
        entry.facts_pending = true;
        entry
    }

    /// A row whose facts were filled by a stat.
    fn filled(name: &str, size: u64) -> Entry {
        let mut entry = pending(name, false);
        entry.size = size;
        entry.facts_pending = false;
        entry
    }

    fn folder(count: usize) -> Vec<Entry> {
        (0..count)
            .map(|i| filled(&format!("f{i}"), i as u64))
            .collect()
    }

    fn readdir(count: usize) -> Vec<Entry> {
        (0..count)
            .map(|i| pending(&format!("f{i}"), false))
            .collect()
    }

    #[test]
    fn small_listings_restat_every_row() {
        assert_eq!(restat_window(FULL_RESTAT_ROWS, 0), 0..FULL_RESTAT_ROWS);
        assert_eq!(restat_window(3, 2), 0..3);
        assert_eq!(next_rotation(FULL_RESTAT_ROWS, 300), 0);
    }

    #[test]
    fn large_listings_restat_a_rotating_slice() {
        assert_eq!(restat_window(10_000, 0), 0..200);
        assert_eq!(restat_window(10_000, 200), 200..400);
        assert_eq!(restat_window(10_000, 9_900), 9_900..10_000);
        assert_eq!(next_rotation(10_000, 9_700), 9_900);
        // 9_900 + 200 passes the last row: the cursor wraps to the top.
        assert_eq!(next_rotation(10_000, 9_900), 0);
        assert_eq!(restat_window(10_000, 10_100), 100..300);
    }

    #[test]
    fn every_row_is_restatted_within_one_lap() {
        // Starts at the last row so the first step is a one-row tail and the wrap to 0 is exercised.
        // Hand check: 501 -> 500, 0, 200, 400 (4 steps); 700 -> 699, 0, 200, 400, 600 (5);
        // 1037 -> 1036, 0, 200, 400, 600, 800, 1000 (7); 2000 -> 1999, 0..=1800 by 200, 1800 wraps (12).
        for total in [501_usize, 700, 1_037, 2_000] {
            let mut rotation = total - 1;
            let mut seen = vec![false; total];
            for _ in 0..(total / ROTATING_RESTAT_ROWS + 2) {
                for index in restat_window(total, rotation) {
                    seen[index] = true;
                }
                rotation = next_rotation(total, rotation);
            }
            assert!(
                seen.iter().all(|&s| s),
                "total {total} left a row unrestatted"
            );
        }
    }

    #[test]
    fn reuse_needs_the_same_kind_and_a_filled_known_row() {
        let known = CachedFacts::from(&filled("a", 1));
        assert!(reusable(&pending("a", false), &known));
        // The name is now a folder: the cached file facts do not apply.
        assert!(!reusable(&pending("a", true), &known));
        let mut link = filled("l", 1);
        link.symlink = true;
        assert!(!reusable(&pending("l", false), &CachedFacts::from(&link)));
        let mut fresh_link = pending("l", false);
        fresh_link.symlink = true;
        assert!(!reusable(&fresh_link, &known));
    }

    #[test]
    fn small_listings_and_other_folders_carry_nothing() {
        let cache = FactCache::after_listing(None, Path::new("/d"), &folder(3));
        let mut fresh = readdir(3);
        assert_eq!(cache.carry_into(Path::new("/d"), &mut fresh, None), 0);
        assert!(fresh.iter().all(|row| row.facts_pending));
        let mut big = readdir(600);
        assert_eq!(cache.carry_into(Path::new("/other"), &mut big, None), 0);
    }

    #[test]
    fn large_refresh_carries_everything_outside_the_window() {
        let dir = Path::new("/d");
        let cache = FactCache::after_listing(None, dir, &folder(600));
        let mut fresh = readdir(600);
        assert_eq!(cache.carry_into(dir, &mut fresh, None), 400);
        assert!(fresh[0].facts_pending);
        assert!(fresh[199].facts_pending);
        assert!(!fresh[200].facts_pending);
        assert_eq!(fresh[300].size, 300);
    }

    #[test]
    fn a_changed_size_is_picked_up_when_its_row_enters_the_window() {
        let dir = Path::new("/d");
        let mut cache = FactCache::after_listing(None, dir, &folder(600));
        for refresh in 0..3 {
            let mut fresh = readdir(600);
            cache.carry_into(dir, &mut fresh, None);
            // The disk now holds 42 bytes for f450. A pending row is what the fill would stat.
            for row in fresh.iter_mut().filter(|row| row.facts_pending) {
                row.size = if row.name == "f450" { 42 } else { 1 };
                row.facts_pending = false;
            }
            let seen = fresh[450].size;
            if refresh < 2 {
                assert_eq!(seen, 450);
            } else {
                assert_eq!(seen, 42);
            }
            cache = FactCache::after_listing(Some(&cache), dir, &fresh);
        }
    }

    #[test]
    fn a_renamed_or_deleted_name_is_never_carried() {
        let dir = Path::new("/d");
        let cache = FactCache::after_listing(None, dir, &folder(600));
        // f5 was renamed to g5 and f6 deleted. The renamed row is new (pending) and sits inside the
        // window; the 599 rows left minus the 200-row window are carried by name.
        let mut fresh = readdir(600);
        fresh[5].name = "g5".into();
        fresh[5].path = PathBuf::from("/d/g5");
        fresh.remove(6);
        let carried = cache.carry_into(dir, &mut fresh, None);
        assert_eq!(carried, 399);
        assert!(fresh[5].facts_pending);
        assert!(fresh.iter().all(|row| row.name != "f6"));
        assert!(!fresh[300].facts_pending);
    }

    fn event(kind: WatchEventKind, name: &str) -> WatchEvent {
        WatchEvent {
            kind,
            path: PathBuf::from(name),
            cookie: 0,
        }
    }

    fn names(list: &[&str]) -> Option<Vec<OsString>> {
        Some(list.iter().map(OsString::from).collect())
    }

    #[test]
    fn named_refresh_restats_the_named_rows_and_the_window() {
        let dir = Path::new("/d");
        let cache = FactCache::after_listing(None, dir, &folder(600));
        let mut fresh = readdir(600);
        let changed = [OsString::from("f5"), OsString::from("f300")];
        // Names known: the window (rows 0..200, rotation 0) stays pending and so do the named rows
        // f5 (inside it) and f300 (outside it). Pending = 200 + 1 = 201, carried = 600 - 201 = 399.
        assert_eq!(cache.carry_into(dir, &mut fresh, Some(&changed[..])), 399);
        assert!(fresh[0].facts_pending);
        assert!(fresh[5].facts_pending);
        assert!(fresh[199].facts_pending);
        assert!(!fresh[200].facts_pending);
        assert!(fresh[300].facts_pending);
        assert!(!fresh[400].facts_pending);
        assert_eq!(fresh[400].size, 400);
    }

    #[test]
    fn changed_names_collects_distinct_children() {
        let burst = [
            event(WatchEventKind::Create, "a"),
            event(WatchEventKind::Modify, "b"),
            event(WatchEventKind::Modify, "a"),
        ];
        assert_eq!(changed_names(&burst), names(&["a", "b"]));
    }

    #[test]
    fn changed_names_is_unknown_on_overflow_invalidation_or_nameless_events() {
        let overflow = [event(WatchEventKind::Overflow, "")];
        assert_eq!(changed_names(&overflow), None);
        let invalidated = [event(WatchEventKind::Invalidated, "")];
        assert_eq!(changed_names(&invalidated), None);
        let folder_itself = [
            event(WatchEventKind::Modify, "a"),
            event(WatchEventKind::Modify, ""),
        ];
        assert_eq!(changed_names(&folder_itself), None);
        assert_eq!(changed_names(&[]), None, "an empty burst names nothing");
    }

    #[test]
    fn oversized_burst_collapses_to_one_overflow_rescan() {
        let mut pending: Vec<WatchEvent> = (0..=MAX_PENDING_EVENTS)
            .map(|i| event(WatchEventKind::Modify, &format!("m{i}")))
            .collect();
        cap_pending_events(&mut pending);
        assert_eq!(pending.len(), 1);
        assert_eq!(plan_refresh(&pending), RefreshPlan::Rescan);
        let mut small = vec![event(WatchEventKind::Create, "a")];
        cap_pending_events(&mut small);
        assert_eq!(small.len(), 1, "a small burst keeps its events");
    }

    #[test]
    fn changed_names_caps_at_max_and_keeps_exactly_max() {
        let at_cap: Vec<WatchEvent> = (0..MAX_CHANGED_NAMES)
            .map(|i| event(WatchEventKind::Create, &format!("n{i}")))
            .collect();
        assert_eq!(
            changed_names(&at_cap).map(|v| v.len()),
            Some(MAX_CHANGED_NAMES)
        );
        let mut over = at_cap.clone();
        over.push(event(WatchEventKind::Create, "one_more"));
        assert_eq!(changed_names(&over), None);
    }

    #[test]
    fn union_absorbs_unknown_and_respects_the_cap() {
        assert_eq!(
            union_changed(names(&["a"]), names(&["b", "a"])),
            names(&["a", "b"])
        );
        assert_eq!(union_changed(None, names(&["b"])), None);
        assert_eq!(union_changed(names(&["a"]), None), None);
        let carried: Vec<OsString> = (0..200).map(|i| OsString::from(format!("c{i}"))).collect();
        let fresh: Vec<OsString> = (0..100).map(|i| OsString::from(format!("d{i}"))).collect();
        assert_eq!(union_changed(Some(carried.clone()), Some(fresh)), None);
        let repeat: Vec<OsString> = (0..150).map(|i| OsString::from(format!("c{i}"))).collect();
        let merged = union_changed(Some(carried), Some(repeat)).expect("duplicates fit");
        assert_eq!(merged.len(), 200);
    }
}
