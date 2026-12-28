//! Child-process or socket stdio as a reactor source. The source owns the transport (a `Child` with
//! its stdin and stdout, or a connected `UnixStream`) and the reactor owns the registration. Dropping
//! a process source closes stdin and, if the child is still running, hands it to a detached reaper
//! that kills and reaps it after a grace period. [`ChildPipe::wait`] is idempotent for callers that
//! reap earlier.
//!
//! Two transports share one API so the caller's conversation code does not change:
//! - [`ChildPipe::spawn`]: a child process with piped stdin and stdout.
//! - [`ChildPipe::connect_unix`]: a connected stream socket, for socket-activated helpers. It has no
//!   pid and no exit status; see the method docs for what `pid`, `wait` and `kill` mean there.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};

use crate::pidfd;

/// Longest [`ChildPipe::wait`] blocks its caller. Event-loop code must not call `wait`; it uses
/// [`ChildPipe::try_reap`], which never sleeps (the polkit shell path does). A child still running
/// at the limit is not killed: `wait` returns `TimedOut` and the pipe keeps the child, so a later
/// `wait` or the drop can still collect it.
const REAP_LIMIT: Duration = Duration::from_millis(250);
/// How long a dropped, still-running child may keep running before the detached reaper kills it.
const REAPER_GRACE: Duration = Duration::from_secs(5);
const REAPER_INTERVAL: Duration = Duration::from_millis(50);
/// First pause after a refused nonblocking connect; doubles up to [`CONNECT_BACKOFF_MAX`]. The
/// connect deadline bounds the whole loop, so backing off costs no correctness, only fewer
/// syscalls while a helper's listen backlog stays full.
const CONNECT_BACKOFF_START: Duration = Duration::from_millis(1);
const CONNECT_BACKOFF_MAX: Duration = Duration::from_millis(50);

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

/// Result of one nonblocking socket connect attempt.
pub enum Connect {
    /// The socket is connected.
    Connected(ChildPipe),
    /// The listen backlog was full. Wait [`Backlog::delay`], then call [`Backlog::retry`].
    Backlogged(Backlog),
}

/// A socket connect that the listen backlog refused. It owns the nonblocking socket and the
/// deadline, so the caller decides when to retry; nothing here sleeps.
pub struct Backlog {
    fd: OwnedFd,
    addr: SocketAddrUnix,
    until: Instant,
    delay: Duration,
}

impl Backlog {
    /// How long to wait before the next [`retry`](Self::retry). Starts at [`CONNECT_BACKOFF_START`]
    /// and doubles up to [`CONNECT_BACKOFF_MAX`], as the blocking loop did.
    #[must_use]
    pub fn delay(&self) -> Duration {
        self.delay
    }

    /// Makes the next connect attempt.
    ///
    /// # Errors
    /// Returns `TimedOut` when the backlog is still full past the deadline, or the socket error.
    pub fn retry(self) -> io::Result<Connect> {
        let next = (self.delay * 2).min(CONNECT_BACKOFF_MAX);
        attempt_connect(self.fd, self.addr, self.until, next)
    }
}

/// One connect attempt. On a full backlog returns [`Connect::Backlogged`] holding `delay`, unless the
/// deadline has already passed, which is `TimedOut`.
fn attempt_connect(
    fd: OwnedFd,
    addr: SocketAddrUnix,
    until: Instant,
    delay: Duration,
) -> io::Result<Connect> {
    match connect(fd.as_fd(), &addr) {
        Ok(()) => Ok(Connect::Connected(ChildPipe {
            transport: Transport::Socket {
                stream: UnixStream::from(fd),
                write_open: true,
                reaped: false,
            },
        })),
        Err(error) => {
            let error = io::Error::from(error);
            if error.kind() != io::ErrorKind::WouldBlock {
                return Err(error);
            }
            if Instant::now() >= until {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "helper socket backlog full past the connect deadline",
                ));
            }
            Ok(Connect::Backlogged(Backlog {
                fd,
                addr,
                until,
                delay,
            }))
        }
    }
}

/// The I/O behind a [`ChildPipe`].
enum Transport {
    Process {
        stdout: ChildStdout,
        state: ProcessState,
    },
    Socket {
        stream: UnixStream,
        write_open: bool,
        /// Set by the synthetic [`ChildPipe::wait`] so a second wait refuses.
        reaped: bool,
    },
}

