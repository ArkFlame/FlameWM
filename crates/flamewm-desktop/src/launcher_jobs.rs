//! Off-turn launcher reads: the `stat` and the `.desktop` parse that refresh a launcher's cached
//! label, icon and validity.
//!
//! The desktop turn only plans which launchers need a fresh read (`refresh::refresh_launchers`).
//! One long-lived worker thread does the file IO, so a dead mount stalls label refresh and never
//! the desktop. A finished read is published through a wake descriptor, and the flush turn applies
//! it only while it is still current (`refresh::refresh_launcher_results`).
//!
//! Bounds: the process has one launcher worker thread. The request map holds one entry per launcher
//! path (a newer request replaces an older one), and the result map holds one entry per path. Both
//! are capped by the launchers the model already holds, so a stuck mount cannot grow them.

use super::*;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Condvar, PoisonError};

/// A finished read, ready to apply on the flush turn.
pub(crate) struct LauncherResult {
    pub(crate) path: PathBuf,
    pub(crate) generation: u64,
    pub(crate) meta: LauncherMeta,
}

/// Work shared between the UI turn and the worker. Pure data: no IO happens here.
#[derive(Default)]
pub(crate) struct LauncherQueue {
    /// Latest request per path, with the applied entry the worker may reuse. A newer request for
    /// a path replaces the older one before the worker takes it.
    requests: BTreeMap<PathBuf, (u64, Option<LauncherMeta>)>,
    /// Finished reads per path, kept until the flush takes them. A newer finish overwrites an older
    /// one, which is safe: the single worker takes requests in order, so a finish never trails a
    /// newer one for the same path.
    done: BTreeMap<PathBuf, (u64, LauncherMeta)>,
}

impl LauncherQueue {
    fn request(&mut self, path: PathBuf, generation: u64, held: Option<LauncherMeta>) {
        self.requests.insert(path, (generation, held));
    }

    fn next_request(&mut self) -> Option<(PathBuf, u64, Option<LauncherMeta>)> {
        self.requests
            .pop_first()
            .map(|(path, (generation, held))| (path, generation, held))
    }

    fn finish(&mut self, path: PathBuf, generation: u64, meta: LauncherMeta) {
        self.done.insert(path, (generation, meta));
    }

    fn take_done(&mut self) -> Vec<LauncherResult> {
        std::mem::take(&mut self.done)
            .into_iter()
            .map(|(path, (generation, meta))| LauncherResult {
                path,
                generation,
                meta,
            })
            .collect()
    }
}

/// Handle the desktop turn uses to request reads and to collect finished ones.
pub(crate) struct LauncherJobs {
    shared: Arc<(Mutex<LauncherQueue>, Condvar)>,
    wake_read: UnixStream,
}

