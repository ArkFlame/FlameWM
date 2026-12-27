//! One tab: a PTY process, its VT parser and its screen. One reader thread per PTY forwards output to the UI loop and
//! wakes it through a socket pair, the same pattern flamewm-explorer uses for its workers. That same thread also owns
//! the frame pacing, so a tab is one thread and one wake source instead of a reader plus a pacer.
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::parser::Parser;
use crate::pty::{Launch, LineModes, PtyProcess, PtySize};
use crate::screen::{Screen, ScrollbackBudget};

/// What the reader threads report to the UI loop.
#[derive(Debug, PartialEq, Eq)]
pub enum SessionEvent {
    Output {
        id: u64,
        bytes: Vec<u8>,
    },
    Exited {
        id: u64,
    },
    /// One requested glide frame. Wakes the UI loop without touching a pane.
    Tick,
}

pub struct Session {
    pub id: u64,
    pub pty: PtyProcess,
    parser: Parser,
    pub screen: Screen,
    /// Cached line-discipline state, refreshed per output batch and per key press. The prompt
    /// check reads this instead of issuing an ioctl, so an idle repaint costs no syscall.
    modes: LineModes,
    /// Output buffers the UI has finished parsing, so the reader reuses an allocation instead of making one per event.
    recycle: Sender<Vec<u8>>,
    /// Output bytes sent to the UI and not yet parsed. The reader pauses while this is at the cap, so a
    /// flood the UI cannot keep up with fills the PTY (and blocks the child) instead of this process's memory.
    queued: Arc<AtomicUsize>,
}

/// Tokens after `state` (stat fields 4..) of a `/proc/<pid>/stat` line. Shared
/// by every parser in this crate so comm-parenthesis handling and strict
/// parsing of each consumed token cannot diverge between callers: the last
/// `)` delimits comm, and a missing delimiter or state token yields `None`.
/// How many trailing tokens a caller must consume deliberately differs (see
/// `stat_ppid` versus `stat_is_pty_child`): each requires exactly the fields
/// it consumes as identity or ancestry evidence.
fn stat_fields_after_state(stat: &str) -> Option<impl Iterator<Item = &str> + '_> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    fields.next()?;
    Some(fields)
}

/// `(ppid, pgrp, session)` (stat fields 4-6), each a strict `u32` parse:
/// a truncated token or an overflowing field (e.g. pid `0` parses, values
/// above `u32::MAX` do not) yields `None`, failing closed.
pub(crate) fn stat_ppid_pgrp_session(stat: &str) -> Option<(u32, u32, u32)> {
    let mut fields = stat_fields_after_state(stat)?;
    Some((
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    ))
}

/// Whether `/proc/<pid>/stat` (`pid (comm) state ppid pgrp session ...`) still
/// describes our PTY child: either it is our direct child, or it is the
/// session leader `setsid` made it (the `setsid` launcher can fork when it is
/// already a process-group leader, which would reparent the shell away from
/// us while keeping it a session leader with `session == pid`). The forked
/// branch also requires `ppid == 1` or an ancestor of this process: an orphan is
/// reparented to init (the namespace's pid 1) or to the nearest ancestor that set
/// `PR_SET_CHILD_SUBREAPER` (`FlameWM` sets none, but a launching shell may), whereas
/// a reused pid belonging to an unrelated session leader is normally still
/// parented by its own launcher. This narrows, but cannot eliminate, that race: an
/// init- or subreaper-reparented session leader could still reuse the pid.
/// The session branch additionally requires the controlling tty number
/// (stat field 7) to match the slave device captured at spawn when one is
/// known, which narrows reuse to a process holding our old PTY slave. The
/// direct-child check has the same pid-reuse limitation; a pidfd-backed
/// identity would eliminate it.
/// Failing closed only loses cwd inheritance for a new tab (`None`), never
/// the running pane.
///
/// The comm in parentheses may contain `)` or a newline, while the fields after it contain
/// no parenthesis, so the last `)` is the delimiter. Requiring it matters: `rsplit(')')`
/// yields the whole line when it is absent, which could align the pid token as the state.
/// A truncated line or an overflowing field yields `false`, failing closed.
fn stat_is_pty_child(stat: &str, pid: u32, own_pid: u32, tty_dev: Option<u64>) -> bool {
    // Parse ppid, pgrp, session (shared fields 4-6) and tty_nr (field 7)
    // strictly up front: a truncated line or an overflowing field fails
    // closed even on the direct-child branch, matching the doc comment above.
    // Unlike the `stat_ppid` walk over our own live ancestors, where ppid is
    // the only consumed field and a suffix truncated after it cannot weaken
    // that proof, identity also consumes session and tty_nr to distinguish
    // pid reuse, so a suffix truncated after ppid must fail closed here.
    let Some((ppid, _pgrp, session)) = stat_ppid_pgrp_session(stat) else {
        return false;
    };
    let Some(tty) = stat_fields_after_state(stat)
        .and_then(|mut fields| fields.nth(3))
        .and_then(|token| token.parse::<u64>().ok())
    else {
        return false;
    };
    if ppid == own_pid {
        return true;
    }
    if ppid != 1 && !stat_is_own_ancestor(ppid, own_pid) {
        return false;
    }
    session == pid && tty_dev.is_none_or(|dev| tty == dev)
}

