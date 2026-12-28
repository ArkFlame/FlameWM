//! Downloads organizer runtime. Owns the Downloads inotify watch (registered through the reactor
//! like the Desktop watch) and the settle/move scheduling. Classification, naming and the move
//! policy live in `flamewm_downloads_core`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

use flamewm_downloads_core::{
    Category, MAX_MOVES_PER_TICK, NoticeLatch, Placement, STABLE_AFTER, classify,
    is_candidate_name, load_notice, move_into_category, move_into_category_without_copy,
    persist_notice,
};
use flamewm_reactor::{Ping, WakeDeadline};
use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask, Watches};

/// One filesystem note: name, finished (close-write or rename-in), gone (delete or rename-out).
pub type Queue = Rc<RefCell<Vec<(String, bool, bool)>>>;

const WATCH_MASK: WatchMask = WatchMask::CREATE
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::CLOSE_WRITE)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::DELETE);

/// Most directory entries read for the enable-time baseline on the reactor thread.
const BASELINE_MAX_ENTRIES: usize = 20_000;
/// Wall-clock budget for the enable-time baseline read. Past it the baseline is partial.
const BASELINE_DEADLINE: Duration = Duration::from_millis(50);
/// Most inotify events handled in one readiness turn. The rest stay queued in the kernel.
const DRAIN_MAX_EVENTS: usize = 256;
/// Wall-clock budget for one inotify drain turn on the reactor thread.
const DRAIN_BUDGET: Duration = Duration::from_millis(4);
/// Baseline scans that may still be blocked in the kernel (dead mount). Past this the organizer
/// refuses to enable rather than leak another thread per toggle.
const MAX_OUTSTANDING_BASELINE: usize = 4;
/// First re-check delay while the baseline worker runs; doubles up to the cap. Bounded backoff, so
/// a stuck mount costs two wakes a second at most, never a tight poll.
const BASELINE_RETRY_MIN: Duration = Duration::from_millis(5);
const BASELINE_RETRY_MAX: Duration = Duration::from_millis(500);
/// Ignored names are checked against the filesystem at most this often, not on every settle tick.
const IGNORED_PRUNE_INTERVAL: Duration = Duration::from_secs(10);
/// Most ignored names stat'ed in one prune turn on the reactor thread.
const IGNORED_PRUNE_MAX_ENTRIES: usize = 256;
/// Wall-clock budget for one prune turn on the reactor thread.
const IGNORED_PRUNE_BUDGET: Duration = Duration::from_millis(4);
/// Most notes held between settle ticks. A window move holds the tick back, so a busy directory
/// could otherwise grow the queue without bound. Past this cap the queue collapses to the overflow
/// sentinel, which rebuilds the baseline exactly as a kernel queue overflow already does. Sized
/// above two notes per file for a 2000-file burst (create plus close-write), so ordinary bursts
/// never collapse; at roughly 24 bytes plus the name per note the worst case stays near 100 KiB.
const NOTE_QUEUE_CAP: usize = 4096;

/// The enable-time set of names that are never moved. `incomplete` is the "baseline incomplete"
/// flag: names past the cap or deadline are not in `names`, so they are organised like any other
/// file when an event arrives for them. A file is never skipped just because the read ran out.
#[derive(Debug, Default, PartialEq, Eq)]
struct Baseline {
    names: BTreeSet<String>,
    incomplete: bool,
}

/// Collects baseline names until the entry cap, the time budget or cancellation is reached. Pure
/// over its iterator, so the cap and deadline are testable without a real directory.
fn bounded_baseline(
    entries: impl Iterator<Item = String>,
    max_entries: usize,
    budget: Duration,
    cancel: &AtomicBool,
) -> Baseline {
    let started = Instant::now();
    let mut names = BTreeSet::new();
    for name in entries {
        if names.len() >= max_entries
            || started.elapsed() >= budget
            || cancel.load(Ordering::Relaxed)
        {
            return Baseline {
                names,
                incomplete: true,
            };
        }
        names.insert(name);
    }
    Baseline {
        names,
        incomplete: false,
    }
}

/// Reads the directory's baseline under the entry cap and time budget. Runs on the baseline
/// worker only: `read_dir` can block forever on a dead network mount, so it never runs on the
/// reactor thread. Unreadable entries are skipped; an unreadable directory is an error.
fn read_baseline(
    dir: &Path,
    max_entries: usize,
    budget: Duration,
    cancel: &AtomicBool,
) -> io::Result<Baseline> {
    let entries = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok());
    Ok(bounded_baseline(entries, max_entries, budget, cancel))
}

/// Decrements the outstanding-scan count when a worker exits, including on spawn failure or panic.
struct WorkerSlot(Arc<AtomicUsize>);

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One enable-time baseline scan in flight. `generation` tags the scan; `cancel` is set when the
/// organizer is disabled so a late result can never be applied to a newer session.
struct PendingBaseline {
    generation: u64,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<(u64, io::Result<Baseline>)>,
    next_check: Instant,
    retry: Duration,
}