/// The one owner of a child process and everything that keeps its lifecycle correct.
///
/// Every path is a transition between these variants, so a child is owned exactly once and
/// is either reaped here or handed to the detached reaper:
/// - spawn enters `Running`;
/// - a successful `wait`/`try_reap` moves `Running` to `Reaped`;
/// - the pipe's `Drop` moves `Running` to `Reaped` (already exited) or `Detached` (handed off).
///
/// The [`KillHandle`] is a projection of `pid` (see [`ChildPipe::kill_handle`]), and `stdin` is
/// closed before every transition out of `Running`.
enum ProcessState {
    /// Owned and not yet reaped. `pidfd` is opened on the first wait that needs it.
    Running {
        child: Child,
        pid: u32,
        stdin: Option<ChildStdin>,
        pidfd: Option<OwnedFd>,
    },
    /// Reaped by `wait`/`try_reap`; the status was returned to the caller.
    Reaped { pid: u32 },
    /// Handed to the detached reaper, or killed when no thread could start. The join handle is
    /// never joined: the reaper is detached by design, so the UI thread never blocks on it.
    Detached {
        pid: u32,
        #[allow(dead_code)]
        _reaper: Reaper,
    },
}

/// Owns the detached reaper thread. Dropping it detaches the thread; nothing joins it, so the UI
/// thread never waits for a child.
struct Reaper(#[allow(dead_code)] Option<thread::JoinHandle<()>>);

impl ProcessState {
    fn pid(&self) -> u32 {
        match self {
            Self::Running { pid, .. } | Self::Reaped { pid } | Self::Detached { pid, .. } => *pid,
        }
    }

    fn close_stdin(&mut self) {
        if let Self::Running { stdin, .. } = self {
            *stdin = None;
        }
    }
}

pub struct ChildPipe {
    transport: Transport,
}

/// Stops the peer of a [`ChildPipe`] from another owner, such as a timer. It holds no borrow of the
/// pipe. A `Process` handle is only as current as its pid: the caller must check that the child is
/// still unreaped before it calls [`KillHandle::kill`].
#[derive(Debug)]
pub enum KillHandle {
    /// SIGKILL to a child process and the process group it leads.
    Process(u32),
    /// Shuts down both directions of a socket. The helper sees end of input, and the pipe reads end
    /// of file on its next readiness event.
    Socket(UnixStream),
}

impl KillHandle {
    /// Stops the peer. Shutting down a socket that is already closed is not an error.
    ///
    /// # Errors
    /// Returns the kill error, or `InvalidInput` for pid 0.
    pub fn kill(&self) -> io::Result<()> {
        match self {
            Self::Process(pid) => ChildPipe::kill_pid(*pid),
            Self::Socket(stream) => match stream.shutdown(Shutdown::Both) {
                Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
                other => other,
            },
        }
    }
}

impl ChildPipe {
    /// Spawns `command` with piped stdin and stdout. Stdout is nonblocking for reactor reads.
    /// The child leads a new process group, so [`kill`](Self::kill) also stops the helpers it started.
    ///
    /// # Errors
    /// Returns the spawn error, or an error when the pipes cannot be set up.
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()?;
        let setup = (|| -> io::Result<(ChildStdin, ChildStdout)> {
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
            // Stdin is nonblocking too: a full pipe must answer WouldBlock, never park the event loop.
            let flags = fcntl_getfl(stdin.as_fd()).map_err(io::Error::from)?;
            fcntl_setfl(stdin.as_fd(), flags | OFlags::NONBLOCK).map_err(io::Error::from)?;
            Ok((stdin, stdout))
        })();
        let (stdin, stdout) = match setup {
            Ok(pipes) => pipes,
            Err(error) => {
                // A dropped `Child` neither kills nor reaps, so release the spawned child here.
                let _ = kill_group_or_child(&mut child);
                let _ = detach_reaper(child, REAPER_GRACE);
                return Err(error);
            }
        };
        let pid = child.id();
        Ok(Self {
            transport: Transport::Process {
                stdout,
                state: ProcessState::Running {
                    child,
                    pid,
                    stdin: Some(stdin),
                    pidfd: None,
                },
            },
        })
    }

    /// Connects a nonblocking stream socket at `path`, sleeping between retries when the listen
    /// backlog is full. Use it only off the event-loop thread; on the loop, use
    /// [`begin_connect_unix`](Self::begin_connect_unix) and retry from a timer.
    ///
    /// A socket transport has no child process. [`pid`](Self::pid) returns 0, which
    /// [`ChildPipe::kill_pid`] refuses. [`wait`](Self::wait) never blocks: it closes the write side
    /// and returns a synthetic success status (code 0) that carries no information about the peer;
    /// a socket helper reports its outcome on the wire, not through an exit status.
    ///
    /// # Errors
    /// Returns `NotFound` when nothing listens at `path`, `TimedOut` when the backlog stayed full
    /// past `deadline`, or the socket error.
    pub fn connect_unix(path: &Path, deadline: Duration) -> io::Result<Self> {
        let mut connect = Self::begin_connect_unix(path, deadline)?;
        loop {
            match connect {
                Connect::Connected(pipe) => return Ok(pipe),
                Connect::Backlogged(backlog) => {
                    thread::sleep(backlog.delay());
                    connect = backlog.retry()?;
                }
            }
        }
    }

    /// Makes one nonblocking connect attempt at `path` and never sleeps. A refused attempt comes
    /// back as [`Connect::Backlogged`]: the caller waits [`Backlog::delay`] and calls
    /// [`Backlog::retry`]. The deadline is measured from this call.
    ///
    /// # Errors
    /// Returns `NotFound` when nothing listens at `path`, `TimedOut` from a later
    /// [`Backlog::retry`] once `deadline` has passed, or the socket error.
    pub fn begin_connect_unix(path: &Path, deadline: Duration) -> io::Result<Connect> {
        let addr = SocketAddrUnix::new(path).map_err(io::Error::from)?;
        let fd = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .map_err(io::Error::from)?;
        attempt_connect(fd, addr, Instant::now() + deadline, CONNECT_BACKOFF_START)
    }

    /// Writes `line` plus a newline to the peer's stdin (or socket).
    ///
    /// Process stdin never blocks. A socket write that is refused before any byte goes out returns at
    /// once, but one that stalls after part of the line was accepted waits up to 50 ms for room, so the
    /// line is never torn. Socket writes therefore stay off the event-loop thread (see `polkit_helper`).
    ///
    /// The process stdin is nonblocking. A line plus its newline must fit `PIPE_BUF` (4096 bytes on
    /// Linux): the kernel then accepts it in one atomic write or refuses it with `WouldBlock`, so no
    /// partial line can reach the peer. Longer lines are refused with `InvalidInput`.
    ///
    /// # Errors
    /// Returns `BrokenPipe` after [`close_stdin`](Self::close_stdin), `WouldBlock` when the peer's
    /// input pipe is full, `InvalidInput` for an oversized line, or the write error.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        // POSIX guarantees a pipe write of at most PIPE_BUF bytes is all-or-nothing.
        const PIPE_LINE_MAX: usize = 4096;

        match &mut self.transport {
            Transport::Process { state, .. } => {
                let ProcessState::Running { stdin, .. } = state else {
                    return Err(stdin_closed());
                };
                let stdin = stdin.as_mut().ok_or_else(stdin_closed)?;
                let bytes = line.as_bytes();
                let len = bytes.len();
                if len + 1 > PIPE_LINE_MAX {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "line exceeds the atomic pipe write size",
                    ));
                }
                let mut buf = [0u8; PIPE_LINE_MAX];
                buf[..len].copy_from_slice(bytes);
                buf[len] = b'\n';
                // One write of at most PIPE_BUF bytes is atomic; only an interrupted call is retried.
                let result = loop {
                    match stdin.write(&buf[..=len]) {
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        other => break other,
                    }
                };
                wipe_bytes(&mut buf[..=len]);
                match result? {
                    written if written == len + 1 => Ok(()),
                    _ => Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "partial line write to child stdin",
                    )),
                }
            }
            Transport::Socket {
                stream, write_open, ..
            } => {
                if !*write_open {
                    return Err(stdin_closed());
                }
                let mut buf = Vec::with_capacity(line.len() + 1);
                buf.extend_from_slice(line.as_bytes());
                buf.push(b'\n');
                let result = write_all_nonblocking(stream, &buf, |socket| {
                    wait_for_writable(socket, SOCKET_WRITE_PATIENCE)
                });
                wipe_bytes(&mut buf);
                if let Err(error) = &result {
                    // Only WouldBlock means nothing reached the peer. Any other failure, or a
                    // stall after part of the line went out, ends the stream so the helper sees
                    // end of input instead of a half line.
                    if error.kind() != io::ErrorKind::WouldBlock {
                        let _ = stream.shutdown(Shutdown::Write);
                        *write_open = false;
                    }
                }
                result
            }
        }
    }

    /// Closes the peer's input: the child's stdin, or the socket's write side.
    pub fn close_stdin(&mut self) {
        match &mut self.transport {
            Transport::Process { state, .. } => state.close_stdin(),
            Transport::Socket {
                stream, write_open, ..
            } => {
                if *write_open {
                    let _ = stream.shutdown(Shutdown::Write);
                    *write_open = false;
                }
            }
        }
    }

    /// Reads what is available from the peer's stdout (or socket). `Ok(0)` is end of file;
    /// `WouldBlock` means nothing is ready yet.
    ///
    /// # Errors
    /// Returns the read error.
    pub fn read_some(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // A signal can interrupt a read even on a nonblocking descriptor. Retry in place: reporting
        // `Interrupted` would make callers treat a live peer as closed and drop it.
        retry_on_interrupt(|| match &mut self.transport {
            Transport::Process { stdout, .. } => stdout.read(buf),
            Transport::Socket { stream, .. } => stream.read(buf),
        })
    }

    /// Kills the child's process group while the child is still running, or shuts the socket down
    /// both ways.
    ///
    /// # Errors
    /// Returns the kill error.
    pub fn kill(&mut self) -> io::Result<()> {
        match &mut self.transport {
            Transport::Process { state, .. } => match state {
                ProcessState::Running { child, .. } => kill_group_or_child(child),
                ProcessState::Reaped { .. } | ProcessState::Detached { .. } => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "child already released",
                )),
            },
            Transport::Socket { stream, .. } => match stream.shutdown(Shutdown::Both) {
                Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
                other => other,
            },
        }
    }

    /// Process id of the child. Valid until the child is reaped with [`ChildPipe::wait`]. A socket
    /// transport has no process and returns 0; callers must not pass that to [`kill_pid`](Self::kill_pid).
    #[must_use]
    pub fn pid(&self) -> u32 {
        match &self.transport {
            Transport::Process { state, .. } => state.pid(),
            Transport::Socket { .. } => 0,
        }
    }

    /// A handle that stops this pipe's peer from another owner. For a process the handle carries
    /// the pid, so the same reuse rule as [`kill_pid`](Self::kill_pid) applies.
    ///
    /// # Errors
    /// Returns the error from duplicating the socket descriptor.
    pub fn kill_handle(&self) -> io::Result<KillHandle> {
        match &self.transport {
            Transport::Process { state, .. } => Ok(KillHandle::Process(state.pid())),
            Transport::Socket { stream, .. } => Ok(KillHandle::Socket(stream.try_clone()?)),
        }
    }

    /// Sends SIGKILL to the process group `pid` leads, or to `pid` alone when it leads none. For a
    /// timer that holds no pipe. The caller must pass the pid of a child it has not reaped, and must
    /// check that the child is still pending before calling. Pid 0 names the caller's own process
    /// group and is refused.
    ///
    /// # Errors
    /// Returns `InvalidInput` for pid 0 or a pid that does not fit a process id, or the kill error.
    pub fn kill_pid(pid: u32) -> io::Result<()> {
        if pid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "pid 0 names the caller's process group; refusing to kill it",
            ));
        }
        let raw = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "pid out of range"))?;
        rustix::process::kill_process_group(raw, rustix::process::Signal::KILL)
            .or_else(|_| rustix::process::kill_process(raw, rustix::process::Signal::KILL))
            .map_err(io::Error::from)
    }

    /// Closes stdin and waits for the child to exit, for at most [`REAP_LIMIT`]. It blocks the
    /// calling thread, so use it off the event loop only; on the loop, use
    /// [`try_reap`](Self::try_reap). Repeated calls do not wait twice; they return `NotFound` after
    /// the first successful reap. A socket transport
    /// returns at once with a synthetic success status (see [`connect_unix`](Self::connect_unix)).
    ///
    /// # Errors
    /// Returns the wait error, or `TimedOut` when the child is still running at the deadline. A
    /// timed-out child is not killed and stays owned by the pipe, so a later `wait` or the drop can
    /// still collect its status.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.wait_within(REAP_LIMIT)
    }

    /// Closes stdin and reaps the child only if it has already exited. Never sleeps, so it is the
    /// call for the event-loop thread. `Ok(None)` means the child still runs: the pipe keeps it and
    /// the drop hands it to the detached reaper, which kills and reaps it after its grace period.
    ///
    /// # Errors
    /// Returns the `try_wait` error, or `NotFound` after an earlier successful reap.
    pub fn try_reap(&mut self) -> io::Result<Option<ExitStatus>> {
        self.close_stdin();
        match &mut self.transport {
            Transport::Socket { reaped, .. } => {
                if *reaped {
                    return Err(already_reaped());
                }
                *reaped = true;
                count_wait();
                Ok(Some(ExitStatus::from_raw(0)))
            }
            Transport::Process { state, .. } => {
                let ProcessState::Running { child, pid, .. } = state else {
                    return Err(already_reaped());
                };
                let Some(status) = child.try_wait()? else {
                    return Ok(None);
                };
                let pid = *pid;
                *state = ProcessState::Reaped { pid };
                count_wait();
                Ok(Some(status))
            }
        }
    }

    /// [`wait`](Self::wait) with an explicit deadline.
    fn wait_within(&mut self, limit: Duration) -> io::Result<ExitStatus> {
        self.close_stdin();
        match &mut self.transport {
            Transport::Socket { reaped, .. } => {
                if *reaped {
                    return Err(already_reaped());
                }
                *reaped = true;
                count_wait();
                Ok(ExitStatus::from_raw(0))
            }
            Transport::Process { state, .. } => {
                let ProcessState::Running {
                    child, pid, pidfd, ..
                } = state
                else {
                    return Err(already_reaped());
                };
                let deadline = Instant::now() + limit;
                // The child is still unreaped here, so the pid cannot have been recycled.
                if pidfd.is_none() {
                    *pidfd = pidfd::usable(pidfd::open(*pid));
                }
                let kernel_waited = pidfd.as_ref().is_some_and(|fd| {
                    let left = deadline.saturating_duration_since(Instant::now());
                    pidfd::wait_readable(fd.as_fd(), left).is_ok()
                });
                let status = if kernel_waited {
                    // Exited, or the deadline passed; one try_wait decides which.
                    match child.try_wait()? {
                        Some(status) => status,
                        None => return Err(wait_timed_out()),
                    }
                } else {
                    loop {
                        match child.try_wait()? {
                            Some(status) => break status,
                            None if Instant::now() < deadline => thread::sleep(REAPER_INTERVAL),
                            None => return Err(wait_timed_out()),
                        }
                    }
                };
                let pid = *pid;
                *state = ProcessState::Reaped { pid };
                count_wait();
                Ok(status)
            }
        }
    }
}

