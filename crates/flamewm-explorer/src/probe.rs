//! Deadline-bounded filesystem probes for decisions taken on the UI thread.
//!
//! A `stat` on a hung network mount blocks in the kernel for as long as the mount is stuck. Any UI
//! decision that needs file facts (open a path, commit an address, check a drop target) goes through
//! these helpers: the syscall runs on a short-lived helper thread and the caller waits at most
//! `PROBE_TIMEOUT`. A probe that times out reports `TimedOut`; its helper thread is left to finish
//! when the mount answers, and at most `MAX_STUCK` such helpers may exist at once.

use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Longest a UI decision waits for one probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
/// Helpers running or abandoned on a hung mount. A slot is reserved before the helper spawns, so at
/// most this many helpers exist at once; past this, probes fail at once.
pub const MAX_STUCK: usize = 8;

static STUCK: AtomicUsize = AtomicUsize::new(0);

const PENDING: u8 = 0;
const FINISHED: u8 = 1;
const ABANDONED: u8 = 2;

/// Releases one reserved helper slot when the helper thread ends, panic included.
struct ReleaseSlot;

impl Drop for ReleaseSlot {
    fn drop(&mut self) {
        STUCK.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Runs `op` on a helper thread and waits at most `limit` for its result. `None` on timeout, or when
/// the helper cannot start or too many helpers already exist. The slot is reserved before spawning
/// (never counted afterwards by the waiter), so concurrent probes cannot overshoot `MAX_STUCK`, and
/// the helper's drop guard frees the slot even when the waiter timed out or `op` panicked.
pub fn run_bounded<T: Send + 'static>(
    limit: Duration,
    op: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if STUCK.fetch_add(1, Ordering::AcqRel) >= MAX_STUCK {
        STUCK.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(AtomicU8::new(PENDING));
    let helper_state = Arc::clone(&state);
    let spawned = std::thread::Builder::new()
        .name("explorer-probe".into())
        .spawn(move || {
            let _slot = ReleaseSlot;
            // The value is sent before the state flips, so a waiter that sees FINISHED can take it.
            let _ = tx.send(op());
            helper_state.swap(FINISHED, Ordering::AcqRel);
        });
    if spawned.is_err() {
        STUCK.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    match rx.recv_timeout(limit) {
        Ok(value) => Some(value),
        Err(_) => {
            if state.swap(ABANDONED, Ordering::AcqRel) == FINISHED {
                // The helper finished just before the deadline: its value is already queued.
                rx.try_recv().ok()
            } else {
                None
            }
        }
    }
}

/// `fs::metadata` (follows symlinks) with the UI deadline. `TimedOut` when the probe did not answer.
pub fn metadata(path: &Path) -> io::Result<Metadata> {
    let path: PathBuf = path.to_path_buf();
    run_bounded(PROBE_TIMEOUT, move || fs::metadata(path)).unwrap_or_else(|| Err(timed_out()))
}

/// `fs::symlink_metadata` (does not follow symlinks) with the UI deadline.
pub fn symlink_metadata(path: &Path) -> io::Result<Metadata> {
    let path: PathBuf = path.to_path_buf();
    run_bounded(PROBE_TIMEOUT, move || fs::symlink_metadata(path))
        .unwrap_or_else(|| Err(timed_out()))
}

/// Same answer as `Path::is_dir`, but a hung mount reads as "not a directory" after the deadline.
#[must_use]
pub fn is_dir(path: &Path) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Same answer as `Path::is_file`, bounded like `is_dir`.
#[must_use]
pub fn is_file(path: &Path) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_file())
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "filesystem probe timed out")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answering_probe_returns_its_value() {
        assert_eq!(run_bounded(Duration::from_secs(5), || 7), Some(7));
    }

    #[test]
    fn probe_of_a_local_path_matches_std() {
        let dir = std::env::temp_dir();
        assert_eq!(is_dir(&dir), dir.is_dir());
        assert!(!is_file(&dir));
        assert!(metadata(&dir.join("flamewm-probe-no-such-entry")).is_err());
    }

    #[test]
    fn blocked_probe_times_out_and_the_caller_moves_on() {
        // The helper blocks until the test releases it, standing in for a hung mount.
        let (release, gate) = mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let outcome = run_bounded(Duration::from_millis(30), move || {
            let _ = gate.recv();
            1_u8
        });
        assert_eq!(outcome, None);
        assert!(started.elapsed() < Duration::from_secs(2));
        // Releasing the helper lets it finish without a panic or a second delivery.
        let _ = release.send(());
    }
}
