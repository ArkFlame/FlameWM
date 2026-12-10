//! Live directory refresh: an inotify watch on the visible directory on a helper thread.
//! Bursts of events are coalesced on the trailing edge; `notify` runs once, `QUIET` after the last
//! drained batch, so a burst (archive extraction, large copy) flushes its final event instead of
//! firing once per `QUIET` mid-burst. A burst that never goes quiet (continuous `MODIFY` events)
//! still repaints once per `MAX_WAIT` so the listing never freezes behind it.
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flamewm_desktop_core::watcher::{WatchEvent, WatchEventKind, reduce};
use flamewm_integrations_linux::device_watch::stop_and_join;
use inotify::{Inotify, WatchMask};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

pub const QUIET: Duration = Duration::from_millis(200);

/// Upper bound on how long a burst may defer its refresh. `MASK` includes `MODIFY`, so a large
/// copy into the visible directory emits events continuously; without this cap the listing would
/// not repaint until the copy ended. One refresh per second during such a burst keeps the view
/// live while still coalescing the hundreds of events behind it.
pub const MAX_WAIT: Duration = Duration::from_secs(1);

const MASK: WatchMask = WatchMask::CREATE
    .union(WatchMask::DELETE)
    .union(WatchMask::MODIFY)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::ATTRIB)
    .union(WatchMask::CLOSE_WRITE)
    .union(WatchMask::DELETE_SELF)
    .union(WatchMask::MOVE_SELF);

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

/// Owns the watch thread. The thread blocks in `poll` on the inotify fd and a stop pipe, so an idle
/// watch costs no wakeups. Dropping it writes the stop pipe and joins the thread.
pub struct DirWatch {
    stop_tx: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl DirWatch {
    pub fn spawn(dir: &Path, notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        Self::spawn_counting(dir, notify, None)
    }

    /// `wakeups` counts every return from `poll`; tests use it to prove an idle watch does not tick.
    fn spawn_counting(
        dir: &Path,
        notify: impl Fn() + Send + 'static,
        wakeups: Option<Arc<AtomicUsize>>,
    ) -> io::Result<Self> {
        let mut inotify = Inotify::init()?;
        inotify.watches().add(dir, MASK)?;
        let (stop_rx, stop_tx) = rustix::pipe::pipe().map_err(io::Error::from)?;
        let thread = thread::Builder::new()
            .name("explorer-refresh".into())
            .spawn(move || {
                flamewm_integrations_linux::background::lower_current_thread();
                let mut buffer = [0_u8; 4096];
                // Last drained batch: the quiet deadline counts from here.
                let mut pending: Option<Instant> = None;
                // First batch of the current burst: bounds how long continuous churn may defer.
                let mut burst_start: Option<Instant> = None;
                // Typed events for the whole burst, held until the quiet/max-wait deadline so a
                // rename split across buffers or wakeups still reaches the reducer as one pair.
                let mut pending_events: Vec<WatchEvent> = Vec::new();
                loop {
                    let now = Instant::now();
                    let timeout = poll_timeout_ms(pending, burst_start, now).map(|ms| Timespec {
                        tv_sec: (ms / 1000) as _,
                        tv_nsec: ((ms % 1000) * 1_000_000) as _,
                    });
                    let mut fds = [
                        PollFd::new(&inotify, PollFlags::IN),
                        PollFd::new(&stop_rx, PollFlags::IN),
                    ];
                    match poll(&mut fds, timeout.as_ref()) {
                        Ok(_) => {}
                        Err(Errno::INTR) => continue,
                        Err(_) => break,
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
                    if inotify_ready {
                        // Drain the whole kernel queue per wakeup instead of one 4 KiB buffer:
                        // a burst larger than the buffer used to return to `poll` for each chunk,
                        // rebuilding the poll set and re-reading the clock every time.
                        let mut had_events = false;
                        loop {
                            match inotify.read_events(&mut buffer) {
                                Ok(events) => {
                                    if !drain_watch_chunk(&mut pending_events, events, watch_event)
                                    {
                                        break;
                                    }
                                    had_events = true;
                                }
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                                Err(_) => return,
                            }
                        }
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
                        // The app has no per-path listing API: `notify` requests one complete
                        // listing either way. The plan keeps the cap decision explicit, so a
                        // capped burst discards its touched set instead of applying it.
                        plan_refresh(&events).apply(&notify, |_| notify());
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
        let watch = DirWatch::spawn(&dir, move || {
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
    fn idle_watch_does_not_wake_and_drop_returns_promptly() {
        let dir = std::env::temp_dir().join(format!("flamewm-refresh-idle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let fired = Arc::new(AtomicUsize::new(0));
        let fired_in = Arc::clone(&fired);
        let watch = DirWatch::spawn_counting(
            &dir,
            move || {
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
        let watch = DirWatch::spawn(&dir, move || {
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
        assert!(applied.is_empty());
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