/// Overwrites the given bytes with zero via volatile writes, so the optimiser cannot elide them.
fn wipe_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        // SAFETY: `byte` is a valid, exclusive, aligned reference to an initialised u8.
        unsafe { ptr::write_volatile(byte, 0) };
    }
}

fn stdin_closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "child stdin closed")
}

fn already_reaped() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "child already reaped")
}

fn wait_timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "child still running at the wait deadline; not killed",
    )
}

/// Records one successful wait, including the synthetic socket wait and drops' reaps.
fn count_wait() {
    WAIT_CALLS.with(|count| count.set(count.get() + 1));
}

/// How long a socket write may wait for room once part of a line is on the wire.
const SOCKET_WRITE_PATIENCE: Duration = Duration::from_millis(50);

/// Runs `attempt` again for as long as it fails with `Interrupted`. Every other outcome, success or
/// error, is returned unchanged.
fn retry_on_interrupt<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match attempt() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Writes all of `bytes` to a nonblocking writer.
///
/// `WouldBlock` before any byte went out is returned as-is: nothing was sent, so the caller may
/// retry the whole line. After a partial write, `WouldBlock` waits for room and resumes. If the
/// wait gives up, the error is `TimedOut` and the caller must end the stream, because the peer has
/// already received part of the line.
fn write_all_nonblocking<W: Write>(
    writer: &mut W,
    mut bytes: &[u8],
    mut wait_writable: impl FnMut(&W) -> bool,
) -> io::Result<()> {
    let mut started = false;
    let deadline = Instant::now() + SOCKET_WRITE_PATIENCE;
    while !bytes.is_empty() {
        match writer.write(bytes) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(sent) => {
                started = true;
                bytes = &bytes[sent..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && !started => {
                return Err(error);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if !wait_writable(&*writer) || Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "helper socket stayed full mid-line",
                    ));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Waits up to `patience` for `socket` to accept more bytes. False when it still will not.
fn wait_for_writable(socket: &UnixStream, patience: Duration) -> bool {
    let mut fds = [rustix::event::PollFd::new(
        socket,
        rustix::event::PollFlags::OUT,
    )];
    let deadline = Instant::now() + patience;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(timeout) = rustix::time::Timespec::try_from(remaining) else {
            return false;
        };
        match rustix::event::poll(&mut fds, Some(&timeout)) {
            Ok(ready) => {
                return ready > 0 && fds[0].revents().contains(rustix::event::PollFlags::OUT);
            }
            Err(error) if error == rustix::io::Errno::INTR && Instant::now() < deadline => {
                continue;
            }
            Err(_) => return false,
        }
    }
}

impl Drop for ChildPipe {
    /// Never blocks. A child that already exited is reaped here; a running child is handed to a
    /// detached reaper, which kills and reaps it after [`REAPER_GRACE`]. A socket is closed.
    fn drop(&mut self) {
        let Transport::Process { state, .. } = &mut self.transport else {
            return;
        };
        // Move the owned handles out so the reaper thread, not `&mut self`, owns them.
        let pid = state.pid();
        let running = std::mem::replace(state, ProcessState::Reaped { pid });
        let ProcessState::Running {
            mut child,
            pid,
            stdin,
            pidfd,
        } = running
        else {
            return;
        };
        drop(stdin);
        drop(pidfd);
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        let reaper = detach_reaper(child, REAPER_GRACE);
        *state = ProcessState::Detached {
            pid,
            _reaper: reaper,
        };
    }
}

/// Hands a still-running child to one detached thread. The thread polls until the child exits or
/// `grace` passes, then kills it and reaps it. The caller never blocks.
///
/// Returns the reaper owner, which callers detach by dropping; nothing joins it.
fn detach_reaper(child: Child, grace: Duration) -> Reaper {
    let pid = child.id();
    // Opened before the thread starts: the child is still unreaped, so the pid is still ours.
    let pid_fd = pidfd::usable(pidfd::open(pid));
    let spawned = thread::Builder::new()
        .name("child-reaper".into())
        .spawn(move || reap_or_kill(child, grace, pid_fd));
    match spawned {
        Ok(handle) => Reaper(Some(handle)),
        Err(_) => {
            // No thread could be started, so the child cannot be reaped here. Kill it at least, so
            // it does not outlive the pipe; it stays a zombie until the process exits.
            let _ = ChildPipe::kill_pid(pid);
            Reaper(None)
        }
    }
}

/// SIGKILL to the process group the child leads, so the helpers it started die with it.
/// [`ChildPipe::spawn`] makes each child its own group leader. When the group cannot be
/// signalled, the child alone is killed. The child must not be reaped yet, so its pid still
/// names this group.
fn kill_group_or_child(child: &mut Child) -> io::Result<()> {
    match rustix::process::kill_process_group(
        rustix::process::Pid::from_child(child),
        rustix::process::Signal::KILL,
    ) {
        Ok(()) => Ok(()),
        Err(_) => child.kill(),
    }
}

fn reap_or_kill(mut child: Child, grace: Duration, pid_fd: Option<OwnedFd>) {
    let deadline = Instant::now() + grace;
    if let Some(fd) = pid_fd.as_ref() {
        match pidfd::wait_readable(fd.as_fd(), grace) {
            // Readable means the child has exited, so this reap does not block.
            Ok(true) => {
                let _ = child.wait();
                return;
            }
            Ok(false) => {
                let _ = kill_group_or_child(&mut child);
                let _ = child.wait();
                return;
            }
            // Poll failed: use the polling loop below for the rest of the grace.
            Err(_) => {}
        }
    }
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => thread::sleep(REAPER_INTERVAL),
            Ok(None) | Err(_) => break,
        }
    }
    let _ = kill_group_or_child(&mut child);
    let _ = child.wait();
}

