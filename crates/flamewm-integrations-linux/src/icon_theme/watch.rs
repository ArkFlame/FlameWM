//! Icon watch set: every directory whose mtime reveals an added or removed icon.
//!
//! Nothing is dropped. The set is split into two tiers so one check stays bounded:
//! - hot: data dirs, search roots, and theme/size dirs (depth `0..=WATCH_HOT_DEPTH`).
//!   These are few and are where themes and sizes appear, so they are stat-ed on every check.
//! - cold: category dirs (depth `WATCH_HOT_DEPTH + 1..=WATCH_DEPTH`), where icons are actually
//!   added. Each check stat-s a round-robin window of at most `budget` of them, so a full
//!   sweep completes in about `WATCH_SWEEP_CHECKS` checks, and each check does bounded work.
//!
//! Every directory keeps the mtime it had at capture. Any mismatch means a rebuild. Only
//! metadata is read: no descriptor is held per watched directory.

use super::*;
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

/// Depth below each search root that is watched for new icons.
pub(super) const WATCH_DEPTH: usize = 3;
/// Depths `0..=WATCH_HOT_DEPTH` are stat-ed on every check. Deeper depths are swept.
pub(super) const WATCH_HOT_DEPTH: usize = 2;
/// A full cold sweep takes about this many checks (checks run at most every 5s).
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