/// Field 4 only: ancestry is proven by the ppid chain alone, so a read
/// raced partial after ppid (or with an overflowing pgrp/session) must not
/// reject a live ancestor. The ppid token itself stays a strict `u32` parse
/// via the shared field iterator, and `stat_is_pty_child` keeps the strict
/// triple because session is identity evidence there, not here.
fn stat_ppid(stat: &str) -> Option<u32> {
    stat_fields_after_state(stat)?.next()?.parse().ok()
}

/// Whether `ancestor` is on this process's parent chain, the only possible
/// subreaper targets for an orphan of our `setsid` launcher. `prctl` cannot
/// query another process's subreaper flag, so the bound is generous. The
/// equality check runs before the `ppid <= 1` stop, so ancestor 1 (init) is
/// admitted when some node is parented by it; ancestor 0 is the kernel
/// swapper, never a subreaper target, and is rejected up front instead of
/// matching pid 1's own `ppid`. A process is likewise never its own
/// ancestor, so `ancestor == own_pid` is rejected up front as well; the
/// sole caller already excludes it, but the walk must not depend on that. The
/// walk reads `own_pid`'s stat first only to obtain its `ppid`: iteration one
/// compares that immediate parent against `ancestor`, iteration two compares
/// the grandparent, so the immediate parent is never skipped. Pid 1 itself
/// has no parent chain to walk (its `ppid` is 0), so it is never its own
/// ancestor, matching the strict parent chain for `own_pid > 1` below.
/// `stat_is_pty_child` handles a
/// pid-1 process's children before calling this: `ppid == own_pid` direct
/// children return early, and `ppid == 1` orphans skip the walk entirely.
fn stat_is_own_ancestor(ancestor: u32, own_pid: u32) -> bool {
    if ancestor == 0 || ancestor == own_pid {
        return false;
    }
    if own_pid <= 1 {
        return false;
    }
    let mut pid = own_pid;
    for _ in 0..64 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(ppid) = stat_ppid(&stat) else {
            return false;
        };
        if ppid == ancestor {
            return true;
        }
        if ppid <= 1 {
            return false;
        }
        pid = ppid;
    }
    false
}

impl Session {
    /// Starts `launch` on a new PTY and a reader thread that reports to `events` and pokes `wake`.
    pub fn start(
        id: u64,
        launch: &Launch,
        size: PtySize,
        scrollback: usize,
        budget: &Arc<ScrollbackBudget>,
        events: Sender<SessionEvent>,
        wake: UnixStream,
    ) -> Result<Self, String> {
        let mut pty = PtyProcess::spawn(launch, size)
            .map_err(|error| format!("start {}: {error}", launch.program))?;
        let reader = pty.take_reader().ok_or("pty reader missing")?;
        let notice_wake = wake.try_clone().map_err(|error| error.to_string())?;
        let (recycle, recycled) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let reader_queued = Arc::clone(&queued);
        std::thread::Builder::new()
            .name(format!("flamewm-terminal-read-{id}"))
            .spawn(move || {
                read_loop(
                    id,
                    reader,
                    events,
                    wake,
                    notice_wake,
                    recycled,
                    reader_queued,
                );
            })
            .map_err(|error| error.to_string())?;
        let modes = pty.line_modes();
        Ok(Self {
            id,
            pty,
            parser: Parser::new(),
            screen: Screen::with_budget(size.cols as usize, size.rows as usize, scrollback, budget),
            modes,
            recycle,
            queued,
        })
    }

    /// Cached line-discipline state.
    #[must_use]
    pub fn line_modes(&self) -> LineModes {
        self.modes
    }