impl AsFd for ChildPipe {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match &self.transport {
            Transport::Process { stdout, .. } => stdout.as_fd(),
            Transport::Socket { stream, .. } => stream.as_fd(),
        }
    }
}

impl AsRawFd for ChildPipe {
    fn as_raw_fd(&self) -> RawFd {
        self.as_fd().as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    #[test]
    fn interrupted_attempts_are_retried_and_other_outcomes_pass_through() {
        let mut script: Vec<io::Result<usize>> = vec![
            Err(io::Error::from(io::ErrorKind::Interrupted)),
            Err(io::Error::from(io::ErrorKind::Interrupted)),
            Ok(3),
        ];
        let mut calls = 0;
        let got = retry_on_interrupt(|| {
            calls += 1;
            script.remove(0)
        });
        assert_eq!(got.unwrap(), 3);
        assert_eq!(calls, 3);

        let mut calls = 0;
        let got: io::Result<usize> = retry_on_interrupt(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        });
        assert_eq!(got.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(calls, 1, "a would-block read is not retried");
    }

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

    /// `try_reap` is the event-loop reap: a running child returns `Ok(None)` at once (no sleep),
    /// and an exited child is reaped exactly once.
    #[test]
    fn try_reap_never_blocks_and_reaps_once_the_child_exited() {
        let mut pipe = ChildPipe::spawn(&mut sh("sleep 5")).expect("spawn");
        let started = Instant::now();
        assert!(matches!(pipe.try_reap(), Ok(None)));
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "try_reap must not sleep on a running child"
        );
        ChildPipe::kill_pid(pipe.pid()).expect("kill");
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = pipe.try_reap().expect("try_reap") {
                break status;
            }
            assert!(Instant::now() < deadline, "killed child never reaped");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(!status.success());
        assert!(pipe.try_reap().is_err(), "second reap must refuse");
    }

