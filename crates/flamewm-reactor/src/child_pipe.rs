//! Child-process stdio as a reactor source. The source owns the `Child`, its stdin and its stdout;
//! the reactor owns the registration. Dropping the source closes stdin and, if the child is still
//! running, hands it to a detached reaper that kills and reaps it after a grace period.
//! [`ChildPipe::wait`] is idempotent for callers that reap earlier.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

/// Longest [`ChildPipe::wait`] blocks its caller. The shell calls it on the event-loop thread, so it
/// never waits longer than this. A child still running at the limit is not killed: `wait` returns
/// `TimedOut` and the pipe keeps the child, so a later `wait` or the drop can still collect it.
const REAP_LIMIT: Duration = Duration::from_millis(250);
/// How long a dropped, still-running child may keep running before the detached reaper kills it.
const REAPER_GRACE: Duration = Duration::from_secs(5);
const REAPER_INTERVAL: Duration = Duration::from_millis(20);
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
    /// `None` only after the drop has handed the child away.
    child: Option<Child>,
    pid: u32,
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
            pid: child.id(),
            child: Some(child),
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
        self.child_mut()?.kill()
    }

    /// Process id of the child. Valid until the child is reaped with [`ChildPipe::wait`].
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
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
    /// Returns the wait error, or `TimedOut` when the child is still running at the deadline. A
    /// timed-out child is not killed and stays owned by the pipe, so a later `wait` or the drop can
    /// still collect its status.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.wait_within(REAP_LIMIT)
    }

    /// [`wait`](Self::wait) with an explicit deadline.
    fn wait_within(&mut self, limit: Duration) -> io::Result<ExitStatus> {
        self.close_stdin();
        if self.reaped {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "child already reaped",
            ));
        }
        let deadline = Instant::now() + limit;
        let child = self.child_mut()?;
        let status = loop {
            match child.try_wait()? {
                Some(status) => break status,
                None if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "child still running at the wait deadline; not killed",
                    ));
                }
            }
        };
        self.reaped = true;
        WAIT_CALLS.with(|count| count.set(count.get() + 1));
        Ok(status)
    }

    fn child_mut(&mut self) -> io::Result<&mut Child> {
        self.child
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "child already released"))
    }
}

impl Drop for ChildPipe {
    /// Never blocks. A child that already exited is reaped here; a running child is handed to a
    /// detached reaper, which kills and reaps it after [`REAPER_GRACE`].
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        self.close_stdin();
        let Some(mut child) = self.child.take() else {
            return;
        };
        if !matches!(child.try_wait(), Ok(Some(_))) {
            detach_reaper(child, REAPER_GRACE);
        }
    }
}

/// Hands a still-running child to one detached thread. The thread polls until the child exits or
/// `grace` passes, then kills it and reaps it. The caller never blocks.
fn detach_reaper(child: Child, grace: Duration) {
    let pid = child.id();
    let spawned = thread::Builder::new()
        .name("child-reaper".into())
        .spawn(move || reap_or_kill(child, grace));
    if spawned.is_err() {
        // No thread could be started, so the child cannot be reaped here. Kill it at least, so it
        // does not outlive the pipe; it stays a zombie until the process exits.
        let _ = ChildPipe::kill_pid(pid);
    }
}

fn reap_or_kill(mut child: Child, grace: Duration) {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => thread::sleep(REAPER_INTERVAL),
            Ok(None) | Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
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
    use std::path::Path;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{FdAction, Reactor};

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        command
    }

    /// True once the kernel no longer has `/proc/<pid>`, which for our own child means it was reaped.
    fn proc_gone_within(pid: u32, limit: Duration) -> bool {
        let entry = format!("/proc/{pid}");
        let deadline = Instant::now() + limit;
        while Path::new(&entry).exists() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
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
    fn dropping_a_running_pipe_returns_at_once_and_the_child_is_reaped_later() {
        let pipe = ChildPipe::spawn(&mut sh("exec sleep 30")).expect("spawn");
        let pid = pipe.pid();
        let started = Instant::now();
        drop(pipe);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "drop must not block"
        );
        assert!(proc_gone_within(pid, Duration::from_secs(10)));
    }

    #[test]
    fn detached_reaper_kills_and_reaps_a_hung_child() {
        let child = sh("exec sleep 30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn");
        let pid = child.id();
        detach_reaper(child, Duration::from_millis(50));
        assert!(proc_gone_within(pid, Duration::from_secs(5)));
    }

    #[test]
    fn slow_child_keeps_its_status_past_the_default_limit() {
        let mut pipe = ChildPipe::spawn(&mut sh("sleep 0.6; exit 7")).expect("spawn");
        let err = pipe.wait().expect_err("child outlives REAP_LIMIT");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        let status = pipe
            .wait_within(Duration::from_secs(5))
            .expect("second wait collects the status");
        assert_eq!(status.code(), Some(7));
        assert_eq!(
            pipe.wait().expect_err("already reaped").kind(),
            io::ErrorKind::NotFound
        );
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
