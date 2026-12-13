//! PTY ownership: master/slave pair (rustix, safe API), child spawn on the slave, a writer thread so key input never
//! blocks the UI, and TIOCSWINSZ on resize. The child acquires the slave as its controlling terminal through
//! util-linux `setsid -c`, so Ctrl+C and job control work without raw FFI in this crate.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Chunks the UI may queue ahead of the child's reads. Past this, input coalesces into a byte backlog instead of
/// growing an unbounded channel or blocking the UI thread.
const WRITE_QUEUE_CHUNKS: usize = 256;

/// Grace period for a hung-up child to flush its own state before the hard kill. An interactive
/// shell writes `$HISTFILE` from its SIGHUP handler; the wait is the same one Terminator uses
/// (`.vendor/terminator-master/terminatorlib/terminal.py`, `_wait_for_shell_exit`).
const HANGUP_GRACE: Duration = Duration::from_millis(250);
/// Sampling interval for the pre-pidfd fallback only. Kernels with `pidfd_open` (Linux 5.3+)
/// block in `poll` on the child's pidfd instead, so a close costs one wait, not a wake every
/// few milliseconds.
const HANGUP_POLL: Duration = Duration::from_millis(5);

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

/// Terminal size in cells plus the pixel size reported to the child (TIOCSWINSZ).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}

/// UI-side handle to the child's input queue. [`WriteQueue::push`] never blocks: when the bounded channel is full,
/// bytes append to `backlog`, and the writer thread drains that backlog only after the channel is empty, so the
/// coalesced bytes never overtake queued ones.
struct WriteQueue {
    tx: SyncSender<Vec<u8>>,
    backlog: Arc<Mutex<Vec<u8>>>,
}

/// Writer-thread side of [`WriteQueue`].
struct WriteDrain {
    rx: Receiver<Vec<u8>>,
    backlog: Arc<Mutex<Vec<u8>>>,
}

fn lock_backlog(backlog: &Mutex<Vec<u8>>) -> MutexGuard<'_, Vec<u8>> {
    backlog.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WriteQueue {
    fn new(capacity: usize) -> (Self, WriteDrain) {
        let (tx, rx) = mpsc::sync_channel(capacity);
        let backlog = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                tx,
                backlog: Arc::clone(&backlog),
            },
            WriteDrain { rx, backlog },
        )
    }

    fn push(&self, bytes: Vec<u8>) -> io::Result<()> {
        // Held across the non-blocking send so the writer's backlog take and this check cannot interleave.
        let mut backlog = lock_backlog(&self.backlog);
        if !backlog.is_empty() {
            backlog.extend_from_slice(&bytes);
            return Ok(());
        }
        match self.tx.try_send(bytes) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(bytes)) => {
                backlog.extend_from_slice(&bytes);
                Ok(())
            }
            Err(TrySendError::Disconnected(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "terminal writer stopped",
            )),
        }
    }
}