    /// Reads the line-discipline flags once; call before a check that must see the child's newest state.
    pub fn refresh_line_modes(&mut self) {
        self.modes = self.pty.line_modes();
    }

    /// Feeds child output through the parser, then writes any replies (cursor reports, DA) back to the child.
    pub fn feed(&mut self, bytes: &[u8]) {
        let _parse = flamewm_profiler::start("terminal.parse");
        self.screen.begin_batch();
        self.parser.advance(bytes, &mut self.screen);
        // A line editor toggles ICANON and ECHO around its prompt, always with output; sampling here keeps the cached
        // prompt check current without paying per frame. A flood batch skips the ioctl: a program emitting tens of KiB
        // at once is not sitting at a prompt, and the next small batch (the prompt echo) samples the pair again.
        if bytes.len() <= PROMPT_SAMPLE_BYTES {
            self.modes = self.pty.line_modes();
        }
        let replies = self.screen.take_replies();
        if !replies.is_empty() {
            let _ = self.pty.write(replies);
        }
    }

    /// Marks `len` output bytes as parsed, letting a reader paused at [`MAX_QUEUED_BYTES`] continue.
    pub fn consumed(&self, len: usize) {
        self.queued.fetch_sub(len, Ordering::Relaxed);
    }

    /// Returns an output buffer the UI finished parsing. The reader reuses it for the next batch, so a flood does not
    /// allocate a fresh batch buffer per event. Oversized buffers are dropped: the cap keeps memory bounded.
    pub fn recycle(&self, mut bytes: Vec<u8>) {
        const KEEP: usize = 2 * BATCH_BYTES;
        if bytes.capacity() <= KEEP {
            bytes.clear();
            // Unbounded channel: `send` only fails after the reader stopped, which is harmless here.
            let _ = self.recycle.send(bytes);
        }
    }

    /// Queues `bytes` for the child. Returns `false` when the chunk was refused: backpressure
    /// (`WouldBlock` past the backlog cap) drops it, a dead child (`BrokenPipe`) ends input. Neither may
    /// panic in the event loop.
    #[allow(clippy::must_use_candidate)] // advisory result: most callers drop a refused chunk
    pub fn write(&self, bytes: Vec<u8>) -> bool {
        self.pty.write(bytes).is_ok()
    }

    /// Resizes the grid and tells the child the new size (TIOCSWINSZ sends SIGWINCH to the foreground group).
    pub fn resize(&mut self, cols: usize, rows: usize, pixel: (u16, u16)) {
        let cols = cols.clamp(1, u16::MAX as usize);
        let rows = rows.clamp(1, u16::MAX as usize);
        self.screen.resize(cols, rows);
        let _ = self.pty.resize(PtySize {
            cols: cols as u16,
            rows: rows as u16,
            pixel_width: pixel.0,
            pixel_height: pixel.1,
        });
    }

    /// Working directory of the child, read from `/proc`; used to start new tabs in the same place.
    #[must_use]
    pub fn working_directory(&self) -> Option<std::path::PathBuf> {
        let pid = self.pty.id();
        // A dead child's pid can be reused by an unrelated process before the
        // pane closes; only trust /proc when it still matches our PTY child (see `stat_is_pty_child`).
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        if !stat_is_pty_child(&stat, pid, std::process::id(), self.pty.tty_dev()) {
            return None;
        }
        // Recheck identity after resolving cwd: the pid can exit and be
        // reused between the first stat read and the cwd lookup.
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat_is_pty_child(&stat, pid, std::process::id(), self.pty.tty_dev()).then_some(cwd)
    }

    /// Working directory and program name of the foreground job (Konsole's `%d` and `%n`): the process group
    /// that owns the terminal, else the shell itself. Read from `/proc` on the existing output and input events only.
    #[must_use]
    pub fn foreground_process(&self) -> Option<(std::path::PathBuf, String)> {
        let shell = self.pty.id();
        let tty = self.pty.tty_dev();
        self.pty
            .foreground_group()
            .filter(|&group| group != shell)
            .and_then(|group| session_process(group, shell, tty))
            .or_else(|| session_process(shell, shell, tty))
    }
}

/// Working directory and `comm` of `pid`, when `/proc/<pid>/stat` still places it in the shell's session on
/// the PTY. The identity is checked again after the reads, so a pid reused in between yields `None`.
fn session_process(pid: u32, shell: u32, tty: Option<u64>) -> Option<(std::path::PathBuf, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    if !stat_in_pty_session(&stat, shell, tty) {
        return None;
    }
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat_in_pty_session(&stat, shell, tty).then(|| (cwd, name.trim_end().to_owned()))
}

