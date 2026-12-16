//! Linux pidfd helpers: wait for a child to exit without polling it.
//!
//! A pidfd becomes readable once its process exits. [`open`] creates one for a child the caller
//! still holds unreaped, so the pid cannot have been recycled. [`wait_readable`] sleeps in poll(2)
//! until the descriptor is readable or a timeout passes. Callers keep their polling loop as the
//! fallback for kernels or sandboxes that refuse `pidfd_open` (ENOSYS, EPERM).

use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags};
use rustix::time::Timespec;

/// Converts a `u32` pid to the signed form the kernel takes. Zero and out-of-range values are
/// refused, because pid 0 names the caller's own process group.
fn raw_pid(pid: u32) -> Option<Pid> {
    i32::try_from(pid).ok().and_then(Pid::from_raw)
}

/// Opens a pidfd for `pid`. Call it while the child is still unreaped.
///
/// # Errors
/// Returns `InvalidInput` for an unusable pid, or the `pidfd_open` error (ENOSYS on old kernels,
/// EPERM under seccomp). Either one means the caller falls back to polling.
pub fn open(pid: u32) -> io::Result<OwnedFd> {
    let pid = raw_pid(pid).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "pid out of range for pidfd_open",
        )
    })?;
    rustix::process::pidfd_open(pid, PidfdFlags::empty()).map_err(io::Error::from)
}

/// The fallback decision: a usable pidfd, or `None` when the caller must poll instead.
pub fn usable(outcome: io::Result<OwnedFd>) -> Option<OwnedFd> {
    outcome.ok()
}

/// Waits until `fd` is readable (for a pidfd: the process has exited) or `timeout` passes.
///
/// Returns `Ok(true)` when readable, hung up or in error, and `Ok(false)` on timeout. Interrupted
/// polls are retried with the time that remains, so a signal cannot shorten the wait.
///
/// # Errors
/// Returns `InvalidInput` when the timeout does not fit a kernel timespec, or the poll error.
pub fn wait_readable(fd: BorrowedFd<'_>, timeout: Duration) -> io::Result<bool> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "timeout out of range"))?;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let limit = Timespec::try_from(remaining)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "timeout out of range"))?;
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match rustix::event::poll(&mut fds, Some(&limit)) {
            Ok(0) => return Ok(false),
            Ok(_) => {
                let revents = fds[0].revents();
                if revents.intersects(PollFlags::NVAL) {
                    // Let the caller take its polling fallback instead of reporting a timeout.
                    return Err(io::Error::other("pidfd invalid"));
                }
                let ready = PollFlags::IN | PollFlags::HUP | PollFlags::ERR;
                return Ok(revents.intersects(ready));
            }
            Err(error) if error == Errno::INTR => continue,
            Err(error) => return Err(io::Error::from(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::AsFd;

    #[test]
    fn raw_pid_refuses_zero_and_out_of_range() {
        assert!(raw_pid(0).is_none());
        assert!(raw_pid(u32::MAX).is_none());
        assert!(raw_pid(i32::MAX as u32 + 1).is_none());
        assert!(raw_pid(1234).is_some());
    }

    #[test]
    fn fallback_decision_takes_fd_only_on_success() {
        let (fd, _peer) = std::os::unix::net::UnixStream::pair().expect("socketpair");
        assert!(usable(Ok(OwnedFd::from(fd))).is_some());
        let enosys = io::Error::from(Errno::NOSYS);
        assert!(usable(Err(enosys)).is_none());
        let eperm = io::Error::from(Errno::PERM);
        assert!(usable(Err(eperm)).is_none());
    }

    #[test]
    fn wait_readable_reports_readable_pipe() {
        let (reader, mut writer) = io::pipe().expect("pipe");
        writer.write_all(b"x").expect("write");
        let ready = wait_readable(reader.as_fd(), Duration::from_secs(1)).expect("poll");
        assert!(ready);
    }

    #[test]
    fn pidfd_of_an_exited_child_is_readable() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn sh");
        // Kernels or sandboxes without pidfd_open skip the assertion.
        if let Ok(fd) = open(child.id()) {
            let ready = wait_readable(fd.as_fd(), Duration::from_secs(1)).expect("poll");
            assert!(ready);
        }
        child.wait().expect("reap");
    }

    #[test]
    fn wait_readable_times_out_on_empty_pipe() {
        let (reader, _writer) = io::pipe().expect("pipe");
        let started = Instant::now();
        let ready = wait_readable(reader.as_fd(), Duration::from_millis(20)).expect("poll");
        assert!(!ready);
        assert!(started.elapsed() >= Duration::from_millis(15));
    }
}