impl WriteDrain {
    /// Writes queued input in arrival order until the UI side hangs up.
    fn run(self, sink: &mut impl Write) {
        loop {
            let bytes = match self.rx.try_recv() {
                Ok(bytes) => bytes,
                Err(TryRecvError::Empty) => {
                    if !self.flush_backlog(sink) {
                        return;
                    }
                    match self.rx.recv() {
                        Ok(bytes) => bytes,
                        Err(_) => return,
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.flush_backlog(sink);
                    return;
                }
            };
            if write_chunk(sink, &bytes).is_err() {
                return;
            }
        }
    }

    /// Writes and clears the coalesced backlog. Only called once the channel is empty, which keeps the order.
    fn flush_backlog(&self, sink: &mut impl Write) -> bool {
        let pending = std::mem::take(&mut *lock_backlog(&self.backlog));
        pending.is_empty() || write_chunk(sink, &pending).is_ok()
    }
}

/// Blocking write by design: this runs only on the detached writer thread.
/// A stopped child with a full PTY buffer can stall it, but teardown kills
/// the child (closing the slave), which errors the write and ends the thread;
/// the writer never blocks the UI or teardown threads. Making the master
/// nonblocking instead would share O_NONBLOCK across the reader clone
/// (same open file description), so it is deliberately not done here.
fn write_chunk(sink: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    sink.write_all(bytes)?;
    sink.flush()
}

/// Clones the master read side and starts the writer thread. Split out so [`PtyProcess::spawn`]
/// can clean up the already-spawned child when fd or thread limits make it fail.
fn start_writer(master: &File) -> io::Result<(File, WriteQueue)> {
    let reader = master.try_clone()?;
    let mut writable = master.try_clone()?;
    let (writer, drain) = WriteQueue::new(WRITE_QUEUE_CHUNKS);
    std::thread::Builder::new()
        .name("flamewm-terminal-write".into())
        .spawn(move || drain.run(&mut writable))?;
    Ok((reader, writer))
}

pub struct PtyProcess {
    /// `None` once the child has been handed to a teardown thread by [`PtyProcess::kill`] or `Drop`.
    child: Option<Child>,
    pid: u32,
    /// `None` once the teardown thread owns it: moving the real fd (not a clone that can fail
    /// under fd pressure) keeps the terminal alive until the child has exited.
    master: Option<File>,
    writer: WriteQueue,
    reader: Option<File>,
    tty_dev: Option<u64>,
}

/// What to run inside the terminal. `-e CMD...` supplies `program`/`args`; otherwise `$SHELL` runs with no args.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}

impl Launch {
    /// The user's shell (`$SHELL`, else `/bin/sh`), started in `cwd`.
    #[must_use]
    pub fn shell(cwd: Option<std::path::PathBuf>) -> Self {
        let program = std::env::var("SHELL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "/bin/sh".into());
        // Interactive line editing, history, and completion belong to the selected shell.
        // Explicit `-i` also covers users who launch the terminal from a noninteractive session.
        let args = vec!["-i".into()];
        Self { program, args, cwd }
    }
}

impl PtyProcess {
    /// Opens a PTY pair, sizes it, and starts `launch` on the slave with a controlling terminal when `setsid` exists.
    pub fn spawn(launch: &Launch, size: PtySize) -> io::Result<Self> {
        // Close-on-exec: a child holding the master never sees the terminal hang up, so closing the window would
        // leave the shell and everything it started running.
        let master: OwnedFd =
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        let slave_name = ptsname(&master, Vec::new())?;
        let slave_path = Path::new(std::ffi::OsStr::new(
            slave_name
                .to_str()
                .map_err(|error| io::Error::other(error.to_string()))?,
        ));
        tcsetwinsize(&master, winsize(size))?;
        let master = File::from(master);
        // NOCTTY: a terminal started as a session leader (setsid launchers) would otherwise take the slave as its
        // own controlling terminal and get SIGHUP when the shell's session claims it.
        let slave = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(rustix::fs::OFlags::NOCTTY.bits() as i32)
            .open(slave_path)?;
        let tty_dev = Some(slave.metadata()?.dev());
        let mut child = spawn_child(launch, &slave)?;
        let pid = child.id();
        drop(slave);
        // Everything after the spawn can still fail (fd or thread limits). The child already
        // owns the slave, so a bare `?` here would leave it running with no writer and
        // unreaped: kill and reap it before reporting the failure.
        let (reader, writer) = match start_writer(&master) {
            Ok(setup) => setup,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok(Self {
            child: Some(child),
            pid,
            master: Some(master),
            writer,
            reader: Some(reader),
            tty_dev,
        })
    }

    /// Line-discipline flags the prompt check needs, from one ioctl: `(canonical, echoing)`. Shell line editors clear
    /// ICANON while they read keys at the prompt, so a set flag means a program reads cooked lines (sudo, cat, a REPL);
    /// a password prompt clears echo too, so both flags are needed. Errors count as the cooked default.
    ///
    /// Costs a syscall, so the session caches the pair and refreshes it per output batch and per key press, never per
    /// frame.
    #[must_use]
    pub fn line_modes(&self) -> (bool, bool) {
        self.master.as_ref().map_or((true, true), |master| {
            rustix::termios::tcgetattr(master).map_or((true, true), |attrs| {
                (
                    attrs
                        .local_modes
                        .contains(rustix::termios::LocalModes::ICANON),
                    attrs
                        .local_modes
                        .contains(rustix::termios::LocalModes::ECHO),
                )
            })
        })
    }

    /// The master read side, owned by the reader thread. Returns `None` after the first call.
    pub fn take_reader(&mut self) -> Option<File> {
        self.reader.take()
    }

    #[must_use]
    pub fn tty_dev(&self) -> Option<u64> {
        self.tty_dev
    }

    /// Queues bytes for the child. Never blocks the UI thread: the writer thread performs the blocking write, and
    /// when its bounded queue is full the bytes coalesce into a backlog rather than being dropped.
    pub fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.writer.push(bytes)
    }

