//! Icon watch set: every directory whose mtime reveals an added or removed icon.
//!
//! Nothing is dropped. The set is split into two tiers so one check stays bounded:
//! - hot: data dirs, search roots, and theme/size dirs (depth `0..=WATCH_HOT_DEPTH`).
//!   These are few and are where themes and sizes appear, so they are stat-ed on every check.
//! - cold: category dirs (depth `WATCH_HOT_DEPTH + 1..=WATCH_DEPTH`), where icons are actually
//!   added. Each check stat-s a round-robin window of at most `budget` of them, so a full
//!   sweep completes in about `WATCH_SWEEP_CHECKS` checks, and each check does bounded work.
//!
//! Every directory keeps the mtime it had at capture. Any mismatch means a rebuild. The stat sweep
//! reads only metadata; an armed index instead watches its directories with inotify (see
//! [`IndexWatcher`]), and the sweep is the fallback when the kernel cannot cover the set.

use super::*;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Depth below each search root that is watched for new icons.
pub(super) const WATCH_DEPTH: usize = 3;
/// Depths `0..=WATCH_HOT_DEPTH` are stat-ed on every check. Deeper depths are swept.
pub(super) const WATCH_HOT_DEPTH: usize = 2;
/// A full cold sweep takes about this many checks. Degraded mode checks every `POLL_INTERVAL`
/// (30s), so there a sweep takes minutes, not seconds.
pub(super) const WATCH_SWEEP_CHECKS: usize = 6;
/// Floor on cold stats per check, so small sets are covered in one or two checks.
pub(super) const WATCH_COLD_MIN_BUDGET: usize = 256;
/// Ceiling on cold stats per check. Above it the sweep simply takes longer; nothing is dropped.
pub(super) const WATCH_COLD_MAX_BUDGET: usize = 2048;

type Stamp = Option<SystemTime>;

#[derive(Debug, Default)]
pub(crate) struct WatchSet {
    pub(super) hot: Vec<(PathBuf, Stamp)>,
    pub(super) cold: Vec<(PathBuf, Stamp)>,
    /// Next cold index for the round-robin window.
    pub(super) cursor: AtomicUsize,
}

impl WatchSet {
    /// Enumerates the whole set and stamps every directory. Call before the lazy scan, so a
    /// change that lands after the stamp is seen by the next check instead of being lost.
    pub(super) fn capture(
        roots: &[PathBuf],
        data_dirs: &[PathBuf],
        listings: Option<&DirListings>,
    ) -> Self {
        let mut hot: Vec<PathBuf> = data_dirs.to_vec();
        hot.extend(roots.iter().cloned());
        let mut cold: Vec<PathBuf> = Vec::new();
        let mut level: Vec<PathBuf> = roots.to_vec();
        for depth in 0..WATCH_DEPTH {
            let next: Vec<PathBuf> = level
                .iter()
                .flat_map(|dir| child_dirs(dir, listings))
                .collect();
            if depth < WATCH_HOT_DEPTH {
                hot.extend(next.iter().cloned());
            } else {
                cold.extend(next.iter().cloned());
            }
            level = next;
        }
        Self {
            hot: hot.into_iter().map(stamped).collect(),
            cold: cold.into_iter().map(stamped).collect(),
            cursor: AtomicUsize::new(0),
        }
    }

    /// Every watched directory, hot then cold.
    #[cfg(test)]
    pub(super) fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.hot
            .iter()
            .chain(self.cold.iter())
            .map(|(path, _)| path)
    }

    /// Cold stats per check: a sweep share, clamped to the floor and ceiling.
    pub(super) fn budget(&self) -> usize {
        self.cold
            .len()
            .div_ceil(WATCH_SWEEP_CHECKS)
            .clamp(WATCH_COLD_MIN_BUDGET, WATCH_COLD_MAX_BUDGET)
    }

    /// True when a watched directory changed since capture. Stats every hot directory and the
    /// next `cold_budget` cold ones in round-robin order, then advances the cursor.
    pub(super) fn changed(&self, cold_budget: usize) -> bool {
        if self
            .hot
            .iter()
            .any(|(path, stamp)| stamp_of(path) != *stamp)
        {
            return true;
        }
        let total = self.cold.len();
        if total == 0 {
            return false;
        }
        let window = cold_budget.min(total);
        let start = self.cursor.load(Ordering::Relaxed) % total;
        let mut changed = false;
        for offset in 0..window {
            let (path, stamp) = &self.cold[(start + offset) % total];
            if stamp_of(path) != *stamp {
                changed = true;
                break;
            }
        }
        self.cursor
            .store((start + window) % total, Ordering::Relaxed);
        changed
    }

    /// Makes every directory look changed, so the next check rebuilds.
    pub(crate) fn force_stale(&mut self) {
        for (_, stamp) in self.hot.iter_mut().chain(self.cold.iter_mut()) {
            *stamp = Some(SystemTime::UNIX_EPOCH);
        }
        if self.hot.is_empty() && self.cold.is_empty() {
            self.hot
                .push((PathBuf::new(), Some(SystemTime::UNIX_EPOCH)));
        }
    }
}