/// Starts the baseline scan on its own thread. Fails without spawning when too many earlier scans
/// are still blocked, so repeated enables on a dead mount cannot accumulate threads.
fn spawn_baseline(
    dir: PathBuf,
    generation: u64,
    outstanding: &Arc<AtomicUsize>,
) -> io::Result<PendingBaseline> {
    if outstanding.load(Ordering::Acquire) >= MAX_OUTSTANDING_BASELINE {
        return Err(io::Error::new(
            ErrorKind::WouldBlock,
            "earlier baseline scans are still blocked",
        ));
    }
    outstanding.fetch_add(1, Ordering::AcqRel);
    let slot = WorkerSlot(Arc::clone(outstanding));
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let (sender, result) = mpsc::channel();
    std::thread::Builder::new()
        .name("flamewm-downloads-baseline".to_owned())
        .spawn(move || {
            let _slot = slot;
            let outcome = read_baseline(
                &dir,
                BASELINE_MAX_ENTRIES,
                BASELINE_DEADLINE,
                &worker_cancel,
            );
            // A receiver dropped by a newer generation makes this send fail; that is intended.
            let _ = sender.send((generation, outcome));
        })?;
    Ok(PendingBaseline {
        generation,
        cancel,
        result,
        next_check: Instant::now(),
        retry: BASELINE_RETRY_MIN,
    })
}

/// A move that needs a byte copy, running on its own thread. Only one is in flight at a time.
struct PendingMove {
    name: String,
    result: mpsc::Receiver<io::Result<()>>,
}

/// Worker side of a copy move. The result is always sent before the reactor is pinged, so a woken
/// turn never finds the ping without the result. Dropping it on unwind reports the lost worker first.
struct MoveWorker {
    result: Option<mpsc::Sender<io::Result<()>>>,
    ping: Ping,
}

impl MoveWorker {
    fn finish(mut self, outcome: io::Result<()>) {
        if let Some(result) = self.result.take() {
            // A dropped receiver (organizer disabled) makes this send fail; that is harmless.
            let _ = result.send(outcome);
        }
    }
}

impl Drop for MoveWorker {
    fn drop(&mut self) {
        if let Some(result) = self.result.take() {
            let _ = result.send(Err(io::Error::other("move worker panicked")));
        }
        self.ping.ping();
    }
}

/// Runs a copy-capable move on its own thread, the way `spawn_baseline` reads a directory. The
/// outcome goes back through the channel and the reactor is pinged to apply it. The thread is never
/// joined: a copy on a dead mount may never return, and no second copy starts while it runs.
fn spawn_move(
    dir: PathBuf,
    name: String,
    category: Category,
    ping: Ping,
) -> io::Result<PendingMove> {
    let (sender, result) = mpsc::channel();
    let pending_name = name.clone();
    std::thread::Builder::new()
        .name("flamewm-downloads-move".to_owned())
        .spawn(move || {
            let worker = MoveWorker {
                result: Some(sender),
                ping,
            };
            let outcome = move_into_category(&dir, &name, category).map(|_| ());
            worker.finish(outcome);
        })?;
    Ok(PendingMove {
        name: pending_name,
        result,
    })
}

/// True once a drain turn has handled enough events or run long enough to yield to the loop.
fn drain_should_yield(handled: usize, elapsed: Duration) -> bool {
    handled >= DRAIN_MAX_EVENTS || elapsed >= DRAIN_BUDGET
}

#[derive(Debug, Clone)]
struct Tracked {
    stat: Option<(u64, Option<SystemTime>)>,
    changed_at: Instant,
    finished: bool,
    /// A note for this name arrived since the last stat pass, so it must be stat'ed now.
    noted: bool,
}

pub struct Organizer {
    dir: PathBuf,
    notice_path: PathBuf,
    notice: NoticeLatch,
    notice_pending: bool,
    enabled: bool,
    watches: Watches,
    watch: Option<WatchDescriptor>,
    source: Option<Inotify>,
    queue: Queue,
    /// Names that must never be acted on: the baseline at enable time and failed moves.
    ignored: BTreeSet<String>,
    tracked: BTreeMap<String, Tracked>,
    wake: WakeDeadline,
    armed: Option<Instant>,
    /// The enable-time scan while it runs. No move happens until it is applied.
    baseline: Option<PendingBaseline>,
    /// Bumped on every enable so a scan from an earlier session can never be applied.
    generation: u64,
    /// Baseline scans still running, shared with their worker threads.
    outstanding: Arc<AtomicUsize>,
    /// When the ignore set was last checked against the filesystem.
    next_prune: Option<Instant>,
    /// Last ignored name checked in an in-progress prune pass; `None` starts a fresh pass.
    prune_cursor: Option<String>,
    /// The copy-capable move running on a worker, if any. Nothing else moves until it is applied.
    /// Kept across disable and enable: the worker finishes the move it started.
    moving: Option<PendingMove>,
    /// Wakes the reactor when a move worker ends. Without it no copy is offloaded.
    move_ping: Option<Ping>,
}

impl Organizer {
    /// Creates the inotify instance without adding a watch. `set_enabled` controls the watch.
    pub fn new(dir: PathBuf, notice_path: PathBuf) -> io::Result<Self> {
        let inotify = Inotify::init()?;
        let watches = inotify.watches();
        Ok(Self {
            dir,
            notice: load_notice(&notice_path),
            notice_path,
            notice_pending: false,
            enabled: false,
            watches,
            watch: None,
            source: Some(inotify),
            queue: Queue::default(),
            ignored: BTreeSet::new(),
            tracked: BTreeMap::new(),
            wake: WakeDeadline::default(),
            armed: None,
            baseline: None,
            generation: 0,
            outstanding: Arc::new(AtomicUsize::new(0)),
            next_prune: None,
            prune_cursor: None,
            moving: None,
            move_ping: None,
        })
    }

    /// Hands the inotify fd to the reactor. Available exactly once.
    pub fn take_source(&mut self) -> Option<Inotify> {
        self.source.take()
    }

    #[must_use]
    pub fn queue(&self) -> Queue {
        Rc::clone(&self.queue)
    }