    pub fn resize(&self, size: PtySize) -> io::Result<()> {
        let master = self.master()?;
        tcsetwinsize(master, winsize(size)).map_err(io::Error::from)
    }

    /// The kernel's window size for this terminal, which is what the child sees.
    pub fn winsize(&self) -> io::Result<PtySize> {
        let size = rustix::termios::tcgetwinsize(self.master()?)?;
        Ok(PtySize {
            cols: size.ws_col,
            rows: size.ws_row,
            pixel_width: size.ws_xpixel,
            pixel_height: size.ws_ypixel,
        })
    }

    /// The master fd while this process still owns it; the teardown thread takes it on close.
    fn master(&self) -> io::Result<&File> {
        self.master.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "pty master handed to teardown")
        })
    }

    /// Ends the child: SIGHUP first so a shell can flush its state, SIGKILL only when it stays.
    ///
    /// Closing the master alone also hangs the session up, but the kernel delivers that SIGHUP
    /// as a burst and bash 5.2+ aborts a history flush that a second terminating signal
    /// interrupts, which loses `$HISTFILE` on every window close. Sending the hangup explicitly
    /// and waiting for the child to exit before the master closes keeps one signal the shell can
    /// finish on (Terminator's `_wait_for_shell_exit` documents the same mechanism). The child is
    /// always reaped, so no zombie survives inside a still-running terminal.
    ///
    /// Never blocks the caller: the wait runs on a detached teardown thread (see [`PtyProcess::retire`]).
    pub fn kill(&mut self) {
        self.retire();
    }

    #[must_use]
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Moves the child into a detached teardown thread, which hangs it up, waits out the grace, kills
    /// it if it stays, and reaps it. The thread also owns the master, so it does not hang up before
    /// the child has exited. The UI thread (tab and pane close, `Drop`) never waits
    /// on a child: a child stuck in uninterruptible I/O (a package installer) used to freeze the
    /// whole window manager on the final unbounded `wait`.
    fn retire(&mut self) {
        let Some(child) = self.child.take() else {
            return;
        };
        // Stop the writer first: clear coalesced backlog and drop its sender
        // (and the fresh replacement's receiver) so no input is written to
        // the master once the hangup sequence begins.
        lock_backlog(&self.writer.backlog).clear();
        let (fresh_writer, _fresh_drain) = WriteQueue::new(WRITE_QUEUE_CHUNKS);
        self.writer = fresh_writer;
        // The teardown thread must hold a master fd until the child exits: closing the last
        // one delivers the SIGHUP burst this path exists to avoid. Move the real fd instead
        // of a clone that can fail under fd pressure. Both sit behind an `Arc<Mutex<_>>` so a
        // failed spawn hands them back instead of dropping them with the closure.
        let keep_master = Arc::new(Mutex::new(self.master.take()));
        let child = Arc::new(Mutex::new(Some(child)));
        let thread_child = Arc::clone(&child);
        let thread_master = Arc::clone(&keep_master);
        // `Builder::spawn` reports OS thread failure as `Err` rather than panicking (unlike
        // `thread::spawn`), so `retire` stays safe inside `Drop` during unwind.
        let spawned = std::thread::Builder::new()
            .name("flamewm-terminal-hangup".into())
            .spawn(move || {
                let _keep_master = thread_master
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                let taken = thread_child
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(mut child) = taken {
                    let _ = hangup_then_reap_with_master(&mut child, _keep_master.as_ref());
                }
            });
        if spawned.is_err() {
            // No thread could be started: recover the child and master, kill the child so it
            // cannot keep running without a terminal, then reap it inline within the usual
            // grace. Bounded, so a child stuck in uninterruptible I/O cannot freeze `Drop`;
            // only then is it dropped unreaped, as a zombie until this process exits.
            let _keep_master = keep_master
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let taken = child.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(mut child) = taken {
                let _ = child.kill();
                let _reaped = sample_until_exit(&mut child, HANGUP_GRACE);
            }
        }
    }
}