fn stamp_of(path: &Path) -> Stamp {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn stamped(path: PathBuf) -> (PathBuf, Stamp) {
    let stamp = stamp_of(&path);
    (path, stamp)
}

pub(super) fn child_dirs(dir: &Path, listings: Option<&DirListings>) -> Vec<PathBuf> {
    dir_items(dir, listings)
        .iter()
        .filter(|item| item.is_dir && !item.name.as_bytes().starts_with(b"cursors"))
        .map(|item| item.path.clone())
        .collect()
}

/// Most inotify watches one index may hold. Above it the stat fallback covers the set instead.
const INOTIFY_MAX_WATCHES: usize = 4096;
/// Queue buffer for one inotify read. Large enough for many events with long names.
const INOTIFY_BUFFER: usize = 16 * 1024;
/// A change is rebuilt this long after its first event, so a burst of writes rebuilds once.
const INOTIFY_COALESCE: Duration = Duration::from_secs(1);
/// Least gap between two event-driven rebuilds. A churny directory (a writer adding a file every
/// second) would otherwise rebuild the full index each time its burst settles. Explicit checks
/// are not held to it.
const INOTIFY_MIN_REBUILD_INTERVAL: Duration = Duration::from_secs(5);
/// Stat-check cadence while inotify is unavailable, and as a backstop for missing directories.
const POLL_INTERVAL: Duration = Duration::from_secs(30);
/// Pause after a failed poll(2), so a persistent error cannot spin the thread.
const POLL_ERROR_BACKOFF: Duration = Duration::from_secs(1);

/// Directory events that can change an icon lookup. Content writes and attribute changes are left
/// out: the mtime-based check this replaces ignored them too.
fn watch_flags() -> WatchFlags {
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
}

/// True when an `add_watch` failure means the per-user watch limit is spent. Every later directory
/// would fail too, so arming stops there. Any other failure costs only its own directory.
fn stops_arming(err: rustix::io::Errno) -> bool {
    err == rustix::io::Errno::NOSPC
}

/// One inotify instance watching every directory of a [`WatchSet`].
struct DirWatch {
    fd: OwnedFd,
    /// True when some directory is not watched: missing at capture, refused by the kernel, or past
    /// the watch limit. Those cannot raise events, so the stat check runs at [`POLL_INTERVAL`] over
    /// the whole set and covers them.
    backstop: bool,
}

impl DirWatch {
    /// Watches every directory of `set` it can. None when the set is over the cap, inotify is
    /// unavailable, or nothing could be watched.
    fn arm(set: &WatchSet) -> Option<Self> {
        if set.hot.len() + set.cold.len() > INOTIFY_MAX_WATCHES {
            return None;
        }
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok()?;
        let mut backstop = false;
        let mut watched = 0usize;
        for (path, stamp) in set.hot.iter().chain(set.cold.iter()) {
            if stamp.is_none() {
                backstop = true;
                continue;
            }
            match inotify::add_watch(&fd, path, watch_flags()) {
                Ok(_) => watched += 1,
                Err(err) => {
                    backstop = true;
                    if stops_arming(err) {
                        break;
                    }
                }
            }
        }
        (watched > 0).then_some(Self { fd, backstop })
    }

    /// Reads every queued event. True when at least one arrived; a queue overflow counts.
    fn drain(&self) -> io::Result<bool> {
        let mut buffer = [MaybeUninit::<u8>::uninit(); INOTIFY_BUFFER];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        let mut any = false;
        loop {
            match reader.next() {
                Ok(_) => any = true,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(any),
                Err(err) => return Err(io::Error::from(err)),
            }
        }
    }
}

/// Keeps the inotify watch for the newest index and decides when it must be rebuilt.
///
/// Armed: directory events drive rebuilds, and the thread blocks with no timer. Degraded (or
/// backstopped): a stat check runs every [`POLL_INTERVAL`]. Either way, a full sweep at adoption
/// catches changes between the index's capture and the moment the watch was armed.
#[derive(Default)]
pub(crate) struct IndexWatcher {
    index: Option<Arc<IconLookupIndex>>,
    dir_watch: Option<DirWatch>,
    /// First unhandled change, if any. Its event-driven rebuild is due at [`event_rebuild_due`].
    dirty_since: Option<Instant>,
    last_poll: Option<Instant>,
    /// When the last rebuild ran, explicit or event-driven. Event-driven rebuilds wait out
    /// [`INOTIFY_MIN_REBUILD_INTERVAL`] from it.
    last_rebuild: Option<Instant>,
}

impl IndexWatcher {
    /// Arms the watch on `index`, the newest snapshot, and sweeps it once.
    pub(crate) fn adopt(&mut self, index: Arc<IconLookupIndex>, now: Instant) {
        self.dir_watch = DirWatch::arm(&index.watch);
        self.dirty_since = index.watch.changed(usize::MAX).then_some(now);
        self.last_poll = Some(now);
        self.index = Some(index);
    }

    /// Adopts `current` when it is not the armed snapshot, then runs due work. Returns a rebuilt
    /// snapshot when one was produced.
    pub(crate) fn check(
        &mut self,
        current: &Arc<IconLookupIndex>,
        now: Instant,
    ) -> Option<Arc<IconLookupIndex>> {
        if self
            .index
            .as_ref()
            .is_none_or(|armed| armed.generation != current.generation)
        {
            self.adopt(Arc::clone(current), now);
        }
        self.drain(now);
        // An explicit check acts at once; only event-driven rebuilds wait out the coalescing window
        // and the minimum interval.
        let due = self.dirty_since.is_some() || self.poll_due().is_some_and(|due| now >= due);
        if !due {
            return None;
        }
        self.rebuild(now)
    }

    /// Drains queued events and runs a rebuild when one is due.
    pub(crate) fn tick(&mut self, now: Instant) -> Option<Arc<IconLookupIndex>> {
        self.drain(now);
        if !rebuild_due(now, self.event_due(), self.poll_due()) {
            return None;
        }
        self.rebuild(now)
    }

    fn drain(&mut self, now: Instant) {
        match self.dir_watch.as_ref().map(DirWatch::drain) {
            Some(Ok(true)) => self.mark_dirty(now),
            Some(Err(_)) => {
                // A broken watch degrades to the stat check instead of failing every wake.
                self.dir_watch = None;
                self.mark_dirty(now);
            }
            _ => {}
        }
    }

    /// Blocks until `job_fd` or the inotify queue is readable, or the next due check. Returns
    /// immediately when a check is already due.
    pub(crate) fn wait(&self, job_fd: &impl AsFd, now: Instant) {
        let timeout = wait_budget(now, self.event_due(), self.poll_due())
            .and_then(|budget| Timespec::try_from(budget).ok());
        let result = match &self.dir_watch {
            Some(watch) => poll(
                &mut [
                    PollFd::new(job_fd, PollFlags::IN),
                    PollFd::new(&watch.fd, PollFlags::IN),
                ],
                timeout.as_ref(),
            ),
            None => poll(&mut [PollFd::new(job_fd, PollFlags::IN)], timeout.as_ref()),
        };
        if let Err(err) = result
            && err.kind() != io::ErrorKind::Interrupted
        {
            thread::sleep(POLL_ERROR_BACKOFF);
        }
    }

    fn mark_dirty(&mut self, now: Instant) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(now);
        }
    }

    /// When the pending event-driven rebuild is due, or None when no event is pending.
    fn event_due(&self) -> Option<Instant> {
        event_rebuild_due(self.dirty_since, self.last_rebuild)
    }

    /// When the next stat check is due, or None when inotify alone covers the armed index.
    fn poll_due(&self) -> Option<Instant> {
        if self.index.is_some() && (self.dir_watch.is_none() || self.dir_watch_backstop()) {
            self.last_poll.map(|last| last + POLL_INTERVAL)
        } else {
            None
        }
    }

    fn dir_watch_backstop(&self) -> bool {
        self.dir_watch.as_ref().is_some_and(|watch| watch.backstop)
    }

    /// Full rebuild for a dirty set; stat check otherwise (degraded or backstop). Adopts and
    /// returns the new snapshot.
    fn rebuild(&mut self, now: Instant) -> Option<Arc<IconLookupIndex>> {
        // Set first: a stat check that finds nothing must not leave its deadline due, or the
        // thread would wake in a loop.
        self.last_poll = Some(now);
        let index = self.index.as_ref()?;
        let next = if self.dirty_since.is_some() {
            index.rebuild_next()
        } else {
            index.needs_rebuild()?
        };
        self.last_rebuild = Some(now);
        let next = Arc::new(next);
        self.adopt(Arc::clone(&next), now);
        Some(next)
    }
}