    /// Private reactor wake slot, so a settle deadline never clobbers another owner's deadline.
    pub fn attach_wake(&mut self, wake: WakeDeadline) {
        self.wake = wake;
    }

    /// Reactor ping that wakes the turn when a move worker ends.
    pub fn attach_move_ping(&mut self, ping: Ping) {
        self.move_ping = Some(ping);
    }

    pub fn suspend_wake(&mut self) {
        self.wake.set(None);
    }

    pub fn resume_wake(&mut self) {
        self.wake.set(self.armed);
    }

    /// True while the kernel watch is installed and the organizer can act on notes.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Idempotent: adds or removes the kernel watch so a disabled organizer watches nothing.
    pub fn set_enabled(&mut self, on: bool) {
        if on == self.enabled {
            return;
        }
        if on {
            self.start();
        } else {
            self.stop();
        }
    }

    /// Starts a session: the baseline scan goes to a worker first, then the watch is installed.
    /// Returns false (organizer stays disabled) when the scan cannot start or the watch fails.
    fn start(&mut self) -> bool {
        self.generation = self.generation.wrapping_add(1);
        let pending = match spawn_baseline(self.dir.clone(), self.generation, &self.outstanding) {
            Ok(pending) => pending,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "desktop: downloads organizer inactive: baseline {}: {error}",
                    self.dir.display()
                );
                return false;
            }
        };
        match self.watches.add(&self.dir, WATCH_MASK) {
            Ok(watch) => self.watch = Some(watch),
            Err(error) => {
                pending.cancel.store(true, Ordering::Relaxed);
                flamewm_api::diag_eprintln!(
                    "desktop: downloads organizer inactive: watch {}: {error}",
                    self.dir.display()
                );
                return false;
            }
        }
        self.enabled = true;
        self.queue.borrow_mut().clear();
        self.tracked.clear();
        self.ignored.clear();
        self.next_prune = None;
        self.prune_cursor = None;
        self.baseline = Some(pending);
        true
    }

    fn stop(&mut self) {
        if let Some(watch) = self.watch.take()
            && let Err(error) = self.watches.remove(watch)
        {
            flamewm_api::diag_eprintln!("desktop: downloads organizer unwatch failed: {error}");
        }
        if let Some(pending) = self.baseline.take() {
            pending.cancel.store(true, Ordering::Relaxed);
        }
        self.enabled = false;
        self.queue.borrow_mut().clear();
        self.tracked.clear();
        self.ignored.clear();
        self.next_prune = None;
        self.prune_cursor = None;
        self.disarm();
    }

    /// Disables after an unrecoverable baseline failure. Without a baseline no file may be moved,
    /// so the organizer fails closed rather than guessing what was there at enable time.
    fn fail_closed(&mut self, reason: &str) {
        flamewm_api::diag_eprintln!("desktop: downloads organizer stopped: {reason}");
        self.set_enabled(false);
    }

    fn arm_wake(&mut self, at: Instant) {
        self.wake.set(Some(at));
        self.armed = Some(at);
    }

    /// True once the enable-time baseline is applied and moves may run. While the scan is pending
    /// nothing is moved and the queue keeps its notes: a file present at enable time must never be
    /// mistaken for a download. Re-checks back off from `BASELINE_RETRY_MIN` to `BASELINE_RETRY_MAX`.
    fn baseline_ready(&mut self, now: Instant) -> bool {
        let Some(pending) = self.baseline.as_mut() else {
            return true;
        };
        if now < pending.next_check {
            let due = pending.next_check;
            self.arm_wake(due);
            return false;
        }
        let expected = pending.generation;
        let received = pending.result.try_recv();
        match received {
            Ok((generation, outcome)) if generation == expected => {
                self.baseline = None;
                match outcome {
                    Ok(baseline) => {
                        if baseline.incomplete {
                            flamewm_api::diag_eprintln!(
                                "desktop: downloads baseline partial after {} entries; later events are still organised",
                                baseline.names.len()
                            );
                        }
                        // The scan runs after the watch is installed, so a name whose CREATE note
                        // arrived in that window was not present at enable time: it stays organisable
                        // even if the scan happened to see it. CREATE is the only note that is neither
                        // finished nor gone.
                        let mut ignored = baseline.names;
                        for (name, finished, gone) in self.queue.borrow().iter() {
                            if !finished && !gone {
                                ignored.remove(name);
                            }
                        }
                        self.ignored = ignored;
                        self.prune_cursor = None;
                        true
                    }
                    // Unreadable directory: reported, and organised from an empty baseline as before.
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "desktop: downloads baseline unreadable: {error}"
                        );
                        self.ignored = BTreeSet::new();
                        self.prune_cursor = None;
                        true
                    }
                }
            }
            // A result from an older generation cannot reach here: start and stop replace the slot.
            // The baseline is still pending, so the past `next_check` must not stay in the wake slot:
            // re-arm the retry floor, otherwise the reactor zero-waits for one more turn.
            Ok(_) => {
                self.arm_wake(now + BASELINE_RETRY_MIN);
                false
            }
            Err(mpsc::TryRecvError::Empty) => {
                let next = now + pending.retry;
                pending.next_check = next;
                pending.retry = (pending.retry * 2).min(BASELINE_RETRY_MAX);
                self.arm_wake(next);
                false
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.baseline = None;
                self.fail_closed("baseline worker exited without a result");
                false
            }
        }
    }

    /// Returns true once after the first real move so the desktop shows the notice.
    pub fn take_notice(&mut self) -> bool {
        std::mem::take(&mut self.notice_pending)
    }

    /// Settles candidate files and moves the ones that finished. Called from the desktop turn.
    pub fn tick(&mut self, now: Instant) {
        if !self.enabled {
            return;
        }
        self.collect_move();
        if !self.baseline_ready(now) {
            return;
        }
        // One copy at a time. While it runs nothing is stat'ed or moved, and no settle deadline is
        // armed: the worker's ping wakes the next turn when the copy ends.
        if self.moving.is_some() {
            self.disarm();
            return;
        }
        // Idle turns are free: without new notes, run the settle stat only once the armed
        // settle deadline is due. This keeps pointer motion and key events from touching every
        // pending file.
        let pending_notes = !self.queue.borrow().is_empty();
        if !pending_notes && self.tracked.is_empty() {
            self.disarm();
            return;
        }
        if !pending_notes && self.armed.is_some_and(|due| now < due) {
            return;
        }
        // Take the queue without dropping its capacity: the same Vec is handed back below, so a
        // busy download directory does not allocate a fresh note buffer on every settle tick.
        let mut notes = std::mem::take(&mut *self.queue.borrow_mut());
        // A nameless note is the overflow/lost-watch sentinel from `read_events`: events were
        // dropped or the watch is gone, so rebuild from a fresh baseline and re-arm the watch.
        if notes.iter().any(|(name, _, _)| name.is_empty()) {
            notes.clear();
            *self.queue.borrow_mut() = notes;
            self.stop();
            self.start();
            return;
        }
        for (name, finished, gone) in notes.drain(..) {
            if gone {
                self.tracked.remove(&name);
                self.ignored.remove(&name);
                continue;
            }
            if !is_candidate_name(&name)
                || classify(&name).is_none()
                || self.ignored.contains(&name)
            {
                continue;
            }
            let entry = self.tracked.entry(name).or_insert_with(|| Tracked {
                stat: None,
                changed_at: now,
                finished: false,
                noted: false,
            });
            entry.finished |= finished;
            entry.noted = true;
        }
        *self.queue.borrow_mut() = notes;

        // Stat only the files that need it: new or noted names, finished names, and names whose
        // stability deadline has passed. A file still inside its quiet window with no note is
        // left alone; growth is caught by the stat at its deadline, which only ever delays a move.
        // Only names that need a move or a removal are copied out, so a settle pass allocates
        // nothing for downloads that are still arriving.
        let mut due = Vec::new();
        let mut vanished = Vec::new();
        for (name, entry) in &mut self.tracked {
            let settled_due =
                entry.finished || now.saturating_duration_since(entry.changed_at) >= STABLE_AFTER;
            let needs_stat = entry.noted || entry.stat.is_none() || settled_due;
            entry.noted = false;
            if !needs_stat {
                continue;
            }
            let stat = match fs::symlink_metadata(self.dir.join(name)) {
                Ok(metadata) if metadata.file_type().is_file() => {
                    (metadata.len(), metadata.modified().ok())
                }
                // Vanished, directory or symlink: never acted on from here on.
                Ok(_) => {
                    vanished.push((name.clone(), true));
                    continue;
                }
                Err(_) => {
                    vanished.push((name.clone(), false));
                    continue;
                }
            };
            match entry.stat {
                None => {
                    entry.stat = Some(stat);
                    entry.changed_at = now;
                }
                Some(previous) if previous != stat => {
                    entry.stat = Some(stat);
                    entry.changed_at = now;
                    entry.finished = false;
                }
                Some(_) => {
                    if entry.finished
                        || now.saturating_duration_since(entry.changed_at) >= STABLE_AFTER
                    {
                        due.push(name.clone());
                    }
                }
            }
        }
        for (name, non_file) in vanished {
            self.tracked.remove(&name);
            if non_file {
                self.ignored.insert(name);
            }
        }

        // Bound the ignore set for long-running sessions: a name whose path has
        // vanished can no longer affect a move. Present files (baseline or failed
        // moves) stay ignored so they are not retried on every settle pass. The check
        // stats ignored names in bounded batches across ticks, resuming after the last
        // checked name until a full pass completes; only then wait IGNORED_PRUNE_INTERVAL.
        // Gone-notes and mid-pass inserts/removes stay safe because the cursor is a name,
        // not an index, and vanished names are removed only after iteration ends.
        if self.next_prune.is_none_or(|due| now >= due) {
            let started = Instant::now();
            let mut gone = Vec::new();
            let mut complete = true;
            let mut last_checked: Option<&str> = None;
            let start = match self.prune_cursor.as_deref() {
                Some(last) => std::ops::Bound::Excluded(last),
                None => std::ops::Bound::Unbounded,
            };
            for (checked, name) in self
                .ignored
                .range::<str, _>((start, std::ops::Bound::Unbounded))
                .enumerate()
            {
                if checked >= IGNORED_PRUNE_MAX_ENTRIES || started.elapsed() >= IGNORED_PRUNE_BUDGET
                {
                    complete = false;
                    break;
                }
                if fs::symlink_metadata(self.dir.join(name)).is_err() {
                    gone.push(name.clone());
                }
                last_checked = Some(name);
            }
            // Resume after the last checked name: only that one is copied, not every entry.
            let cursor = last_checked.map(str::to_owned);
            for name in gone {
                self.ignored.remove(&name);
            }
            if complete {
                self.prune_cursor = None;
                self.next_prune = Some(now + IGNORED_PRUNE_INTERVAL);
            } else {
                self.prune_cursor = cursor;
            }
        }

        for name in due.into_iter().take(MAX_MOVES_PER_TICK) {
            // Names not reached stay tracked; the finished copy's ping brings them back.
            if self.moving.is_some() {
                break;
            }
            self.tracked.remove(&name);
            let Some(category) = classify(&name) else {
                continue;
            };
            match move_into_category_without_copy(&self.dir, &name, category) {
                Ok(Placement::Moved(_)) => self.announce_first_move(),
                Ok(Placement::NeedsCopy) => self.start_copy(name, category),
                Err(error) => self.leave_in_place(name, &error),
            }
        }
        self.arm(now);
    }

    /// Hands a move that needs a byte copy to a worker. The reactor never copies: when no worker can
    /// start, the file stays in place and is ignored, as for any failed move.
    fn start_copy(&mut self, name: String, category: Category) {
        let started = match self.move_ping.clone() {
            Some(ping) => spawn_move(self.dir.clone(), name.clone(), category, ping),
            None => Err(io::Error::other("move wake is not registered")),
        };
        match started {
            Ok(pending) => self.moving = Some(pending),
            Err(error) => self.leave_in_place(name, &error),
        }
    }

    /// Applies a finished copy move. Never blocks: while the worker runs, the slot stays set.
    fn collect_move(&mut self) {
        let Some(pending) = self.moving.as_ref() else {
            return;
        };
        let outcome = match pending.result.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("move worker ended without a result"))
            }
        };
        let Some(done) = self.moving.take() else {
            return;
        };
        match outcome {
            Ok(()) => self.announce_first_move(),
            Err(error) => self.leave_in_place(done.name, &error),
        }
    }

    /// A move that failed or could not start leaves its file where it is. The name is ignored until
    /// the organizer is enabled again, so it is never retried in a loop.
    fn leave_in_place(&mut self, name: String, error: &io::Error) {
        flamewm_api::diag_eprintln!("desktop: downloads organizer left {name} in place: {error}");
        // Only a file that is still there is a failed move. One that vanished between the
        // stat and the rename must not be ignored, or a file recreated under the same
        // name would have its notes dropped at ingest and never be organised.
        if fs::symlink_metadata(self.dir.join(&name)).is_ok() {
            self.ignored.insert(name);
        }
    }

    /// Latches the notice before it is shown so a crash or restart cannot repeat it.
    fn announce_first_move(&mut self) {
        if self.notice.claim() {
            if let Err(error) = persist_notice(&self.notice_path, self.notice) {
                flamewm_api::diag_eprintln!("desktop: downloads notice state not saved: {error}");
            }
            self.notice_pending = true;
        }
    }

    /// Publishes the next settle check to this organizer's own reactor wake slot while files are
    /// pending. The slot is private, so it is simply replaced or cleared without reading back.
    /// The deadline is the earliest point a file can settle (immediate for a finished file,
    /// otherwise `changed_at + STABLE_AFTER`), not a fixed poll: a pending download woke 15 times
    /// per second of stability for the same stat result. A file already past its deadline arms an
    /// immediate wake, which drains the capped move batch without a timer round trip.
    fn arm(&mut self, now: Instant) {
        // A running copy pings the turn when it ends; a settle deadline meanwhile would only spin.
        if self.moving.is_some() {
            self.disarm();
            return;
        }
        let Some(due) = self
            .tracked
            .values()
            .map(|entry| {
                if entry.finished {
                    now
                } else {
                    entry.changed_at + STABLE_AFTER
                }
            })
            .min()
        else {
            self.disarm();
            return;
        };
        self.wake.set(Some(due));
        self.armed = Some(due);
    }

    fn disarm(&mut self) {
        self.wake.set(None);
        self.armed = None;
    }
}