impl Drop for PtyProcess {
    fn drop(&mut self) {
        // Always go through the hangup path: it reaps a child that already exited as well, so no
        // zombie is left behind when a tab closes while the terminal keeps running. Non-blocking.
        self.retire();
    }
}

/// Hangs `child` up, waits up to `HANGUP_GRACE` for it to exit, then kills and reaps it. Sends no
/// signal to a child that already exited; the final `wait` reaps it either way.
fn hangup_then_reap(child: &mut Child) -> io::Result<std::process::ExitStatus> {
    hangup_then_reap_with_master(child, None)
}

fn hangup_then_reap_with_master(
    child: &mut Child,
    master: Option<&File>,
) -> io::Result<std::process::ExitStatus> {
    if let Ok(None) = child.try_wait() {
        let pid = rustix::process::Pid::from_child(&*child);
        // Snapshot group leadership now, while the child is verified alive.
        // Re-querying after the grace wait would miss the leader's group when
        // the leader exits during or just after that wait: `getpgid(pid)`
        // then fails even though the group survives its leader, and the
        // `fg == pid` skip below never signalled it. Direct spawns (no
        // `setsid`) snapshot false: they share this process's group, so
        // `killpg(pid)` must never be attempted for them.
        let leads_group = rustix::process::getpgid(Some(pid))
            .is_ok_and(|pgid| pgid.as_raw_nonzero() == pid.as_raw_nonzero());
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::HUP);
        // A shell may handle HUP without exiting while its foreground pipeline
        // keeps the slave open. Hang up that distinct foreground group too.
        if let Some(master) = master {
            if let Ok(fg) = rustix::termios::tcgetpgrp(master) {
                let own_group = rustix::process::getpgrp().as_raw_nonzero();
                if fg.as_raw_nonzero().is_some()
                    && fg.as_raw_nonzero() != pid.as_raw_nonzero()
                    && own_group != fg.as_raw_nonzero()
                {
                    let _ = rustix::process::kill_process_group(fg, rustix::process::Signal::HUP);
                }
            }
        }
        // Block on the child's pidfd with the grace as the poll timeout: one syscall wait
        // instead of a wake every `HANGUP_POLL`, and none at all once it exits. Kernels before
        // `pidfd_open` (Linux 5.3) fall back to sampling.
        let exited = wait_for_exit(pid, HANGUP_GRACE)
            .unwrap_or_else(|| sample_until_exit(child, HANGUP_GRACE));
        // A child that ignored the hangup (a foreground program with its own handler, or a
        // stopped job) must still be gone before the master closes. The session
        // leader's process group goes first: job-control shells put background
        // jobs in groups under the leader, and killing only the leader would
        // orphan them with the slave still open.
        if !exited {
            // Foreground job first: job-control shells put the foreground
            // pipeline in its own group (not the leader's), so the leader
            // group kill below would miss it.
            if let Some(master) = master {
                if let Ok(fg) = rustix::termios::tcgetpgrp(master) {
                    // Never signal our own group: without `setsid` the shell
                    // shares it, and killpg would hit FlameWM itself. The
                    // direct-spawn slave is never acquired as a controlling
                    // terminal, so its foreground group is unset: pinned
                    // rustix maps that 0 to an error above, and the nonzero
                    // check keeps a 0 from ever reaching killpg, where it
                    // would mean the caller's own group.
                    let own_group = rustix::process::getpgrp().as_raw_nonzero();
                    // Identity re-check at kill time (see `stat_group_identity`):
                    // the fresh `tcgetpgrp` above narrows reuse of this pgid
                    // to the microseconds before `killpg`, and this pins the
                    // group to our child's session. Failing closed only
                    // leaves the master-close hangup to reach survivors.
                    if fg.as_raw_nonzero().is_some()
                        && fg.as_raw_nonzero() != pid.as_raw_nonzero()
                        && own_group != fg.as_raw_nonzero()
                        && fg_in_child_session(fg, pid)
                    {
                        let _ =
                            rustix::process::kill_process_group(fg, rustix::process::Signal::KILL);
                    }
                }
            }
            // Signal the group only when this child led it, per the snapshot
            // taken above while it was alive (pgid == pid after `setsid -c`).
            // The snapshot alone is not reused blindly: between it and here
            // `HANGUP_GRACE` elapsed, and a recycled pgid would need the pid
            // space to wrap in that window. Two facts already bound it --
            // this child is unreaped until the `wait` below (a zombie keeps
            // its pid, so our own leader's number cannot be recycled yet),
            // and the `!exited` gate above means the leader was still alive
            // at grace end -- but the fg group is not our child and is not
            // zombie-pinned, so re-verify identity at kill time instead of
            // trusting either snapshot. `stat_leader_is_our_child` requires
            // ppid == us, pgrp == pid and session == pid from
            // `/proc/<pid>/stat`; a live leader matches, a just-exited
            // zombie (unreaped) still matches, and a recycled pid (another
            // parent, session or group) fails closed. Failing closed only
            // skips the group kill: `child.kill()` and the master close
            // (which hangs up the foreground group) still run.
            if leads_group && stat_leader_is_our_child(pid) {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
        }
    }
    child.wait()
}