/// Whether `/proc/<pid>/stat` belongs to the session `shell` leads on the controlling tty `tty`. Foreground jobs
/// are not the terminal's direct children, so this uses the session and tty fields rather than ancestry.
fn stat_in_pty_session(stat: &str, shell: u32, tty: Option<u64>) -> bool {
    let Some((_, _, session)) = stat_ppid_pgrp_session(stat) else {
        return false;
    };
    let Some(tty_nr) = stat_fields_after_state(stat)
        .and_then(|mut fields| fields.nth(3))
        .and_then(|token| token.parse::<u64>().ok())
    else {
        return false;
    };
    session == shell && tty.is_some_and(|dev| tty_nr == dev)
}

/// Reports `Exited` when the reader thread ends for any reason, including a panic (Drop runs while unwinding),
/// so a dead PTY can never leave its tab open with nothing feeding it.
struct ExitNotice {
    id: u64,
    events: Sender<SessionEvent>,
    wake: UnixStream,
}

impl Drop for ExitNotice {
    fn drop(&mut self) {
        let _ = self.events.send(SessionEvent::Exited { id: self.id });
        let _ = self.wake.write_all(&[1]);
    }
}

/// Spacing between UI wakes from one tab. Output inside the window is queued and wakes once when it ends.
pub const FRAME: Duration = Duration::from_millis(16);

/// Bytes one `Output` event may carry. Data the kernel already holds is merged into one event, so a flood costs one
/// allocation, one channel message and one banner check per batch instead of one per few-KiB read. It is also the
/// unit the UI's dispatch time budget is checked against: the budget is tested between events, so one event is the
/// largest unchecked slice of parsing. At 8 KiB a dense escape-heavy batch parses in well under the 4 ms budget.
const BATCH_BYTES: usize = 8 * 1024;
/// Output bytes allowed in flight to the UI before the reader pauses (about 16 ms of a fast flood).
const MAX_QUEUED_BYTES: usize = 4 * 1024 * 1024;
/// Kernel read size. Matches `BATCH_BYTES`, so one full batch is one `read` with no re-slicing on the flood path.
const READ_BYTES: usize = BATCH_BYTES;

/// Whether the frame-cadence wake byte is owed now: output is pending and no wake went out within the last `FRAME`.
fn wake_due(unsent: bool, last_wake: Option<Instant>, now: Instant) -> bool {
    unsent && last_wake.is_none_or(|at| now >= at + FRAME)
}

/// How long the reader may block in `poll`: until the next frame boundary while a wake is owed, otherwise without a
/// deadline so an idle tab costs no wakeups.
fn poll_budget(unsent: bool, last_wake: Option<Instant>, now: Instant) -> Option<Duration> {
    if !unsent {
        return None;
    }
    // A wake owed with its boundary already passed waits zero: `None` would block with no deadline, and the owed wake
    // (sent at the top of the loop) would then wait for the child to write again. The loop's own check ran a moment
    // earlier, so this only matters when the thread is descheduled between the two clock reads.
    Some(last_wake.map_or(Duration::ZERO, |at| {
        (at + FRAME).saturating_duration_since(now)
    }))
}

/// Batches at or below this size sample the line-discipline flags: smaller output is where a prompt echo arrives, and
/// a flood batch would otherwise pay an ioctl per batch just to read flags a running program is not changing.
const PROMPT_SAMPLE_BYTES: usize = 4096;