    /// A directory under the system temp dir, removed on drop. Holds a test's listening socket.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "flamewm-child-pipe-{name}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("helper.socket")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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

    /// A child that never reads stdin must not park the event loop: once the pipe is full,
    /// `write_line` answers `WouldBlock` promptly, and an oversized line is refused outright.
    #[test]
    fn full_stdin_pipe_returns_would_block_without_blocking() {
        let mut pipe = ChildPipe::spawn(&mut sh("sleep 30")).expect("spawn");
        let line = "x".repeat(1000);
        let started = Instant::now();
        let mut refused = None;
        for _ in 0..1024 {
            if let Err(error) = pipe.write_line(&line) {
                refused = Some(error.kind());
                break;
            }
        }
        assert_eq!(refused, Some(io::ErrorKind::WouldBlock));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "write_line blocked"
        );
        let oversized = pipe.write_line(&"y".repeat(4096)).expect_err("oversized");
        assert_eq!(oversized.kind(), io::ErrorKind::InvalidInput);
        assert!(pipe.kill().is_ok());
        drop(pipe);
    }

    #[test]
    fn write_after_close_stdin_is_broken_pipe() {
        let mut pipe = ChildPipe::spawn(&mut sh("cat >/dev/null")).expect("spawn");
        pipe.close_stdin();
        let err = pipe.write_line("x").expect_err("closed");
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        pipe.wait().expect("wait");
    }

    /// Accepts the scripted room per call (0 means WouldBlock) and records what it took.
    struct FakeSocket {
        room: Vec<usize>,
        taken: Vec<u8>,
    }

    impl Write for FakeSocket {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.room.is_empty() {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            match self.room.remove(0) {
                0 => Err(io::Error::from(io::ErrorKind::WouldBlock)),
                room => {
                    let n = room.min(buf.len());
                    self.taken.extend_from_slice(&buf[..n]);
                    Ok(n)
                }
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn partial_then_would_block_resumes_and_sends_the_whole_line() {
        let mut socket = FakeSocket {
            room: vec![3, 0, 100],
            taken: Vec::new(),
        };
        let result = write_all_nonblocking(&mut socket, b"hello world\n", |_| true);
        assert!(result.is_ok());
        assert_eq!(socket.taken, b"hello world\n");
    }

    #[test]
    fn would_block_before_any_byte_sends_nothing_and_is_retryable() {
        let mut socket = FakeSocket {
            room: vec![0],
            taken: Vec::new(),
        };
        let error = write_all_nonblocking(&mut socket, b"line\n", |_| true).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(socket.taken.len(), 0);
    }

    #[test]
    fn stall_after_a_partial_write_is_timed_out_not_a_silent_half_line() {
        let mut socket = FakeSocket {
            room: vec![4, 0],
            taken: Vec::new(),
        };
        let error = write_all_nonblocking(&mut socket, b"abcdefgh\n", |_| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(socket.taken, b"abcd");
    }

    #[test]
    fn kill_pid_refuses_pid_zero_before_any_syscall() {
        let err = ChildPipe::kill_pid(0).expect_err("pid 0 must not reach kill(2)");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    /// `spawn` makes the child lead its own process group, which is what lets `kill` reach the
    /// helpers it started. The child is unreaped here, so its `/proc` entry is still readable.
    #[test]
    fn spawned_child_leads_its_own_process_group() {
        let mut pipe = ChildPipe::spawn(&mut sh("sleep 5")).expect("spawn");
        let pid = pipe.pid();
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read stat");
        // After the parenthesised command name the fields are: state, parent pid, process group.
        let after_name = stat.rsplit_once(')').expect("stat names the command").1;
        let pgrp: u32 = after_name
            .split_whitespace()
            .nth(2)
            .and_then(|field| field.parse().ok())
            .expect("process group field");
        assert_eq!(pgrp, pid, "the child must lead its own process group");
        pipe.kill().expect("kill");
        let _ = pipe.wait();
    }

    /// Accepts one connection, reads the two framing lines, echoes them back, then closes.
    fn serve_echo_once(listener: UnixListener) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut lines = Vec::new();
            for _ in 0..2 {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read");
                lines.push(line);
            }
            let mut writer = stream;
            let reply: String = lines.iter().map(|l| format!("got {l}")).collect();
            writer.write_all(reply.as_bytes()).expect("reply");
            lines
        })
    }

    #[test]
    fn socket_round_trip_reports_no_pid_and_a_synthetic_wait() {
        let dir = TempDir::new("round-trip");
        let listener = UnixListener::bind(dir.socket()).expect("bind");
        let server = serve_echo_once(listener);
        let mut pipe =
            ChildPipe::connect_unix(&dir.socket(), Duration::from_secs(2)).expect("connect");
        assert_eq!(pipe.pid(), 0, "socket transport has no pid");
        pipe.write_line("alice").expect("write user");
        pipe.write_line("cookie-1").expect("write cookie");
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0u8; 64];
        loop {
            match pipe.read_some(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "socket reply timed out");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("read: {e}"),
            }
        }
        assert_eq!(String::from_utf8_lossy(&out), "got alice\ngot cookie-1\n");
        assert_eq!(
            server.join().expect("server"),
            vec!["alice\n".to_owned(), "cookie-1\n".to_owned()]
        );
        assert!(pipe.wait().expect("synthetic wait").success());
        assert_eq!(
            pipe.wait().expect_err("reaped once").kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn socket_kill_handle_shuts_the_socket_and_read_reports_end_of_file() {
        let dir = TempDir::new("kill");
        let listener = UnixListener::bind(dir.socket()).expect("bind");
        let holder = thread::spawn(move || {
            // Hold the accepted connection open until the client shuts it down.
            let (_stream, _) = listener.accept().expect("accept");
            thread::sleep(Duration::from_secs(2));
        });
        let mut pipe =
            ChildPipe::connect_unix(&dir.socket(), Duration::from_secs(2)).expect("connect");
        let handle = pipe.kill_handle().expect("handle");
        handle.kill().expect("shutdown");
        let mut buf = [0u8; 8];
        assert_eq!(pipe.read_some(&mut buf).expect("eof"), 0);
        assert_eq!(
            pipe.write_line("late").expect_err("closed").kind(),
            io::ErrorKind::BrokenPipe
        );
        drop(pipe);
        holder.join().expect("holder");
    }

    #[test]
    fn connect_to_missing_socket_fails_at_once() {
        let dir = TempDir::new("missing");
        let started = Instant::now();
        let err = ChildPipe::connect_unix(&dir.socket(), Duration::from_secs(2))
            .err()
            .expect("nothing listens");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// A full listen backlog must not hold the caller: the refused attempt returns at once, and the
    /// retries report `TimedOut` only after the deadline has passed.
    #[test]
    fn full_backlog_returns_to_the_caller_and_times_out_at_the_deadline() {
        let dir = TempDir::new("backlog");
        // The listener never accepts. A zero backlog makes the second connect refused on any kernel,
        // where the std default (128) was not filled within the loop bound on newer kernels.
        let listener = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .expect("socket");
        let addr = SocketAddrUnix::new(dir.socket()).expect("addr");
        rustix::net::bind(&listener, &addr).expect("bind");
        rustix::net::listen(&listener, 0).expect("listen");
        let deadline = Duration::from_millis(300);
        let mut held = Vec::new();
        let (mut connect, begun, returned_after) = loop {
            let begun = Instant::now();
            let connect = ChildPipe::begin_connect_unix(&dir.socket(), deadline).expect("begin");
            let returned_after = begun.elapsed();
            match connect {
                Connect::Connected(pipe) => held.push(pipe),
                refused @ Connect::Backlogged(_) => break (refused, begun, returned_after),
            }
            assert!(held.len() < 4096, "backlog never filled");
        };
        assert!(
            returned_after < Duration::from_millis(100),
            "a refused connect must return at once, took {returned_after:?}"
        );

        let error = loop {
            match connect {
                Connect::Connected(_) => panic!("a full backlog must not connect"),
                Connect::Backlogged(waiting) => {
                    thread::sleep(waiting.delay());
                    match waiting.retry() {
                        Ok(next) => connect = next,
                        Err(error) => break error,
                    }
                }
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            begun.elapsed() >= deadline,
            "timed out before the deadline: {:?}",
            begun.elapsed()
        );
        drop(held);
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