/// `(ppid, pgrp, session)` from `/proc/<pid>/stat` fields 4-6. The comm in parentheses may
/// contain `)` or a newline, so fields are read after the last `)` (as in
/// `session::stat_is_pty_child`); a truncated line yields `None`, failing closed.
fn stat_group_fields(pid: rustix::process::Pid) -> Option<(u32, u32, u32)> {
    let raw = pid.as_raw_nonzero()?.get();
    let stat = std::fs::read_to_string(format!("/proc/{raw}/stat")).ok()?;
    parse_stat_group_fields(&stat)
}

fn parse_stat_group_fields(stat: &str) -> Option<(u32, u32, u32)> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse().ok()?;
    let pgrp = fields.next()?.parse().ok()?;
    let session = fields.next()?.parse().ok()?;
    Some((ppid, pgrp, session))
}

/// Whether `pid` is still provably our direct child leading its own session: ppid is us,
/// pgrp and session are both `pid`. The `setsid -c` child (and the direct fallback spawn)
/// is our child in the same process -- `setsid` only forks when already a group leader,
/// which a freshly spawned child sharing our group is not -- so a recycled pid fails the
/// ppid check, and an unrelated group leader fails pgrp/session. An unreaped zombie still
/// matches (the kernel keeps its stat until `wait`), which is exactly the grace-end gap.
fn stat_leader_is_our_child(pid: rustix::process::Pid) -> bool {
    let Some(raw) = pid.as_raw_nonzero().map(|pid| pid.get()) else {
        return false;
    };
    stat_group_fields(pid).is_some_and(|(ppid, pgrp, session)| {
        ppid == std::process::id() && pgrp == raw && session == raw
    })
}