/// Reads the PTY and forwards batches to the UI loop, writing the wake byte at most once per `FRAME`.
/// The same thread does both jobs: when output is owed a wake, its `poll` timeout is the frame boundary,
/// so a tab keeps one parked thread instead of a reader plus a pacer and pays no second thread wake per
/// batch. A batch after an idle frame wakes at once, so a keystroke echo is never delayed.
fn read_loop(
    id: u64,
    mut reader: File,
    events: Sender<SessionEvent>,
    mut wake: UnixStream,
    notice_wake: UnixStream,
    recycled: Receiver<Vec<u8>>,
    queued: Arc<AtomicUsize>,
) {
    let _notice = ExitNotice {
        id,
        events: events.clone(),
        wake: notice_wake,
    };
    let mut buffer = vec![0_u8; READ_BYTES];
    let mut batch = Vec::new();
    // A buffer handed back while backpressured, kept for the next batch instead of being re-fetched.
    let mut spare: Option<Vec<u8>> = None;
    // Set while the UI is owed a wake; cleared when the byte is written.
    let mut unsent = false;
    let mut last_wake: Option<Instant> = None;
    loop {
        // The wake covers every batch queued before this pass, exactly as the pacer drained its queue.
        if wake_due(unsent, last_wake, Instant::now()) {
            if wake.write_all(&[1]).is_err() {
                return;
            }
            last_wake = Some(Instant::now());
            unsent = false;
        }
        // Backpressure: the UI has not parsed enough of what was already sent. Stop reading (the PTY fills and the
        // child blocks). Park on the recycle channel instead of sleeping: the UI returns a buffer right after it
        // parses a batch, which is exactly when the queue may have drained. One frame is the cap, so the cadence wake
        // above still goes out while parked.
        if queued.load(Ordering::Relaxed) >= MAX_QUEUED_BYTES {
            match recycled.recv_timeout(FRAME) {
                Ok(returned) => spare = Some(returned),
                Err(RecvTimeoutError::Timeout) => {}
                // The session is gone; nothing will ever drain the queue again.
                Err(RecvTimeoutError::Disconnected) => return,
            }
            continue;
        }
        let timeout = poll_budget(unsent, last_wake, Instant::now());
        let timespec = timeout.map(|wait| Timespec {
            tv_sec: wait.as_secs() as _,
            tv_nsec: wait.subsec_nanos().into(),
        });
        let ready = {
            let fd = reader.as_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            poll(&mut fds, timespec.as_ref())
        };
        match ready {
            // Frame boundary reached: the next pass writes the wake byte.
            Ok(0) => continue,
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return,
        }
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => {
                batch.extend_from_slice(&buffer[..count]);
                // Drain what the kernel already buffered into this same event: a flood would otherwise send one
                // event per few-KiB read, and each event costs an allocation, a channel message and a UI callback.
                while batch.len() < BATCH_BYTES {
                    let ready = rustix::io::ioctl_fionread(&reader).unwrap_or(0) as usize;
                    if ready == 0 {
                        break;
                    }
                    let want = ready.min(BATCH_BYTES - batch.len()).min(buffer.len());
                    match reader.read(&mut buffer[..want]) {
                        Ok(0) | Err(_) => break,
                        Ok(extra) => batch.extend_from_slice(&buffer[..extra]),
                    }
                }
                // Send the filled batch and take a buffer the UI handed back: a flood then reuses allocations instead
                // of growing a fresh `Vec` for every event. A missing recycled buffer keeps the old pre-sizing.
                let next = batch.len().min(BATCH_BYTES);
                let mut fresh = spare
                    .take()
                    .or_else(|| recycled.try_recv().ok())
                    .unwrap_or_default();
                fresh.reserve(next);
                let bytes = std::mem::replace(&mut batch, fresh);
                queued.fetch_add(bytes.len(), Ordering::Relaxed);
                if events.send(SessionEvent::Output { id, bytes }).is_err() {
                    return;
                }
                unsent = true;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // EIO is how Linux ends a PTY once the child's session is gone; any other error also ends the tab.
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    #[test]
    fn wake_is_owed_only_with_pending_output_and_a_passed_frame() {
        let t0 = Instant::now();
        // Nothing pending: never wake, whatever the history.
        assert!(!wake_due(false, None, t0));
        assert!(!wake_due(false, Some(t0), t0 + FRAME * 10));
        // Pending output with no earlier wake: wake at once.
        assert!(wake_due(true, None, t0));
        // Pending output inside the frame window waits; at the boundary it is due.
        assert!(!wake_due(true, Some(t0), t0 + FRAME / 2));
        assert!(wake_due(true, Some(t0), t0 + FRAME));
    }

    #[test]
    fn poll_blocks_forever_when_idle_and_stops_at_the_frame_boundary_when_owed() {
        let t0 = Instant::now();
        // Idle tab: no deadline at all, so no periodic wakeups.
        assert_eq!(poll_budget(false, Some(t0), t0), None);
        assert_eq!(poll_budget(false, None, t0), None);
        // Owed a wake one half-frame after the last: the poll deadline is the remaining half frame.
        assert_eq!(poll_budget(true, Some(t0), t0 + FRAME / 2), Some(FRAME / 2));
        // Past the boundary the budget is zero, never `None`: a wake owed with no deadline would block the reader
        // until the child writes again. A zero wait returns at once and the loop top writes the wake.
        assert_eq!(
            poll_budget(true, Some(t0), t0 + FRAME * 2),
            Some(Duration::ZERO)
        );
        assert_eq!(poll_budget(true, None, t0), Some(Duration::ZERO));
    }

    #[test]
    fn read_size_matches_the_batch_size() {
        assert_eq!(READ_BYTES, BATCH_BYTES);
        const { assert!(MAX_QUEUED_BYTES >= BATCH_BYTES * 2) };
    }

    /// One event is the largest span the dispatch budget cannot interrupt, so batches stay small enough that a
    /// dispatch's byte budget still spans many events (fine-grained time checks) and one event stays under 8 KiB.
    #[test]
    fn a_batch_is_small_enough_for_the_dispatch_time_budget_to_bite() {
        const { assert!(BATCH_BYTES <= 8 * 1024) };
        const { assert!(crate::wake::OUTPUT_BUDGET / BATCH_BYTES >= 16) };
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;

    /// A flood of PTY output reaches the UI as batched events at frame cadence, not once per read, and no byte is
    /// lost.
    #[test]
    fn a_flood_of_output_wakes_the_ui_at_frame_cadence_and_loses_no_bytes() {
        const FLOOD: usize = 4 * 1024 * 1024;
        let (events_tx, events_rx) = mpsc::channel();
        let (writer, mut peer) = UnixStream::pair().expect("socket pair");
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), format!("head -c {FLOOD} /dev/zero")],
            cwd: None,
        };
        let size = PtySize {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        };
        let started = Instant::now();
        let budget = ScrollbackBudget::new(crate::screen::TOTAL_BYTE_BUDGET);
        let session =
            Session::start(1, &launch, size, 0, &budget, events_tx, writer).expect("start flood");
        let (mut bytes, mut chunks) = (0_usize, 0_usize);
        while let SessionEvent::Output { bytes: chunk, .. } = events_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("event before timeout")
        {
            bytes += chunk.len();
            // The real UI reports each parsed batch; without it the reader would pause at the cap.
            session.consumed(chunk.len());
            chunks += 1;
        }
        let elapsed = started.elapsed();
        // Every wake is one byte on the socket. Exited's own wake may still be in flight, which only lowers the count.
        peer.set_nonblocking(true).expect("nonblocking peer");
        let mut wakes = 0_usize;
        let mut buffer = [0_u8; 64];
        loop {
            match peer.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => wakes += count,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => panic!("wake read: {error}"),
            }
        }
        assert_eq!(bytes, FLOOD, "every output byte is forwarded");
        assert!(chunks >= 16, "the flood arrives in many events ({chunks})");
        let frames = elapsed.as_millis() as usize / FRAME.as_millis() as usize;
        assert!(
            wakes <= frames + 3,
            "{wakes} wakes in {elapsed:?} exceeds the frame cadence"
        );
        assert!(
            wakes * 2 <= chunks,
            "{wakes} wakes for {chunks} events: no coalescing"
        );
    }

    /// A flood the UI is not draining stops at the in-flight cap instead of growing without bound, and
    /// resumes once the UI reports the bytes parsed.
    #[test]
    fn an_undrained_flood_is_capped_and_resumes_when_the_ui_catches_up() {
        let (events_tx, events_rx) = mpsc::channel();
        let (writer, _peer) = UnixStream::pair().expect("socket pair");
        let launch = Launch {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "yes".into()],
            cwd: None,
        };
        let size = PtySize {
            cols: 80,
            rows: 24,
            pixel_width: 0,
            pixel_height: 0,
        };
        let budget = ScrollbackBudget::new(crate::screen::TOTAL_BYTE_BUDGET);
        let session =
            Session::start(1, &launch, size, 0, &budget, events_tx, writer).expect("start flood");
        // The reader fills toward the cap (BATCH_BYTES batches), then pauses.
        std::thread::sleep(Duration::from_secs(2));
        let before = session.queued.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        let after = session.queued.load(Ordering::Relaxed);
        assert!(
            after <= MAX_QUEUED_BYTES + BATCH_BYTES,
            "queued {after} bytes, cap {MAX_QUEUED_BYTES}"
        );
        assert_eq!(before, after, "a paused reader queues nothing more");
        // The UI drains and reports everything: the reader continues.
        let mut drained = 0_usize;
        while let Ok(SessionEvent::Output { bytes, .. }) = events_rx.try_recv() {
            drained += bytes.len();
            session.consumed(bytes.len());
        }
        assert!(drained > 0, "something was queued");
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            session.queued.load(Ordering::Relaxed) > 0,
            "output resumes after the UI catches up"
        );
    }
}