/// Appends one note, or collapses a full queue to the overflow sentinel. Once the sentinel leads the
/// queue, later notes add nothing: the rebuild it forces reads the directory fresh anyway.
fn push_note(queue: &Queue, note: (String, bool, bool)) {
    let mut queue = queue.borrow_mut();
    if queue.first().is_some_and(|(name, _, _)| name.is_empty()) {
        return;
    }
    if queue.len() >= NOTE_QUEUE_CAP {
        queue.clear();
        queue.push((String::new(), false, false));
        return;
    }
    queue.push(note);
}

/// Reactor read callback body: drains kernel notes into the shared queue. One turn handles at most
/// `DRAIN_MAX_EVENTS` or `DRAIN_BUDGET`. Each read batch is processed whole, so no event read from
/// the kernel is dropped (past `NOTE_QUEUE_CAP` the queue holds the rebuild sentinel, which re-reads
/// the directory instead); events still in the kernel keep the fd readable (level-triggered, see
/// `flamewm-reactor`), and the next turn continues from there.
pub fn read_events(source: &mut Inotify, queue: &Queue) {
    let started = Instant::now();
    let mut handled = 0usize;
    let mut buffer = [0u8; 4096];
    loop {
        let events = match source.read_events(&mut buffer) {
            Ok(events) => events,
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(_) => break,
        };
        let mut any = false;
        for event in events {
            any = true;
            handled += 1;
            // Queue overflow drops events and DELETE_SELF/MOVE_SELF mean the watch is
            // gone. IGNORED is skipped on purpose: our own `stop` unwatch emits one, which would loop.
            if event
                .mask
                .intersects(EventMask::Q_OVERFLOW | EventMask::DELETE_SELF | EventMask::MOVE_SELF)
            {
                push_note(queue, (String::new(), false, false));
                continue;
            }
            // Non-UTF-8 names are never downloads we can classify; skipping them is safe.
            let Some(name) = event.name.and_then(|name| name.to_str()) else {
                continue;
            };
            // Partials (.crdownload, .part), hidden, temp and path-like names are never tracked or
            // moved, so their events are dropped before a String is built. Browsers emit several
            // notes per partial; this keeps those out of the queue entirely.
            if !is_candidate_name(name) {
                continue;
            }
            let finished = event
                .mask
                .intersects(EventMask::CLOSE_WRITE | EventMask::MOVED_TO);
            let gone = event
                .mask
                .intersects(EventMask::DELETE | EventMask::MOVED_FROM);
            push_note(queue, (name.to_owned(), finished, gone));
        }
        if !any || drain_should_yield(handled, started.elapsed()) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    struct Harness {
        root: PathBuf,
        organizer: Organizer,
        source: Inotify,
        queue: Queue,
    }

    impl Harness {
        fn new(name: &str, enabled: bool) -> Self {
            let nanos = flamewm_api::clock::unix_nanos();
            let root = std::env::temp_dir()
                .join(format!("flamewm-dl-{name}-{}-{nanos}", std::process::id()));
            fs::create_dir_all(&root).expect("create temp downloads");
            let notice = root.with_extension("notice");
            let mut organizer = Organizer::new(root.clone(), notice).expect("organizer");
            let source = organizer.take_source().expect("source");
            let queue = organizer.queue();
            organizer.set_enabled(enabled);
            Self {
                root,
                organizer,
                source,
                queue,
            }
        }

        /// Pumps the same read path the reactor uses, then one organizer tick.
        fn pump(&mut self) {
            read_events(&mut self.source, &self.queue);
            self.organizer.tick(Instant::now());
        }

        /// Pumps until `done` holds or the timeout expires.
        fn wait_for(&mut self, timeout: Duration, done: impl Fn(&Path) -> bool) -> bool {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                self.pump();
                if done(&self.root) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_file(self.root.with_extension("notice"));
        }
    }

    const FIVE_SECONDS: Duration = Duration::from_secs(5);

    #[test]
    fn browser_rename_from_partial_moves_finished_file_once() {
        let mut harness = Harness::new("rename", true);
        fs::write(harness.root.join("report.pdf.crdownload"), b"partial").unwrap();
        // Partial names are never candidates: no move, even after settling time.
        assert!(!harness.wait_for(Duration::from_millis(400), |root| {
            root.join("Documents").exists()
        }));
        assert!(harness.root.join("report.pdf.crdownload").exists());

        fs::rename(
            harness.root.join("report.pdf.crdownload"),
            harness.root.join("report.pdf"),
        )
        .unwrap();
        assert!(harness.wait_for(FIVE_SECONDS, |root| {
            root.join("Documents/report.pdf").exists()
        }));
        assert!(!harness.root.join("report.pdf").exists());
        assert_eq!(
            fs::read(harness.root.join("Documents/report.pdf")).unwrap(),
            b"partial"
        );
        assert!(
            harness.organizer.take_notice(),
            "first real move announces once"
        );
        assert!(!harness.organizer.take_notice());
    }

    #[test]
    fn close_write_moves_without_waiting_for_stability_fallback() {
        let mut harness = Harness::new("close", true);
        fs::write(harness.root.join("clip.MP4"), b"video").unwrap();
        let started = Instant::now();
        assert!(harness.wait_for(FIVE_SECONDS, |root| {
            root.join("Multimedia/clip.MP4").exists()
        }));
        assert!(
            started.elapsed() < STABLE_AFTER,
            "close-write path must not wait for the fallback"
        );
    }

    #[test]
    fn preexisting_dotfiles_dirs_uncategorized_and_symlinks_are_never_moved() {
        let mut harness = Harness::new("ignored", true);
        // Baseline file was created before enable inside the harness only if we add it now; use
        // a fresh organizer on a dir that already holds it to prove the baseline rule.
        let root = harness.root.clone();
        fs::create_dir(root.join("folder.pdf")).unwrap();
        fs::write(root.join(".hidden.pdf"), b"x").unwrap();
        fs::write(root.join("unknown.xyz"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("unknown.xyz"), root.join("link.pdf")).unwrap();
        fs::write(root.join("real.pdf"), b"x").unwrap();
        assert!(harness.wait_for(FIVE_SECONDS, |root| {
            root.join("Documents/real.pdf").exists()
        }));
        assert!(root.join("folder.pdf").is_dir());
        assert!(root.join(".hidden.pdf").exists());
        assert!(root.join("unknown.xyz").exists());
        assert!(
            fs::symlink_metadata(root.join("link.pdf"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        harness.pump();
        assert!(!root.join("Documents/folder.pdf").exists());
    }

    #[test]
    fn files_present_at_enable_time_are_baseline_and_never_moved() {
        let mut harness = Harness::new("baseline", false);
        fs::write(harness.root.join("old.pdf"), b"old").unwrap();
        harness.organizer.set_enabled(true);
        fs::write(harness.root.join("new.pdf"), b"new").unwrap();
        assert!(harness.wait_for(FIVE_SECONDS, |root| root.join("Documents/new.pdf").exists()));
        harness.pump();
        assert!(
            harness.root.join("old.pdf").exists(),
            "baseline file must stay in Downloads"
        );
    }

    #[test]
    fn clash_gets_suffix_and_existing_category_file_is_kept() {
        let mut harness = Harness::new("clash", true);
        fs::create_dir(harness.root.join("Documents")).unwrap();
        fs::write(harness.root.join("Documents/a.pdf"), b"keep").unwrap();
        fs::write(harness.root.join("a.pdf"), b"incoming").unwrap();
        assert!(harness.wait_for(FIVE_SECONDS, |root| {
            root.join("Documents/a (1).pdf").exists()
        }));
        assert_eq!(
            fs::read(harness.root.join("Documents/a.pdf")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn disabled_organizer_moves_nothing_and_watches_nothing() {
        let mut harness = Harness::new("disabled", false);
        fs::write(harness.root.join("quiet.pdf"), b"x").unwrap();
        assert!(!harness.wait_for(Duration::from_millis(600), |root| {
            root.join("Documents").exists()
        }));
        assert!(harness.root.join("quiet.pdf").exists());
        assert!(!harness.organizer.is_enabled());
    }

    #[test]
    fn disabling_live_stops_pending_moves() {
        let mut harness = Harness::new("live-off", true);
        harness.organizer.set_enabled(false);
        fs::write(harness.root.join("later.pdf"), b"x").unwrap();
        assert!(!harness.wait_for(Duration::from_millis(600), |root| {
            root.join("Documents").exists()
        }));
        harness.organizer.set_enabled(true);
        assert!(harness.organizer.is_enabled());
    }

    #[test]
    fn notice_latch_persists_so_restart_does_not_repeat_it() {
        let mut harness = Harness::new("notice", true);
        fs::write(harness.root.join("first.pdf"), b"x").unwrap();
        assert!(harness.wait_for(FIVE_SECONDS, |root| {
            root.join("Documents/first.pdf").exists()
        }));
        assert!(harness.organizer.take_notice());
        let notice_path = harness.root.with_extension("notice");
        let mut restarted = Organizer::new(harness.root.clone(), notice_path).unwrap();
        restarted.set_enabled(true);
        fs::write(harness.root.join("second.pdf"), b"x").unwrap();
        let mut source = restarted.take_source().unwrap();
        let queue = restarted.queue();
        let deadline = Instant::now() + FIVE_SECONDS;
        while !harness.root.join("Documents/second.pdf").exists() && Instant::now() < deadline {
            read_events(&mut source, &queue);
            restarted.tick(Instant::now());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(harness.root.join("Documents/second.pdf").exists());
        assert!(
            !restarted.take_notice(),
            "persisted latch must suppress the second notice"
        );
    }

    #[test]
    fn vanished_ignored_names_are_pruned_on_settle() {
        let mut harness = Harness::new("prune", true);
        let gone = harness.root.join("gone.pdf");
        let present = harness.root.join(".present.pdf");
        fs::write(&gone, b"gone").unwrap();
        fs::write(&present, b"present").unwrap();
        fs::remove_file(&gone).unwrap();
        // Drain the create/delete notes before seeding the set so the settle
        // prune, not the gone-note path, is what drops the vanished name.
        harness.pump();

        settle_baseline(&mut harness.organizer);
        harness.organizer.ignored.insert("gone.pdf".to_owned());
        harness.organizer.ignored.insert(".present.pdf".to_owned());
        // Prune is amortised: it runs once the interval has elapsed since the last check.
        harness
            .organizer
            .queue
            .borrow_mut()
            .push(("new.pdf".to_owned(), false, false));
        harness
            .organizer
            .tick(Instant::now() + IGNORED_PRUNE_INTERVAL + Duration::from_secs(1));

        assert!(!harness.organizer.ignored.contains("gone.pdf"));
        assert!(harness.organizer.ignored.contains(".present.pdf"));
    }

    #[test]
    fn idle_tick_does_not_prune_or_arm_a_wake() {
        let mut harness = Harness::new("idle", true);
        settle_baseline(&mut harness.organizer);
        harness.organizer.ignored.insert("missing.pdf".to_owned());
        harness.organizer.next_prune = None;

        harness.organizer.tick(Instant::now());

        assert!(harness.organizer.ignored.contains("missing.pdf"));
        assert!(harness.organizer.armed.is_none());
        assert!(harness.organizer.next_prune.is_none());
    }

    /// Ticks until the baseline worker's result is applied (test-only; the reactor waits on wakes).
    fn settle_baseline(organizer: &mut Organizer) {
        let deadline = Instant::now() + FIVE_SECONDS;
        while organizer.baseline.is_some() && Instant::now() < deadline {
            organizer.tick(Instant::now());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(organizer.baseline.is_none(), "baseline never applied");
    }

    #[test]
    fn nothing_moves_while_the_baseline_scan_is_pending() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-dl-pending-{}-{}",
            std::process::id(),
            flamewm_api::clock::unix_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("stuck.pdf"), b"x").unwrap();
        let mut organizer = Organizer::new(root.clone(), root.with_extension("notice")).unwrap();
        // A scan that never answers stands in for a dead mount.
        let (sender, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let now = Instant::now();
        organizer.enabled = true;
        organizer.baseline = Some(PendingBaseline {
            generation: 1,
            cancel,
            result,
            next_check: now + Duration::from_secs(3600),
            retry: BASELINE_RETRY_MIN,
        });
        organizer
            .queue
            .borrow_mut()
            .push(("stuck.pdf".to_owned(), true, false));
        organizer.tick(now + STABLE_AFTER + Duration::from_secs(1));
        assert!(
            root.join("stuck.pdf").exists(),
            "pending scan must hold moves"
        );
        assert!(organizer.baseline.is_some());
        drop(sender);
        // A worker that vanished without a result disables the organizer (fail closed).
        organizer.baseline.as_mut().unwrap().next_check = now;
        organizer.tick(now + Duration::from_secs(1));
        assert!(!organizer.is_enabled());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_file(root.with_extension("notice"));
    }

    #[test]
    fn spawn_refuses_when_earlier_scans_are_still_blocked() {
        let outstanding = Arc::new(AtomicUsize::new(MAX_OUTSTANDING_BASELINE));
        let error = spawn_baseline(PathBuf::from("/nonexistent"), 1, &outstanding)
            .err()
            .expect("cap must refuse");
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert_eq!(
            outstanding.load(Ordering::Acquire),
            MAX_OUTSTANDING_BASELINE
        );
    }

    #[test]
    fn worker_slot_is_released_when_the_scan_finishes() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-dl-slot-{}-{}",
            std::process::id(),
            flamewm_api::clock::unix_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let outstanding = Arc::new(AtomicUsize::new(0));
        let pending = spawn_baseline(root.clone(), 7, &outstanding).unwrap();
        let deadline = Instant::now() + FIVE_SECONDS;
        let outcome = loop {
            if let Ok(message) = pending.result.try_recv() {
                break message;
            }
            assert!(Instant::now() < deadline, "scan never answered");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(outcome.0, 7);
        assert!(outcome.1.is_ok());
        // The slot drops with the worker closure, right after the send.
        let released = Instant::now() + FIVE_SECONDS;
        while outstanding.load(Ordering::Acquire) != 0 && Instant::now() < released {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(outstanding.load(Ordering::Acquire), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn baseline_stops_at_entry_cap_and_flags_partial() {
        let names = ["a", "b", "c", "d", "e"].map(str::to_owned);
        let cancel = AtomicBool::new(false);
        let baseline = bounded_baseline(names.into_iter(), 3, FIVE_SECONDS, &cancel);
        assert!(baseline.incomplete);
        assert_eq!(baseline.names.len(), 3);
        assert!(baseline.names.contains("c") && !baseline.names.contains("d"));
    }

    #[test]
    fn baseline_exactly_at_cap_is_complete() {
        let names = ["x", "y"].map(str::to_owned);
        let cancel = AtomicBool::new(false);
        let baseline = bounded_baseline(names.into_iter(), 2, FIVE_SECONDS, &cancel);
        assert!(!baseline.incomplete);
        assert_eq!(baseline.names.len(), 2);
    }

    #[test]
    fn baseline_past_its_deadline_is_partial() {
        let names = ["x".to_owned()];
        let baseline = bounded_baseline(
            names.into_iter(),
            10,
            Duration::ZERO,
            &AtomicBool::new(false),
        );
        assert!(baseline.incomplete);
        assert_eq!(baseline.names.len(), 0);
    }

    #[test]
    fn baseline_stops_when_cancelled() {
        let names = ["x", "y"].map(str::to_owned);
        let cancel = AtomicBool::new(true);
        let baseline = bounded_baseline(names.into_iter(), 10, FIVE_SECONDS, &cancel);
        assert!(baseline.incomplete);
        assert_eq!(baseline.names.len(), 0);
    }

    #[test]
    fn read_baseline_on_directory_respects_cap() {
        let root = std::env::temp_dir().join(format!(
            "flamewm-dl-baseline-{}-{}",
            std::process::id(),
            flamewm_api::clock::unix_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        for i in 0..5 {
            fs::write(root.join(format!("f{i}.pdf")), b"x").unwrap();
        }
        let baseline = read_baseline(&root, 2, FIVE_SECONDS, &AtomicBool::new(false));
        let _ = fs::remove_dir_all(&root);
        let baseline = baseline.unwrap();
        assert!(baseline.incomplete);
        assert_eq!(baseline.names.len(), 2);
    }

    #[test]
    fn drain_turn_yields_at_event_or_time_budget() {
        assert!(!drain_should_yield(DRAIN_MAX_EVENTS - 1, Duration::ZERO));
        assert!(drain_should_yield(DRAIN_MAX_EVENTS, Duration::ZERO));
        assert!(!drain_should_yield(
            0,
            DRAIN_BUDGET.checked_sub(Duration::from_millis(1)).unwrap()
        ));
        assert!(drain_should_yield(0, DRAIN_BUDGET));
    }

    #[test]
    fn one_drain_turn_is_capped_and_no_event_is_lost() {
        let mut harness = Harness::new("drain-cap", true);
        for i in 0..1000 {
            fs::write(harness.root.join(format!("f{i:04}.bin")), b"x").unwrap();
        }
        // 1000 creates produce 2000 kernel events; one turn must stop short of them.
        read_events(&mut harness.source, &harness.queue);
        let first_turn = harness.queue.borrow().len();
        assert!(
            first_turn > 0 && first_turn < 2000,
            "one turn handled {first_turn} of 2000 events"
        );
        // Later turns (the level-triggered fd re-fires) pick up the rest.
        for _ in 0..200 {
            read_events(&mut harness.source, &harness.queue);
        }
        let names: BTreeSet<String> = harness
            .queue
            .borrow()
            .iter()
            .map(|(name, _, _)| name.clone())
            .collect();
        assert_eq!(names.len(), 1000, "every created file must be queued");
    }

    #[test]
    fn note_queue_collapses_to_overflow_sentinel_past_its_cap() {
        let queue = Queue::default();
        for i in 0..NOTE_QUEUE_CAP {
            push_note(&queue, (format!("f{i}"), true, false));
        }
        assert_eq!(queue.borrow().len(), NOTE_QUEUE_CAP);
        push_note(&queue, ("overflow".to_owned(), true, false));
        {
            let notes = queue.borrow();
            assert_eq!(
                notes.len(),
                1,
                "overflow must leave only the rebuild sentinel"
            );
            assert!(notes[0].0.is_empty());
        }
        for i in 0..10_000 {
            push_note(&queue, (format!("late{i}"), false, true));
        }
        assert_eq!(
            queue.borrow().len(),
            1,
            "a queued sentinel absorbs later notes"
        );
    }
}