impl LauncherJobs {
    /// Starts the one worker thread. Its failure is the only error; a request never fails.
    pub(crate) fn new() -> Result<Self, String> {
        let (wake_read, wake_write) =
            UnixStream::pair().map_err(|error| format!("create launcher wake pair: {error}"))?;
        wake_read
            .set_nonblocking(true)
            .map_err(|error| format!("configure launcher wake reader: {error}"))?;
        wake_write
            .set_nonblocking(true)
            .map_err(|error| format!("configure launcher wake writer: {error}"))?;
        let shared = Arc::new((Mutex::new(LauncherQueue::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("flamewm-desktop-launchers".to_owned())
            .spawn(move || worker_loop(&worker_shared, &wake_write))
            .map_err(|error| format!("start launcher worker: {error}"))?;
        Ok(Self { shared, wake_read })
    }

    /// Read end that becomes readable as soon as one read finishes.
    #[must_use]
    pub(crate) fn wake_fd(&self) -> RawFd {
        self.wake_read.as_raw_fd()
    }

    /// Consumes the wake bytes. The results stay queued until the flush turn takes them.
    pub(crate) fn wake_drain(&self) {
        let mut buffer = [0_u8; 64];
        let mut reader = &self.wake_read;
        loop {
            match reader.read(&mut buffer) {
                Ok(read) if read > 0 => {}
                Ok(_) => break,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => {
                    flamewm_api::diag_eprintln!("desktop: launcher wake drain failed: {error}");
                    break;
                }
            }
        }
    }

    /// Queues one read. A request for a path already queued replaces it, so the queue stays bounded.
    pub(crate) fn request(&self, path: PathBuf, generation: u64, held: Option<LauncherMeta>) {
        let (queue, ready) = &*self.shared;
        lock_queue(queue).request(path, generation, held);
        ready.notify_one();
    }

    /// Takes every finished read published since the last call.
    pub(crate) fn take_results(&self) -> Vec<LauncherResult> {
        lock_queue(&self.shared.0).take_done()
    }
}

fn lock_queue(queue: &Mutex<LauncherQueue>) -> std::sync::MutexGuard<'_, LauncherQueue> {
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

fn worker_loop(shared: &(Mutex<LauncherQueue>, Condvar), wake: &UnixStream) {
    let (queue, ready) = shared;
    loop {
        let (path, generation, held) = {
            let mut guard = lock_queue(queue);
            loop {
                if let Some(job) = guard.next_request() {
                    break job;
                }
                guard = ready.wait(guard).unwrap_or_else(PoisonError::into_inner);
            }
        };
        // A panicking read must still publish a result, or the entry would stay pending forever.
        // The unreadable entry has no stamp, so the next burst that names the file reads it again.
        let meta = flamewm_session_core::diagnostics::guard("desktop-launcher", || {
            resolve_launcher(&path, held)
        })
        .unwrap_or_else(|_| unreadable_launcher());
        lock_queue(queue).finish(path, generation, meta);
        // A full wake pipe still holds an earlier byte, and the drain that byte triggers takes this
        // result too, so a lost write cannot hide it.
        let mut writer = wake;
        let _ = writer.write_all(&[1]);
    }
}

/// Stamps the file and reuses `held` when its stamp is unchanged. Otherwise reads and parses it.
fn resolve_launcher(path: &Path, held: Option<LauncherMeta>) -> LauncherMeta {
    let stamp = launcher_stamp(path);
    match held {
        Some(held) if held.stamp == stamp && stamp.modified.is_some() => held,
        _ => parse_launcher(path, stamp),
    }
}

fn unreadable_launcher() -> LauncherMeta {
    LauncherMeta {
        icon: String::new(),
        name: String::new(),
        valid: false,
        stamp: LauncherStamp {
            len: 0,
            modified: None,
            linked: false,
        },
    }
}

/// File identity for launcher cache reuse. An unreadable file yields `modified: None`, which is
/// never reused, so a transient stat failure is retried on the next refresh. The stamp follows a
/// symlink to its target (`metadata`); `linked` is read from the link itself (`symlink_metadata`).
fn launcher_stamp(path: &Path) -> LauncherStamp {
    let linked = fs::symlink_metadata(path).is_ok_and(|link| link.file_type().is_symlink());
    match fs::metadata(path) {
        Ok(metadata) => LauncherStamp {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            linked,
        },
        Err(_) => LauncherStamp {
            len: 0,
            modified: None,
            linked,
        },
    }
}

/// Names of the cached launchers read through a symlink, skipping any whose read is already in
/// flight. Their targets live outside the desktop folder, so the folder watch never names them; the
/// recheck hands these names to the next refresh, and the worker restats each one.
pub(crate) fn linked_launcher_names(
    launchers: &BTreeMap<PathBuf, LauncherMeta>,
    pending: &BTreeMap<PathBuf, u64>,
) -> Vec<std::ffi::OsString> {
    launchers
        .iter()
        .filter(|(path, meta)| meta.stamp.linked && !pending.contains_key(*path))
        .filter_map(|(path, _)| path.file_name().map(std::ffi::OsStr::to_os_string))
        .collect()
}

/// Reads the launcher file once (bounded by `safe_config`'s 256 KiB cap) and parses that text for both
/// the entry and its localized display name. An unreadable or oversized file is an invalid launcher with
/// no name, the same outcome the two separate reads gave.
fn parse_launcher(path: &Path, stamp: LauncherStamp) -> LauncherMeta {
    let Ok(text) = flamewm_api::safe_config::read_text(path) else {
        return LauncherMeta {
            icon: String::new(),
            name: String::new(),
            valid: false,
            stamp,
        };
    };
    let display = flamewm_applications::desktop_entry_display_name(&text);
    // A placed launcher is an explicit shortcut, so menu-only visibility keys must not hide it.
    match DesktopEntry::from_placed_text(path, &text) {
        Ok(Some(entry)) => LauncherMeta {
            icon: entry.icon().to_owned(),
            name: display.unwrap_or_else(|| entry.name().to_owned()),
            valid: true,
            stamp,
        },
        Ok(None) | Err(_) => LauncherMeta {
            icon: String::new(),
            name: display.unwrap_or_default(),
            valid: false,
            stamp,
        },
    }
}

/// Whether a launcher needs a read this pass. `touched`: the directory watch named it, or the
/// names are unknown. `pending`: a read is already in flight. `reusable`: the applied entry has a
/// known stamp. An in-flight read is superseded only by a touch, so a burst that does not name the
/// file leaves it alone.
pub(crate) fn launcher_read_due(touched: bool, pending: bool, reusable: bool) -> bool {
    touched || (!pending && !reusable)
}

/// Whether a finished read may land. It must be the latest request for its path, and the path must
/// still be on the desktop. Anything else is stale.
pub(crate) fn launcher_result_current(pending: Option<u64>, generation: u64, listed: bool) -> bool {
    listed && pending == Some(generation)
}

/// Whether a landed read changes a projected field (label, icon, validity). A new entry always does.
pub(crate) fn launcher_projection_differs(
    held: Option<&LauncherMeta>,
    parsed: &LauncherMeta,
) -> bool {
    held.is_none_or(|held| {
        held.icon != parsed.icon || held.name != parsed.name || held.valid != parsed.valid
    })
}

/// Applies the current finished reads to the cache and clears their pending marks. Stale results
/// are dropped and leave the pending mark for the newer read. Returns whether a projected field
/// changed.
pub(crate) fn apply_launcher_results(
    launchers: &mut BTreeMap<PathBuf, LauncherMeta>,
    pending: &mut BTreeMap<PathBuf, u64>,
    results: Vec<LauncherResult>,
    listed: impl Fn(&Path) -> bool,
) -> bool {
    let mut projected_changed = false;
    for result in results {
        let current = launcher_result_current(
            pending.get(&result.path).copied(),
            result.generation,
            listed(&result.path),
        );
        if !current {
            continue;
        }
        pending.remove(&result.path);
        projected_changed |= launcher_projection_differs(launchers.get(&result.path), &result.meta);
        launchers.insert(result.path, result.meta);
    }
    projected_changed
}

/// Whether a double-click on this item must wait for its first read. Only a launcher with no cache
/// entry and a read in flight waits. A cached entry opens at once, with its last known validity.
pub(crate) fn open_waits_for_parse(is_launcher: bool, cached: bool, pending: bool) -> bool {
    is_launcher && !cached && pending
}

/// Longest a held double-click waits for its launcher's first read. Past this the open is dropped
/// with a report, so a read that returns after a stuck mount recovers never opens an old click.
pub(crate) const DEFERRED_OPEN_MAX_WAIT: Duration = Duration::from_secs(5);

/// Whether a held double-click made at `since` has waited past `DEFERRED_OPEN_MAX_WAIT` by `now`.
pub(crate) fn deferred_open_expired(since: Instant, now: Instant) -> bool {
    now.saturating_duration_since(since) > DEFERRED_OPEN_MAX_WAIT
}

/// Most double-clicks held at once for launchers still on their first read. A batch past this
/// reports the rest instead of growing the queue without limit.
pub(crate) const DEFERRED_OPEN_CAP: usize = 64;

/// Holds a double-click on a launcher whose first read is in flight, in click order. A launcher
/// already held keeps its place and takes the newer click time. Returns `false`, holding nothing,
/// when the queue is full.
pub(crate) fn hold_deferred_open(
    held: &mut std::collections::VecDeque<(PathBuf, Instant)>,
    path: &Path,
    since: Instant,
) -> bool {
    if let Some(index) = held.iter().position(|(held_path, _)| held_path == path) {
        held[index].1 = since;
        return true;
    }
    if held.len() >= DEFERRED_OPEN_CAP {
        return false;
    }
    held.push_back((path.to_path_buf(), since));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(len: u64) -> LauncherStamp {
        LauncherStamp {
            len,
            modified: None,
            linked: false,
        }
    }

    fn linked_meta(len: u64) -> LauncherMeta {
        LauncherMeta {
            stamp: LauncherStamp {
                linked: true,
                ..stamp(len)
            },
            ..meta("", "", true, len)
        }
    }

    #[test]
    fn linked_names_skip_plain_launchers_and_reads_in_flight() {
        let mut launchers = BTreeMap::new();
        launchers.insert(PathBuf::from("/d/plain.desktop"), meta("", "", true, 1));
        launchers.insert(PathBuf::from("/d/linked.desktop"), linked_meta(2));
        launchers.insert(PathBuf::from("/d/busy.desktop"), linked_meta(3));
        let pending = BTreeMap::from([(PathBuf::from("/d/busy.desktop"), 7_u64)]);
        assert_eq!(
            linked_launcher_names(&launchers, &pending),
            vec![std::ffi::OsString::from("linked.desktop")]
        );
    }

    fn meta(icon: &str, name: &str, valid: bool, len: u64) -> LauncherMeta {
        LauncherMeta {
            icon: icon.to_owned(),
            name: name.to_owned(),
            valid,
            stamp: stamp(len),
        }
    }

    fn result(path: &str, generation: u64, meta: LauncherMeta) -> LauncherResult {
        LauncherResult {
            path: PathBuf::from(path),
            generation,
            meta,
        }
    }

    #[test]
    fn queue_coalesces_requests_per_path_to_the_latest() {
        let mut queue = LauncherQueue::default();
        queue.request(PathBuf::from("/d/a.desktop"), 1, None);
        queue.request(PathBuf::from("/d/a.desktop"), 2, None);
        queue.request(PathBuf::from("/d/b.desktop"), 3, None);
        let first = queue.next_request().expect("first request");
        assert_eq!(first.0, PathBuf::from("/d/a.desktop"));
        assert_eq!(first.1, 2);
        let second = queue.next_request().expect("second request");
        assert_eq!(second.0, PathBuf::from("/d/b.desktop"));
        assert!(queue.next_request().is_none());
    }

    #[test]
    fn queue_keeps_one_finished_read_per_path_until_taken() {
        let mut queue = LauncherQueue::default();
        queue.finish(PathBuf::from("/d/a.desktop"), 1, meta("x", "X", true, 1));
        queue.finish(PathBuf::from("/d/a.desktop"), 2, meta("y", "Y", true, 2));
        let taken = queue.take_done();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].generation, 2);
        assert_eq!(taken[0].meta.icon, "y");
        assert!(queue.take_done().is_empty());
    }

    #[test]
    fn touched_or_unstamped_launchers_are_read_and_quiet_ones_are_not() {
        // Quiet, stamped, not in flight: keep the applied entry.
        assert!(!launcher_read_due(false, false, true));
        // A burst named it: read, even with a read in flight (the new burst supersedes it).
        assert!(launcher_read_due(true, false, true));
        assert!(launcher_read_due(true, true, true));
        // New or unreadable entry with nothing in flight: read.
        assert!(launcher_read_due(false, false, false));
        // In flight and not named again: wait, do not re-request on every burst.
        assert!(!launcher_read_due(false, true, false));
    }

    #[test]
    fn only_the_latest_generation_for_a_listed_path_is_current() {
        assert!(launcher_result_current(Some(7), 7, true));
        // Stale: a newer read replaced this one.
        assert!(!launcher_result_current(Some(8), 7, true));
        // No pending read for the path: nothing to land.
        assert!(!launcher_result_current(None, 7, true));
        // Path left the desktop while the read was in flight.
        assert!(!launcher_result_current(Some(7), 7, false));
    }

    #[test]
    fn projection_changes_only_for_label_icon_or_validity() {
        let held = meta("app", "App", true, 1);
        // Same projected fields, new stamp: no projection change.
        assert!(!launcher_projection_differs(
            Some(&held),
            &meta("app", "App", true, 2)
        ));
        assert!(launcher_projection_differs(
            Some(&held),
            &meta("other", "App", true, 1)
        ));
        assert!(launcher_projection_differs(
            Some(&held),
            &meta("app", "Renamed", true, 1)
        ));
        assert!(launcher_projection_differs(
            Some(&held),
            &meta("app", "App", false, 1)
        ));
        // A new entry always changes the projection.
        assert!(launcher_projection_differs(None, &held));
    }

    #[test]
    fn stale_result_is_dropped_and_keeps_the_last_label() {
        let path = PathBuf::from("/d/a.desktop");
        let mut launchers = BTreeMap::from([(path.clone(), meta("old", "Old", true, 1))]);
        let mut pending = BTreeMap::from([(path.clone(), 9_u64)]);
        let changed = apply_launcher_results(
            &mut launchers,
            &mut pending,
            vec![result("/d/a.desktop", 8, meta("stale", "Stale", false, 3))],
            |_| true,
        );
        assert!(!changed);
        assert_eq!(launchers[&path].name, "Old");
        assert!(launchers[&path].valid);
        // The newer read is still pending.
        assert_eq!(pending.get(&path), Some(&9));
    }

    #[test]
    fn current_result_lands_clears_pending_and_reports_a_field_change() {
        let path = PathBuf::from("/d/a.desktop");
        let mut launchers = BTreeMap::from([(path.clone(), meta("old", "Old", true, 1))]);
        let mut pending = BTreeMap::from([(path.clone(), 4_u64)]);
        let changed = apply_launcher_results(
            &mut launchers,
            &mut pending,
            vec![result("/d/a.desktop", 4, meta("new", "New", true, 2))],
            |_| true,
        );
        assert!(changed);
        assert_eq!(launchers[&path].name, "New");
        assert!(pending.is_empty());
    }

    #[test]
    fn unchanged_result_lands_without_a_projection_change() {
        let path = PathBuf::from("/d/a.desktop");
        let mut launchers = BTreeMap::from([(path.clone(), meta("app", "App", true, 1))]);
        let mut pending = BTreeMap::from([(path.clone(), 2_u64)]);
        let changed = apply_launcher_results(
            &mut launchers,
            &mut pending,
            vec![result("/d/a.desktop", 2, meta("app", "App", true, 5))],
            |_| true,
        );
        assert!(!changed);
        assert!(pending.is_empty());
        assert_eq!(launchers[&path].stamp.len, 5);
    }

    #[test]
    fn result_for_an_unlisted_path_is_dropped() {
        let path = PathBuf::from("/d/gone.desktop");
        let mut launchers = BTreeMap::new();
        let mut pending = BTreeMap::from([(path.clone(), 1_u64)]);
        let changed = apply_launcher_results(
            &mut launchers,
            &mut pending,
            vec![result("/d/gone.desktop", 1, meta("app", "App", true, 1))],
            |_| false,
        );
        assert!(!changed);
        assert!(launchers.is_empty());
    }

    #[test]
    fn double_click_waits_only_for_an_uncached_pending_launcher() {
        assert!(open_waits_for_parse(true, false, true));
        // A cached entry opens at once, even while a re-read is in flight.
        assert!(!open_waits_for_parse(true, true, true));
        // Nothing in flight: the cache decides, as before.
        assert!(!open_waits_for_parse(true, false, false));
        // Not a launcher: never waits.
        assert!(!open_waits_for_parse(false, false, true));
    }

    #[test]
    fn held_double_click_expires_after_its_wait_limit() {
        let now = Instant::now();
        assert!(!deferred_open_expired(now, now));
        assert!(!deferred_open_expired(
            now.checked_sub(Duration::from_secs(1)).unwrap(),
            now
        ));
        assert!(deferred_open_expired(
            now.checked_sub(Duration::from_secs(6)).unwrap(),
            now
        ));
    }

    #[test]
    fn every_held_double_click_is_kept_in_click_order() {
        let now = Instant::now();
        let mut held = std::collections::VecDeque::new();
        assert!(hold_deferred_open(
            &mut held,
            Path::new("/d/a.desktop"),
            now
        ));
        assert!(hold_deferred_open(
            &mut held,
            Path::new("/d/b.desktop"),
            now
        ));
        let order: Vec<&Path> = held.iter().map(|(path, _)| path.as_path()).collect();
        assert_eq!(
            order,
            [Path::new("/d/a.desktop"), Path::new("/d/b.desktop")]
        );
        // A repeat click on a held launcher takes the newer time instead of a second slot.
        assert!(hold_deferred_open(
            &mut held,
            Path::new("/d/a.desktop"),
            now
        ));
        assert_eq!(held.len(), 2);
    }

    #[test]
    fn held_double_clicks_are_bounded_and_refuse_only_new_paths() {
        let now = Instant::now();
        let mut held = std::collections::VecDeque::new();
        for index in 0..DEFERRED_OPEN_CAP {
            let path = format!("/d/{index}.desktop");
            assert!(hold_deferred_open(&mut held, Path::new(&path), now));
        }
        assert!(!hold_deferred_open(
            &mut held,
            Path::new("/d/overflow.desktop"),
            now
        ));
        assert!(hold_deferred_open(
            &mut held,
            Path::new("/d/0.desktop"),
            now
        ));
        assert_eq!(held.len(), DEFERRED_OPEN_CAP);
    }
}