/// Whether process group `fg` still belongs to the session led by `leader`: the group's
/// `/proc/<fg>/stat` shows pgrp `fg` under session `leader`. The fg leader is a job of the
/// shell, not our child, so there is no ppid pin; session + pgrp plus the fresh
/// `tcgetpgrp` reading bound a recycled pgid to a process that is both in our child's
/// session and leading a group with the recycled number, within microseconds.
fn fg_in_child_session(fg: rustix::process::Pid, leader: rustix::process::Pid) -> bool {
    let (Some(fg_raw), Some(leader_raw)) = (
        fg.as_raw_nonzero().map(|pid| pid.get()),
        leader.as_raw_nonzero().map(|pid| pid.get()),
    ) else {
        return false;
    };
    stat_group_fields(fg).is_some_and(|(_, pgrp, session)| pgrp == fg_raw && session == leader_raw)
}

#[cfg(test)]
mod stat_group_tests {
    use super::parse_stat_group_fields;

    #[test]
    fn parses_ppid_pgrp_session_after_comm_with_paren() {
        // comm containing `)` must not shift the fields after the last `)`.
        let stat = "42 (weird ) comm) S 40 42 42 34816 0 0";
        assert_eq!(parse_stat_group_fields(stat), Some((40, 42, 42)));
        assert_eq!(parse_stat_group_fields("42 (no-close S 40 42 42"), None);
        assert_eq!(parse_stat_group_fields("42 (x) S 40"), None);
        assert_eq!(parse_stat_group_fields("42 (x) S x 42 42"), None);
    }
}

/// Waits up to `grace` for `pid` to exit, blocking in `poll` on its pidfd. `None` when pidfds are
/// unavailable, so the caller can fall back to sampling.
fn wait_for_exit(pid: rustix::process::Pid, grace: Duration) -> Option<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let pidfd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()?;
    let deadline = Instant::now() + grace;
    let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
    loop {
        // A signal (SIGCHLD, SIGWINCH) returns EINTR; re-arming the full grace would let a
        // signal storm extend the hangup wait without bound. Poll only what is left.
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec {
            tv_sec: remaining.as_secs() as _,
            tv_nsec: remaining.subsec_nanos().into(),
        };
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Some(false),
            Ok(_) => return Some(true),
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return None,
        }
    }
}

/// Pre-pidfd fallback: samples the child until it exits or `grace` elapses.
fn sample_until_exit(child: &mut Child, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => std::thread::sleep(HANGUP_POLL),
            // An unreapable child is best left to the final `wait`.
            Err(_) => return true,
        }
    }
    false
}

#[cfg(test)]
mod write_queue_tests {
    use super::WriteQueue;

    #[test]
    fn full_queue_coalesces_without_reordering() {
        let (queue, drain) = WriteQueue::new(2);
        for chunk in [b"a", b"b", b"c", b"d", b"e"] {
            queue.push(chunk.to_vec()).unwrap();
        }
        drop(queue);
        let mut sink = Vec::new();
        drain.run(&mut sink);
        assert_eq!(sink, b"abcde");
    }

    #[test]
    fn queue_never_blocks_when_full() {
        let (queue, _drain) = WriteQueue::new(1);
        // With no reader running, every push past the first must return at once.
        for _ in 0..1000 {
            queue.push(vec![b'x'; 16]).unwrap();
        }
    }
}

fn winsize(size: PtySize) -> Winsize {
    Winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: size.pixel_width,
        ws_ypixel: size.pixel_height,
    }
}

