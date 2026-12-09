//! Child-process stdio as a reactor source. The source owns the `Child`, its stdin and its stdout;
//! the reactor owns the registration. Dropping the source kills and reaps the child if it is still
//! running; [`ChildPipe::wait`] is idempotent for callers that reap earlier.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

/// Longest [`ChildPipe::wait`] blocks its caller. The shell calls it on the event-loop thread, so a
/// helper stuck in uninterruptible sleep must not freeze the UI. Past this limit the child is
/// abandoned: it is no longer waited on, the kernel reaps it whenever it finally exits, and the
/// caller gets `TimedOut`.
const REAP_LIMIT: Duration = Duration::from_millis(250);
const POLL_INTERVAL: Duration = Duration::from_millis(5);

std::thread_local! {
    static WAIT_CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Successful waits on this thread, including drops. Test seam for the shell's auth paths.
#[doc(hidden)]
pub fn wait_calls() -> usize {
    WAIT_CALLS.with(Cell::get)
}

#[doc(hidden)]
pub fn reset_wait_calls() {
    WAIT_CALLS.with(|count| count.set(0));
}

pub struct ChildPipe {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    reaped: bool,
}

impl ChildPipe {
    /// Spawns `command` with piped stdin and stdout. Stdout is nonblocking for reactor reads.
    ///
    /// # Errors
    /// Returns the spawn error, or an error when the pipes cannot be set up.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("child stdin missing"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("child stdout missing"))?;
        let flags = fcntl_getfl(stdout.as_fd()).map_err(io::Error::from)?;
        fcntl_setfl(stdout.as_fd(), flags | OFlags::NONBLOCK).map_err(io::Error::from)?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
            reaped: false,
        })
    }

    /// Writes `line` plus a newline to the child's stdin.
    ///
    /// Typical (short) lines are staged into a stack buffer so the line and its newline leave in a
    /// single write instead of two. The pipe is unbuffered, so no flush is needed.
    ///
    /// # Errors
    /// Returns `BrokenPipe` after [`close_stdin`](Self::close_stdin), or the write error.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        // Longer lines fall back to two writes rather than copying a large payload.
        const STACK_LINE_MAX: usize = 512;

        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "child stdin closed"))?;
        let bytes = line.as_bytes();
        if bytes.len() < STACK_LINE_MAX {
            let mut buf = [0u8; STACK_LINE_MAX];
            let len = bytes.len();
            buf[..len].copy_from_slice(bytes);
            buf[len] = b'\n';
            stdin.write_all(&buf[..=len])
        } else {
            stdin.write_all(bytes)?;
            stdin.write_all(b"\n")
        }
    }

    /// Closes the child's stdin, signalling end of input.
    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    /// Reads what is available from the child's stdout. `Ok(0)` is end of file;
    /// `WouldBlock` means nothing is ready yet.
    ///
    /// # Errors
    /// Returns the read error.
    pub fn read_some(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stdout.read(buf)
    }

    /// Kills the child if it is still running.
    ///
    /// # Errors
    /// Returns the kill error.
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    /// Process id of the child. Valid until the child is reaped with [`ChildPipe::wait`].
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Sends SIGKILL to `pid`. For a timer that holds no pipe. The caller must pass the pid of a
    /// child it has not reaped, and must check that the child is still pending before calling.
    ///
    /// # Errors
    /// Returns `InvalidInput` for a pid that does not fit a process id, or the kill error.
    pub fn kill_pid(pid: u32) -> io::Result<()> {
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "pid out of range"))?;
        rustix::process::kill_process(raw, rustix::process::Signal::KILL).map_err(io::Error::from)
    }

    /// Closes stdin and waits for the child to exit, for at most [`REAP_LIMIT`]. Repeated calls do
    /// not wait twice; they return `NotFound` after the first successful reap.
    ///
    /// # Errors
    /// Returns the wait error, or `TimedOut` when the child is still running at the deadline (for
    /// example stuck in uninterruptible sleep). A timed-out child is left unreaped, so `Drop` makes
    /// one more bounded attempt; it is then abandoned, never blocked on.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.close_stdin();
        if self.reaped {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "child already reaped",
            ));
        }
        let deadline = Instant::now() + REAP_LIMIT;
        let status = loop {
            match self.child.try_wait()? {
                Some(status) => break status,
                None if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "child still running at the reap deadline; abandoned",
                    ));
                }
            }
        };
        self.reaped = true;
        WAIT_CALLS.with(|count| count.set(count.get() + 1));
        Ok(status)
    }
}

impl Drop for ChildPipe {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.kill();
            let _ = self.wait();
        }
    }
}

impl AsFd for ChildPipe {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stdout.as_fd()
    }
}

impl AsRawFd for ChildPipe {
    fn as_raw_fd(&self) -> RawFd {
        self.stdout.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{FdAction, Reactor};

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        command
    }

    #[test]
    fn stdin_line_round_trips_through_child_stdout() {
        let mut pipe = ChildPipe::spawn(&mut sh("read line; echo \"got $line\"")).expect("spawn");
        pipe.write_line("secret").expect("write");
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0u8; 64];
        loop {
            match pipe.read_some(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "child reply timed out");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("read: {e}"),
            }
        }
        assert_eq!(String::from_utf8_lossy(&out), "got secret\n");
        assert!(pipe.wait().expect("wait").success());
    }

    #[test]
    fn dropping_a_running_pipe_kills_and_reaps_once() {
        reset_wait_calls();
        let pipe = ChildPipe::spawn(&mut sh("exec sleep 30")).expect("spawn");
        drop(pipe);
        assert_eq!(wait_calls(), 1);
    }

    #[test]
    fn write_after_close_stdin_is_broken_pipe() {
        let mut pipe = ChildPipe::spawn(&mut sh("cat >/dev/null")).expect("spawn");
        pipe.close_stdin();
        let err = pipe.write_line("x").expect_err("closed");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        pipe.wait().expect("wait");
    }

    #[test]
    fn reactor_dispatches_child_output_and_removes_source_at_eof() {
        let mut reactor = Reactor::new().expect("reactor");
        let pipe = ChildPipe::spawn(&mut sh("printf 'PAM_PROMPT_ECHO_OFF x\\n'")).expect("spawn");
        let seen = Rc::new(RefCell::new(String::new()));
        let sink = Rc::clone(&seen);
        reactor
            .register_child_pipe(pipe, move |_fd, pipe, _readiness| {
                let mut buf = [0u8; 128];
                match pipe.read_some(&mut buf) {
                    Ok(0) => FdAction::Remove,
                    Ok(n) => {
                        sink.borrow_mut()
                            .push_str(&String::from_utf8_lossy(&buf[..n]));
                        FdAction::Continue
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => FdAction::Continue,
                    Err(_) => FdAction::Remove,
                }
            })
            .expect("register");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !seen.borrow().ends_with('\n') && Instant::now() < deadline {
            reactor
                .dispatch(Some(Duration::from_millis(20)))
                .expect("dispatch");
        }
        assert_eq!(seen.borrow().as_str(), "PAM_PROMPT_ECHO_OFF x\n");
    }
}