/// When an event-driven rebuild may run: past the coalescing window of its first event, and at least
/// [`INOTIFY_MIN_REBUILD_INTERVAL`] after the previous rebuild. None when nothing is dirty.
fn event_rebuild_due(
    dirty_since: Option<Instant>,
    last_rebuild: Option<Instant>,
) -> Option<Instant> {
    let coalesced = dirty_since? + INOTIFY_COALESCE;
    Some(last_rebuild.map_or(coalesced, |last| {
        coalesced.max(last + INOTIFY_MIN_REBUILD_INTERVAL)
    }))
}

/// When a rebuild is due: an event-driven one past its deadline, or a stat check whose time has
/// come.
fn rebuild_due(now: Instant, event_due: Option<Instant>, poll_due: Option<Instant>) -> bool {
    event_due.is_some_and(|due| now >= due) || poll_due.is_some_and(|due| now >= due)
}

/// How long to block before the next due work. None blocks until an event arrives.
fn wait_budget(
    now: Instant,
    event_due: Option<Instant>,
    poll_due: Option<Instant>,
) -> Option<Duration> {
    let coalesced = event_due.map(|due| due.saturating_duration_since(now));
    let polled = poll_due.map(|due| due.saturating_duration_since(now));
    match (coalesced, polled) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_armed_watch_blocks_without_timer() {
        let now = Instant::now();
        assert_eq!(wait_budget(now, None, None), None);
        assert!(!rebuild_due(now, None, None));
    }

    #[test]
    fn dirty_set_waits_out_the_coalescing_window() {
        let base = Instant::now();
        let due = event_rebuild_due(Some(base), None);
        assert_eq!(due, Some(base + INOTIFY_COALESCE));
        assert_eq!(wait_budget(base, due, None), Some(INOTIFY_COALESCE));
        assert!(!rebuild_due(base, due, None));
        let after = base + INOTIFY_COALESCE;
        assert_eq!(wait_budget(after, due, None), Some(Duration::ZERO));
        assert!(rebuild_due(after, due, None));
    }

    #[test]
    fn event_rebuilds_wait_out_the_minimum_interval() {
        let base = Instant::now();
        // The previous rebuild ran at `base`; a burst starting 2 s later waits for the interval.
        let burst = base + Duration::from_secs(2);
        let due = event_rebuild_due(Some(burst), Some(base));
        assert_eq!(due, Some(base + INOTIFY_MIN_REBUILD_INTERVAL));
        assert!(!rebuild_due(base + Duration::from_secs(4), due, None));
        assert!(rebuild_due(base + INOTIFY_MIN_REBUILD_INTERVAL, due, None));
        // Once the interval has passed, only the coalescing window applies.
        let late = base + Duration::from_secs(10);
        assert_eq!(
            event_rebuild_due(Some(late), Some(base)),
            Some(late + INOTIFY_COALESCE)
        );
    }

    #[test]
    fn nothing_dirty_means_no_event_deadline() {
        let base = Instant::now();
        assert_eq!(event_rebuild_due(None, Some(base)), None);
        assert!(!rebuild_due(base + Duration::from_secs(60), None, None));
    }

    #[test]
    fn only_a_spent_watch_limit_stops_arming() {
        assert!(stops_arming(rustix::io::Errno::NOSPC));
        // A refused directory costs only itself; the rest of the set stays on inotify.
        assert!(!stops_arming(rustix::io::Errno::NOENT));
    }

    #[test]
    fn degraded_poll_sets_the_wait_and_fires_at_its_deadline() {
        let base = Instant::now();
        let due = base + POLL_INTERVAL;
        assert_eq!(wait_budget(base, None, Some(due)), Some(POLL_INTERVAL));
        assert!(!rebuild_due(base, None, Some(due)));
        assert!(rebuild_due(due, None, Some(due)));
    }

    #[test]
    fn earliest_deadline_wins() {
        let base = Instant::now();
        let poll = base + Duration::from_secs(10);
        assert_eq!(
            wait_budget(base, event_rebuild_due(Some(base), None), Some(poll)),
            Some(INOTIFY_COALESCE)
        );
        // A deadline already past never yields a negative wait.
        let late = base + Duration::from_secs(60);
        assert_eq!(wait_budget(late, None, Some(poll)), Some(Duration::ZERO));
    }
}