fn spawn_child(launch: &Launch, slave: &File) -> io::Result<Child> {
    let env = |command: &mut Command| {
        command
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "FlameWM");
        if let Some(cwd) = &launch.cwd {
            command.current_dir(cwd);
        }
    };
    let stdio = |command: &mut Command| -> io::Result<()> {
        command
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave.try_clone()?));
        Ok(())
    };
    let reset = default_signals_prefix();
    // `setsid -c` makes the slave the controlling terminal; without util-linux the shell still runs, without job control.
    let mut wrapped = Command::new("setsid");
    wrapped
        .arg("-c")
        .args(reset)
        .arg(&launch.program)
        .args(&launch.args);
    env(&mut wrapped);
    stdio(&mut wrapped)?;
    match wrapped.spawn() {
        Ok(child) => Ok(child),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut direct = match reset.split_first() {
                Some((program, args)) => {
                    let mut command = Command::new(program);
                    command.args(args).arg(&launch.program);
                    command
                }
                None => Command::new(&launch.program),
            };
            direct.args(&launch.args);
            env(&mut direct);
            stdio(&mut direct)?;
            direct.spawn()
        }
        Err(error) => Err(error),
    }
}

/// `env --default-signal` (coreutils 8.31+) when available. Ignored signal dispositions survive exec, so a terminal
/// started by a launcher that ignores SIGINT and SIGQUIT (any background job of a non-interactive shell does) would
/// hand that to the shell, where no trap can undo it: Ctrl+C and Ctrl+\ would reach the line discipline and do
/// nothing. Every signal starts at its default in the child instead, as in other terminal emulators.
fn default_signals_prefix() -> &'static [&'static str] {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let supported = *SUPPORTED.get_or_init(|| {
        Command::new("env")
            .args(["--default-signal", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    if supported {
        &["env", "--default-signal"]
    } else {
        &[]
    }
}

/// Reads one chunk; `Ok(0)` means the child closed the terminal. A signal that interrupts the
/// read is retried, and the kernel's EIO close signal is reported as `Ok(0)`, so callers have
/// one close condition instead of two.
pub fn read_chunk(reader: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                return Ok(0);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn size() -> PtySize {
        PtySize {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        }
    }

    #[test]
    fn echo_runs_on_a_pty_and_output_is_readable() {
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo hi".into()],
            cwd: None,
        };
        let mut process = PtyProcess::spawn(&launch, size()).expect("spawn echo on pty");
        let mut reader = process.take_reader().expect("reader");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        let mut buffer = [0_u8; 256];
        while Instant::now() < deadline && !String::from_utf8_lossy(&output).contains("hi") {
            match read_chunk(&mut reader, &mut buffer) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
                Err(_) => break,
            }
        }
        assert!(
            String::from_utf8_lossy(&output).contains("hi"),
            "pty output: {output:?}"
        );
    }

    #[test]
    fn the_child_does_not_inherit_the_master() {
        let script = "for fd in /proc/$$/fd/*; do readlink \"$fd\"; done; echo done";
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: None,
        };
        let mut process = PtyProcess::spawn(&launch, size()).expect("spawn fd listing on pty");
        let mut reader = process.take_reader().expect("reader");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        let mut buffer = [0_u8; 1024];
        while Instant::now() < deadline && !String::from_utf8_lossy(&output).contains("done") {
            match read_chunk(&mut reader, &mut buffer) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
                Err(_) => break,
            }
        }
        let listing = String::from_utf8_lossy(&output);
        assert!(listing.contains("done"), "fd listing: {listing}");
        assert!(
            !listing.contains("ptmx"),
            "child holds the pty master: {listing}"
        );
    }

    /// Re-runs the inner test in a process that ignores SIGINT and SIGQUIT, as a terminal started in the background
    /// by a shell script is.
    #[test]
    fn ctrl_c_interrupts_the_child_of_a_terminal_launched_ignoring_sigint() {
        let exe = std::env::current_exe().expect("test binary path");
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                "trap '' INT QUIT; exec \"$0\" --exact --ignored --test-threads=1 \
                 pty::tests::ctrl_c_interrupts_the_foreground_child",
            ])
            .arg(exe)
            .stdout(Stdio::null())
            .status()
            .expect("run the inner test");
        assert!(status.success(), "Ctrl+C did not interrupt the child");
    }

    #[test]
    #[ignore = "run by ctrl_c_interrupts_the_child_of_a_terminal_launched_ignoring_sigint"]
    fn ctrl_c_interrupts_the_foreground_child() {
        use std::os::unix::process::ExitStatusExt;
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "echo ready; exec sleep 30".into()],
            cwd: None,
        };
        let mut process = PtyProcess::spawn(&launch, size()).expect("spawn sleep on pty");
        let mut reader = process.take_reader().expect("reader");
        let mut output = Vec::new();
        let mut buffer = [0_u8; 256];
        while !String::from_utf8_lossy(&output).contains("ready") {
            match read_chunk(&mut reader, &mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
            }
        }
        assert!(String::from_utf8_lossy(&output).contains("ready"));
        std::thread::sleep(Duration::from_millis(200));
        process.write(vec![0x03]).expect("queue Ctrl+C");
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = process
                .child
                .as_mut()
                .expect("child still owned")
                .try_wait()
                .expect("child status")
            {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            status.and_then(|status| status.signal()),
            Some(2),
            "the foreground child ends on SIGINT"
        );
    }

    #[test]
    fn launch_shell_defaults_to_env_or_sh() {
        let launch = Launch::shell(None);
        assert_ne!(launch.program, "");
        assert_eq!(launch.args, vec!["-i"]);
    }

    #[test]
    fn closing_hangs_up_a_shell_that_saves_state_and_still_reclaims_one_that_does_not() {
        use std::os::unix::process::ExitStatusExt;
        // A polite shell saves its file in the SIGHUP trap and exits cleanly.
        let marker = std::env::temp_dir().join(format!("flamewm-pty-hup-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let mut polite = Command::new("/bin/sh")
            .args([
                "-c",
                "trap 'echo saved > \"$0\"; exit 0' HUP; while :; do sleep 0.05; done",
            ])
            .arg(&marker)
            .spawn()
            .expect("spawn polite shell");
        std::thread::sleep(Duration::from_millis(50));
        let status = hangup_then_reap(&mut polite).expect("reap the polite shell");
        assert!(status.success(), "the polite shell exits from its HUP trap");
        assert_eq!(
            std::fs::read_to_string(&marker)
                .expect("state written on hangup")
                .trim(),
            "saved"
        );
        let _ = std::fs::remove_file(&marker);
        // A child that ignores the hangup is still gone before the master closes.
        let mut stubborn = Command::new("/bin/sh")
            .args(["-c", "trap '' HUP; while :; do sleep 0.05; done"])
            .spawn()
            .expect("spawn stubborn shell");
        std::thread::sleep(Duration::from_millis(50));
        let status = hangup_then_reap(&mut stubborn).expect("reap the stubborn shell");
        assert_eq!(
            status.signal(),
            Some(9),
            "a hung-up child is killed after the grace"
        );
    }

    /// Closing a tab must not wait for a child that ignores SIGHUP: the grace and the kill run on
    /// the teardown thread, and the child is still reaped afterwards.
    #[test]
    fn closing_a_terminal_whose_child_ignores_hangup_does_not_block_the_caller() {
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "trap '' HUP; echo ready; while :; do sleep 0.05; done".into(),
            ],
            cwd: None,
        };
        let mut process = PtyProcess::spawn(&launch, size()).expect("spawn stubborn pty child");
        let mut reader = process.take_reader().expect("reader");
        let mut output = Vec::new();
        let mut buffer = [0_u8; 256];
        while !String::from_utf8_lossy(&output).contains("ready") {
            match read_chunk(&mut reader, &mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
            }
        }
        let pid = process.id();
        let started = Instant::now();
        process.kill();
        drop(process);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "kill blocked the caller for {:?}",
            started.elapsed()
        );
        let proc_entry = std::path::PathBuf::from(format!("/proc/{pid}"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while proc_entry.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !proc_entry.exists(),
            "the teardown thread did not reap pid {pid}"
        );
    }
}
