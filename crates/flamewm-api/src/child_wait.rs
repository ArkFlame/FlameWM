//! Lets a supervisor sleep until its child exits, instead of sleep-polling `try_wait`.
//!
//! A pidfd becomes readable when the child exits, so a `poll` on it wakes at once. [`park`] and
//! [`pidfd`] let a caller with its own deadline and probe cadence replace its plain sleep;
//! [`wait_until`] is the bounded wait for callers that need no more than that. When the kernel
//! refuses `pidfd_open` (older than 5.3, seccomp, descriptor limit), [`pidfd`] returns `None` and
//! [`park`] sleeps exactly as the old loop did.
//!
//! Linux only. Shared by the assistant core, the screen recorder and the settings helpers, which
//! all reap children.

use std::io;
use std::os::fd::OwnedFd;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, pidfd_open};

/// A pidfd for `child`, or `None` when the kernel refuses one. Call it while the child is still
/// unreaped: the pid names this child only until it is reaped.
#[must_use]
pub fn pidfd(child: &Child) -> Option<OwnedFd> {
    pidfd_open(Pid::from_child(child), PidfdFlags::empty()).ok()
}

/// Blocks until the child behind `pidfd` exits or `timeout` passes. Without a pidfd, or when the
/// wait cannot be set up, it sleeps for `timeout`. An interrupted poll returns early; the caller's
/// `try_wait` decides what happens next.
pub fn park(pidfd: Option<&OwnedFd>, timeout: Duration) {
    let (Some(fd), Ok(timespec)) = (pidfd, Timespec::try_from(timeout)) else {
        thread::sleep(timeout);
        return;
    };
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    match poll(&mut fds, Some(&timespec)) {
        Ok(_) | Err(Errno::INTR) => {}
        Err(_) => thread::sleep(timeout),
    }
}

/// Children handed to a reaper thread that has not yet seen them exit.
static REAPING: AtomicUsize = AtomicUsize::new(0);

/// How many children [`reap_on_thread`] is still waiting on. A caller about to start another
/// process into the same stuck resource (a GPU driver lock) checks this first and refuses while it
/// is non-zero.
#[must_use]
pub fn reaping() -> usize {
    REAPING.load(Ordering::Acquire)
}

/// Hands `child` to a detached thread named `name` that waits for it, so the caller never blocks on
/// a child that ignores `SIGKILL` (stuck in uninterruptible sleep). When no thread can be started,
/// the child comes back in `Err` for the caller to sample, park or drop; dropping a `Child` never
/// reaps it. [`reaping`] counts the child until its reaper sees it exit.
///
/// # Errors
///
/// Returns the child when the reaper thread cannot be spawned.
pub fn reap_on_thread(child: Child, name: String) -> Result<(), Child> {
    // The child sits behind an `Arc<Mutex<_>>` so a failed spawn, which drops the thread's closure,
    // still leaves it reachable here. The count rises before the spawn so the reaper's decrement
    // can never run first.
    let slot = Arc::new(Mutex::new(Some(child)));
    let reaper_slot = Arc::clone(&slot);
    REAPING.fetch_add(1, Ordering::AcqRel);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        let taken = reaper_slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut child) = taken {
            let _ = child.wait();
        }
        REAPING.fetch_sub(1, Ordering::AcqRel);
    });
    if spawned.is_ok() {
        return Ok(());
    }
    REAPING.fetch_sub(1, Ordering::AcqRel);
    let taken = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
    match taken {
        Some(child) => Err(child),
        None => Ok(()),
    }
}

/// Waits for `child` to exit or `limit` to pass, probing with `try_wait` between pauses. The pause
/// starts at `first_pause` and doubles up to `max_pause`; a pidfd wakes the probe as soon as the
/// child exits, so the pause only bounds the probe cadence when no pidfd is available.
///
/// `Ok(None)` means the deadline passed with the child still running; the caller decides whether to
/// kill it. The child is not touched here.
///
/// # Errors
///
/// Returns the error from `try_wait`, unchanged.
pub fn wait_until(
    child: &mut Child,
    limit: Duration,
    first_pause: Duration,
    max_pause: Duration,
) -> io::Result<Option<ExitStatus>> {
    let pidfd = pidfd(child);
    let deadline = Instant::now() + limit;
    let mut pause = first_pause;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        park(pidfd.as_ref(), pause.min(deadline - now));
        pause = (pause * 2).min(max_pause);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn exit_is_reported_and_a_running_child_times_out_unkilled() {
        let mut quick = Command::new("true").spawn().expect("spawn true");
        let exited = wait_until(
            &mut quick,
            Duration::from_secs(10),
            Duration::from_millis(1),
            Duration::from_millis(5),
        );
        assert!(matches!(exited, Ok(Some(status)) if status.success()));

        let mut slow = Command::new("sleep").arg("5").spawn().expect("spawn sleep");
        let waited = wait_until(
            &mut slow,
            Duration::from_millis(30),
            Duration::from_millis(1),
            Duration::from_millis(5),
        );
        assert!(matches!(waited, Ok(None)));
        assert!(
            matches!(slow.try_wait(), Ok(None)),
            "the helper must not be killed here"
        );
        let _ = slow.kill();
        let _ = slow.wait();
    }
}
