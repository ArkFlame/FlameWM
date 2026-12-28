//! 7z through the system `7zz` or `7z` binary. No 7z decoder is linked.
//!
//! Listing parses `-slt` output. Extraction validates every listed name first, tells the tool to
//! skip symlink entries and their descendants, then unpacks into a private staging directory inside
//! the destination, removes special nodes found there, and moves the wanted top-level items into
//! place. Creation writes a `.partial` file and renames it
//! on success. Cancel kills the child process through its handle.
//!
//! Kill granularity is deliberately the single child pid, and no process-group kill is used:
//! every spawn here is a direct `exec` of the `7zz`/`7z` binary found on `PATH` (`Command::new`
//! with `args`, no shell and no wrapper), and that tool does its work in threads, not helper
//! processes, so there is no spawned tree to signal. The `rustix` dependency already enables its
//! `process` feature, so `setsid`/`killpg` would be available, but adding a session to the child
//! for a tree this code never creates would only trade the direct handle for a pgid race. A
//! hypothetical descendant that nevertheless inherited a pipe write end cannot stall a cancel:
//! the pipes are non-blocking, the drain readers abandon them once the owner flags them closed
//! (`drain_closed` and the listing reader check the flag after every segment, not only on
//! `WouldBlock`, so a descendant that keeps writing cannot keep them reading), dropping the
//! read ends, so a
//! descendant still writing to one dies by `SIGPIPE`. That bounds any pipe-inheriting descendant;
//! work it might do elsewhere is outside a tree direct exec never spawns.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, FileType, Mode, mkdirat, statat, unlinkat};
use rustix::io::Errno;

use crate::create::count_inputs;
use crate::error::{ArchiveError, Result};
use crate::extract::{remove_created_dest, selection_matches_nothing};
use crate::progress::{CancelToken, MIN_INTERVAL, Progress, Summary};
use crate::safe_path;
use crate::visit::{Entry, Kind};
use crate::writer::{PartialGuard, rename_no_replace_at, sync_and_rename, unique_partial_path};

const TOOL_NAMES: [&str; 2] = ["7zz", "7z"];
/// First wait between two checks of a running child. Short, so a quick tool returns at once.
const POLL_FIRST: Duration = Duration::from_millis(5);
/// Longest wait between two checks. The wait doubles up to this cap, so a long job wakes about
/// five times a second instead of forty, and cancel still takes effect within one cap. That cap
/// is the worst-case cancel latency while the child is live: once the poll notices, both runners
/// below `kill()` the child before anything joins its pipe threads, and `Child::kill` sends
/// SIGKILL on Unix, which cannot be blocked or caught. The only unbounded residue is `wait()`
/// reaping a child stuck in uninterruptible kernel sleep (D-state), bounded by the kernel.
const POLL_MAX: Duration = Duration::from_millis(200);
/// Read size for each child pipe. Matches the copy buffer so the tool's output is drained in
/// large reads rather than 8 KiB ones.
const PIPE_CHUNK: usize = 64 * 1024;
/// Largest `7z l` output accepted for parsing. Larger listings abort the read and are refused.
const LISTING_CAP: usize = 256 << 20;
/// Largest single listing line accepted, terminator included. Listing lines are a short
/// `key = value` pair or a path, so 64 KiB is generous; the bound stops output with no newline
/// from growing the line buffer without limit before the total cap is ever checked.
const LISTING_LINE_CAP: usize = 64 << 10;
/// Largest number of entries a listing may contain, matching `extract::MAX_ENTRIES`.
const MAX_LISTING_ENTRIES: usize = 1_000_000;
/// Entries buffered between the listing reader thread and the collecting loop. Bounded so a fast
/// reader cannot queue the whole listing in memory ahead of a slower collector; dropping the
/// receiver on an abort path unblocks a reader parked in `send`, so it exits instead of hanging.
const LISTING_QUEUE: usize = 64;
/// Stderr kept for an error message; the rest is drained and dropped.
const STDERR_CAP: usize = 64 << 10;
/// Longest a tool probe may run before it is killed and treated as absent. A real binary answers
/// a bare invocation (help text) far sooner; the bound exists so a hung or fake binary on `PATH`
/// cannot block the caller forever — `find_tool` has no cancel token, and its cache lock would
/// also park every other thread waiting on the same probe. Two seconds per name (both names
/// hung: four, plus one poll interval of overshoot) is the worst case for one probe round.
const TOOL_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a missing-tool result stays cached before the next call probes again. Caching the
/// absence forever (the old `OnceLock<Option<_>>`) meant installing `p7zip` or fixing `PATH`
/// while the process stayed open left every operation `Unsupported` until restart. Five seconds
/// bounds the wasted re-probes (at most one spawn failure per name per window when the tool is
/// genuinely absent) while picking a newly installed tool up promptly; a `PATH` change reprobes
/// immediately regardless of this TTL, and a found tool stays cached until `PATH` changes.
const TOOL_MISSING_TTL: Duration = Duration::from_secs(5);

/// Probes one candidate name: spawns it bare (as `status()` did), then poll-waits like
/// `run_capped` does. Any exit — success or not — counts as present, matching the old
/// `.status().ok()` semantics; a spawn failure, a `try_wait` error, or a probe still running
/// past [`TOOL_PROBE_TIMEOUT`] (killed and reaped here) counts as absent, so the next name
/// is tried.
fn tool_present(name: &str) -> bool {
    let Ok(mut child) = Command::new(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + TOOL_PROBE_TIMEOUT;
    let mut wait = POLL_FIRST;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(wait);
                wait = (wait * 2).min(POLL_MAX);
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Finds the first 7z binary on `PATH`. A missing tool is a clear error, never a silent fallback.
/// Listing, extraction and creation share one cache keyed by the current `PATH` value: a found
/// tool is reused until `PATH` changes, and a missing tool is reused only for
/// [`TOOL_MISSING_TTL`] so installing the tool or fixing `PATH` recovers without a restart. The
/// lock is held across the probe so concurrent callers share one probe round instead of racing
/// to spawn duplicates; a poisoned lock is recovered rather than failing every later call.
fn find_tool() -> Result<PathBuf> {
    static TOOL: Mutex<Option<(OsString, Option<PathBuf>, Instant)>> = Mutex::new(None);
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let mut cache = TOOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Outer `Some` = a reusable cached answer (inner `None` = tool missing, still within TTL).
    let reusable = match cache.as_ref() {
        Some((cached_path, cached, probed_at))
            if *cached_path == path_env
                && (cached.is_some() || probed_at.elapsed() < TOOL_MISSING_TTL) =>
        {
            Some(cached.clone())
        }
        _ => None,
    };
    let found = if let Some(cached) = reusable {
        cached
    } else {
        let probed = TOOL_NAMES
            .iter()
            .find_map(|name| tool_present(name).then(|| PathBuf::from(*name)));
        *cache = Some((path_env, probed.clone(), Instant::now()));
        probed
    };
    found.ok_or_else(|| ArchiveError::Unsupported("7z archives need 7zz or 7z on PATH".to_owned()))
}

/// Runs the tool and discards its stdout. Extraction and creation print progress nobody reads, so
/// keeping none of it bounds memory no matter how many entries the archive has.
fn run(tool: &Path, args: &[OsString], cwd: Option<&Path>, cancel: &CancelToken) -> Result<()> {
    run_capped(tool, args, cwd, cancel, 0)
}

/// Sets a child pipe non-blocking (Unix) so its reader thread can poll a closed flag between
/// reads instead of parking forever in `read` when a descendant of the child inherited the pipe
/// and EOF never arrives after the child exits. A no-op elsewhere: there the blocking read ends
/// at EOF once the child dies, as before.
#[cfg(unix)]
fn set_nonblocking<Fd: std::os::fd::AsFd>(fd: &Fd) {
    let fd = fd.as_fd();
    if let Ok(flags) = rustix::fs::fcntl_getfl(fd) {
        let _ = rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK);
    }
}

#[cfg(not(unix))]
fn set_nonblocking<Fd>(_fd: &Fd) {}

/// Runs the tool to completion, polling `cancel`. Keeps at most `stdout_cap` bytes of stdout and keeps
/// draining the rest so the child can never block on a full pipe. A non-zero exit is an error.
/// On cancel the child is killed and reaped without joining the drain threads first, so they
/// cannot delay the kill; detached, they end when the killed child's pipes reach EOF, on
/// `WouldBlock` once the closed flag below is set, or after at most one further segment once it
/// is set (see [`try_drain_closed`]), so a pipe inherited by a descendant cannot keep a detached
/// drain alive (or delay a join after a natural exit) past that point.
fn run_capped(
    tool: &Path,
    args: &[OsString],
    cwd: Option<&Path>,
    cancel: &CancelToken,
    stdout_cap: usize,
) -> Result<()> {
    let mut cmd = Command::new(tool);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn()?;
    let pipes_closed = Arc::new(AtomicBool::new(false));
    // The child exists before any thread here, so a drain-thread spawn failure must kill and
    // reap it (and join a drain already started) instead of unwinding past it detached.
    let stdout = match child.stdout.take() {
        Some(pipe) => {
            set_nonblocking(&pipe);
            match try_drain_closed(pipe, stdout_cap, Arc::clone(&pipes_closed)) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ArchiveError::Io(err));
                }
            }
        }
        None => None,
    };
    let stderr = match child.stderr.take() {
        Some(pipe) => {
            set_nonblocking(&pipe);
            match try_drain_closed(pipe, STDERR_CAP, Arc::clone(&pipes_closed)) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    pipes_closed.store(true, Ordering::Release);
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout.and_then(|h| h.join().ok());
                    return Err(ArchiveError::Io(err));
                }
            }
        }
        None => None,
    };
    let mut wait = POLL_FIRST;
    loop {
        // A `try_wait` error must not escape via `?`: that would drop the live child detached
        // (its drop neither kills nor reaps) and leave the drains unflagged. Kill and reap like
        // the cancel arm below, flag the pipes closed so detached drains end, then report it.
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                pipes_closed.store(true, Ordering::Release);
                return Err(ArchiveError::Io(err));
            }
        };
        if let Some(status) = status {
            // The child is gone, so everything it wrote is already in the pipes: flagging the
            // drains closed lets a poll that finds the pipe empty (a descendant still holds the
            // write end, so EOF never comes) end the join instead of waiting for that EOF. The
            // flag is also consulted after every segment, so a descendant that keeps writing
            // (never `WouldBlock`) ends the drain after at most one further segment; the segment
            // in hand is kept, anything still buffered beyond it is discarded.
            pipes_closed.store(true, Ordering::Release);
            let _ = stdout.and_then(|h| h.join().ok());
            if status.success() {
                return Ok(());
            }
            let err = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
            return Err(ArchiveError::Io(io::Error::other(format!(
                "7z exited with {status}: {}",
                String::from_utf8_lossy(&err.bytes).trim()
            ))));
        }
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            pipes_closed.store(true, Ordering::Release);
            return Err(ArchiveError::Cancelled);
        }
        thread::sleep(wait);
        wait = (wait * 2).min(POLL_MAX);
    }
}

/// Bytes kept from one child pipe, and whether the child wrote past them.
#[derive(Default)]
pub(crate) struct Captured {
    pub(crate) bytes: Vec<u8>,
    #[cfg(test)]
    pub(crate) truncated: bool,
}

/// Reads a child pipe on its own thread so a full pipe can never stall the child. Only the first `cap`
/// bytes are kept; the rest is read and dropped, so memory is bounded by `cap`, not by the tool's output.
#[cfg(test)]
pub(crate) fn drain<R: Read + Send + 'static>(pipe: R, cap: usize) -> JoinHandle<Captured> {
    drain_closed(pipe, cap, Arc::new(AtomicBool::new(false)))
}

/// Like [`drain`], but a pipe made non-blocking with [`set_nonblocking`] must not park this thread
/// past the point where the owner has flagged `closed`. The flag is checked after every segment
/// read, not only on `WouldBlock` (no data buffered right now): a descendant inheriting the
/// write end that keeps writing without ever letting the pipe empty would otherwise keep this
/// loop reading indefinitely (output already bounded by `cap`, but time was not). Once the flag
/// is observed the segment in hand is kept and the loop breaks, so abandonment is bounded by one
/// segment of reads past the flag being set; anything still buffered beyond it is discarded.
#[cfg(test)]
fn drain_closed<R: Read + Send + 'static>(
    pipe: R,
    cap: usize,
    closed: Arc<AtomicBool>,
) -> JoinHandle<Captured> {
    try_drain_closed(pipe, cap, closed).expect("spawn drain thread")
}

/// Fallible version of `drain_closed` for the child-spawn sites: `thread::spawn` panics when the OS
/// refuses a thread, which would unwind past a live child (its `Child` drop neither kills nor
/// reaps it) and detach any drain already started. Callers instead kill and reap the child,
/// flag the pipes closed, and join the drain that did start; on failure the closure (and its
/// pipe) is dropped here.
fn try_drain_closed<R: Read + Send + 'static>(
    mut pipe: R,
    cap: usize,
    closed: Arc<AtomicBool>,
) -> io::Result<JoinHandle<Captured>> {
    thread::Builder::new().spawn(move || {
        let mut captured = Captured::default();
        let mut chunk = vec![0u8; PIPE_CHUNK];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = cap.saturating_sub(captured.bytes.len());
                    #[cfg(test)]
                    if n > room {
                        captured.truncated = true;
                    }
                    captured.bytes.extend_from_slice(&chunk[..room.min(n)]);
                    // Per-segment abandonment: checked here, not only on `WouldBlock`, so a
                    // writer that never lets the pipe empty cannot keep this loop alive past
                    // the flag. The segment just read is already captured above; the loop ends
                    // before reading another.
                    if closed.load(Ordering::Acquire) {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    if closed.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(POLL_FIRST);
                }
                Err(_) => break,
            }
        }
        captured
    })
}

/// Lists the entries of a 7z archive. Cancel kills the `7z l` child and reaps it before returning
/// `Cancelled`; see `list_with`.
pub fn list_cancellable(archive: &Path, cancel: &CancelToken) -> Result<Vec<Entry>> {
    list_with(&find_tool()?, archive, cancel)
}

/// One parsed entry from the reader thread, or the end of the stream. `TooLarge` means the byte
/// cap was crossed mid-read and the reader stopped instead of buffering on. The reader thread owns
/// the parser and a reused line buffer, so only entries — whose `Path` is retained anyway — cross
/// the channel; no per-line `String` is allocated (lossy decoding borrows valid UTF-8 in place).
enum ListingLine {
    Entry(Entry),
    TooLarge,
    /// The reader thread panicked and was caught; the collector refuses the partial listing.
    Failed,
    Done,
}

/// How one listing line ended: its newline arrived, the stream ended cleanly (a pending partial
/// line still feeds the parser, as a final `read_until` result did), the stream errored
/// (the pending partial line is dropped, again as before), or a cap was crossed.
enum LineEnd {
    Complete,
    EofClean,
    EofError,
    TooLarge,
    /// The collector flagged closed (on an empty poll, or per segment below): the
    /// child has exited or the listing was aborted, but no EOF arrived, so a
    /// descendant may hold the write end. The segment that tripped the flag is
    /// always discarded unfed; the pending partial line is fed (plus
    /// `parser.finish()`) only on the exit-known grace path, and discarded on an
    /// abort, where the child may still have been mid-write when killed.
    Abandoned,
}

fn list_with(tool: &Path, archive: &Path, cancel: &CancelToken) -> Result<Vec<Entry>> {
    if cancel.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }
    let args = [
        OsString::from("l"),
        OsString::from("-slt"),
        OsString::from("--"),
        archive.as_os_str().to_owned(),
    ];
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr_closed = Arc::new(AtomicBool::new(false));
    // As in `run_capped`: the child precedes every thread, so a thread-spawn failure kills and
    // reaps it and joins any drain already started rather than unwinding past it detached.
    let stderr = match child.stderr.take() {
        Some(pipe) => {
            set_nonblocking(&pipe);
            match try_drain_closed(pipe, STDERR_CAP, Arc::clone(&stderr_closed)) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ArchiveError::Io(err));
                }
            }
        }
        None => None,
    };
    let stdout = child.stdout.take().expect("stdout was piped");
    set_nonblocking(&stdout);
    // Set by the collector once the child has exited and a grace poll has passed without `Done`
    // (or on any abort), so the reader stops at its next segment — empty poll or not — instead
    // of waiting for an EOF (or a `WouldBlock`) a descendant holding the write end may never
    // deliver.
    let reader_closed = Arc::new(AtomicBool::new(false));
    // Set (before `reader_closed`) only by that grace arm, which first observed the child's exit
    // via `try_wait`: a pending partial line in the reader is then the child's own pre-exit
    // output, so the abandonment arm feeds it like `EofClean`. The unconditional post-loop
    // `reader_closed` store (cancel/cap/failure arms, child possibly still running or killed
    // after abandonment) leaves this unset, and the partial line stays discarded there.
    let reader_child_exited = Arc::new(AtomicBool::new(false));
    let reader_flag = Arc::clone(&reader_closed);
    let reader_exited_flag = Arc::clone(&reader_child_exited);
    let (tx, rx) = mpsc::sync_channel(LISTING_QUEUE);
    let reader_tx = tx.clone();
    let reader = match thread::Builder::new().spawn(move || {
        // A panic in the parser must surface as a `Failed` event (hence an `ArchiveError` at the
        // collector), not as default-hook stderr noise plus a bare disconnect. Under the release
        // profile (`panic = "abort"` in the workspace `Cargo.toml`) a panic aborts before this
        // can catch it; the wrapper still applies under unwind profiles (dev/test), and the
        // collector's disconnect-without-`Done` arm is the backstop either way. The collector
        // kills and joins the child on every failure path, this one included.
        let panicked = catch_unwind(AssertUnwindSafe(move || {
            let closed = reader_flag;
            let child_exited = reader_exited_flag;
            let tx = reader_tx;
            let mut reader = BufReader::with_capacity(PIPE_CHUNK, stdout);
            // `raw` is cleared and reused for every line; the parser consumes it by slice and copies
            // out only the fields an entry retains, so a line never allocates on its way through.
            let mut raw: Vec<u8> = Vec::new();
            let mut parser = ListingParser::default();
            let mut total: usize = 0;
            loop {
                raw.clear();
                // Accumulate one line segment by segment, checking both caps as the buffer grows:
                // `read_until` would otherwise buffer a no-newline stream without bound before the
                // total cap was checked on its return.
                let end = loop {
                    match reader.fill_buf() {
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            if closed.load(Ordering::Acquire) {
                                break LineEnd::Abandoned;
                            }
                            thread::sleep(POLL_FIRST);
                        }
                        Err(_) => break LineEnd::EofError,
                        Ok([]) => break LineEnd::EofClean,
                        Ok(buf) => {
                            // Per-segment abandonment: checked here, not only on `WouldBlock`,
                            // so a descendant writing continuously (never letting the pipe
                            // empty) cannot keep this loop reading — and the collector waiting
                            // on its join — indefinitely under `LISTING_CAP`. The segment in
                            // hand is discarded unfed; abandonment is bounded by its size.
                            if closed.load(Ordering::Acquire) {
                                break LineEnd::Abandoned;
                            }
                            let seg_end = buf
                                .iter()
                                .position(|&b| b == b'\n')
                                .map_or(buf.len(), |p| p + 1);
                            total = total.saturating_add(seg_end);
                            if total > LISTING_CAP || raw.len() + seg_end > LISTING_LINE_CAP {
                                break LineEnd::TooLarge;
                            }
                            let complete = buf[seg_end - 1] == b'\n';
                            raw.extend_from_slice(&buf[..seg_end]);
                            reader.consume(seg_end);
                            if complete {
                                break LineEnd::Complete;
                            }
                        }
                    }
                };
                match end {
                    LineEnd::TooLarge => {
                        let _ = tx.send(ListingLine::TooLarge);
                        break;
                    }
                    LineEnd::EofError => {
                        if let Some(entry) = parser.finish()
                            && tx.send(ListingLine::Entry(entry)).is_err()
                        {
                            break;
                        }
                        let _ = tx.send(ListingLine::Done);
                        break;
                    }
                    // Abandoned always discards the segment that tripped the flag. On the
                    // exit-known grace path `raw` is the exited child's own final partial
                    // line (no EOF only because a descendant holds the write end), so feed
                    // it and finish, exactly as `EofClean`; on an abort (cancel/cap) the
                    // child may have been killed mid-line, so the partial line is discarded
                    // unfed and only the terminator is reported.
                    LineEnd::Abandoned => {
                        if child_exited.load(Ordering::Acquire) {
                            if !raw.is_empty() {
                                let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
                                let line = line.strip_suffix(b"\r").unwrap_or(line);
                                if let Some(entry) = parser.feed(&String::from_utf8_lossy(line))
                                    && tx.send(ListingLine::Entry(entry)).is_err()
                                {
                                    break;
                                }
                            }
                            if let Some(entry) = parser.finish()
                                && tx.send(ListingLine::Entry(entry)).is_err()
                            {
                                break;
                            }
                        }
                        let _ = tx.send(ListingLine::Done);
                        break;
                    }
                    LineEnd::EofClean | LineEnd::Complete => {
                        if !raw.is_empty() {
                            let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
                            let line = line.strip_suffix(b"\r").unwrap_or(line);
                            if let Some(entry) = parser.feed(&String::from_utf8_lossy(line))
                                && tx.send(ListingLine::Entry(entry)).is_err()
                            {
                                break;
                            }
                        }
                        if matches!(end, LineEnd::EofClean) {
                            if let Some(entry) = parser.finish()
                                && tx.send(ListingLine::Entry(entry)).is_err()
                            {
                                break;
                            }
                            let _ = tx.send(ListingLine::Done);
                            break;
                        }
                    }
                }
            }
        }))
        .is_err();
        if panicked {
            let _ = tx.send(ListingLine::Failed);
        }
    }) {
        Ok(handle) => handle,
        Err(err) => {
            // The failed closure dropped `stdout`/`tx`. Flag the stderr drain closed, then
            // kill and reap before joining it, mirroring the collector's failure arms below.
            stderr_closed.store(true, Ordering::Release);
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr.and_then(|h| h.join().ok());
            return Err(ArchiveError::Io(err));
        }
    };
    let mut entries: Vec<Entry> = Vec::new();
    let mut failure: Option<ArchiveError> = None;
    let mut wait = POLL_FIRST;
    // First poll at which the child was seen exited; `Done` normally follows within one poll
    // because exit closes its stdout. The grace matters only when `Done` never comes (below).
    let mut exited_since: Option<Instant> = None;
    // True only when the grace arm below broke the loop: the reader then feeds its pending
    // partial line before `Done`, and the post-loop drain collects those entries instead of
    // dropping the receiver on them.
    let mut abandoned_after_exit = false;
    loop {
        // Check on every iteration, not only on timeout: a steady stream of entries makes
        // `recv_timeout` return at once, so the timeout arm alone could starve cancel
        // until the listing ended or hit a cap.
        if cancel.is_cancelled() {
            failure = Some(ArchiveError::Cancelled);
            let _ = child.kill();
            break;
        }
        match rx.recv_timeout(wait) {
            Ok(ListingLine::Entry(entry)) => {
                if entries.len() >= MAX_LISTING_ENTRIES {
                    failure = Some(ArchiveError::Unsupported(format!(
                        "archive has more than {MAX_LISTING_ENTRIES} entries"
                    )));
                    let _ = child.kill();
                    break;
                }
                entries.push(entry);
            }
            Ok(ListingLine::TooLarge) => {
                // A partial listing would hide entries from the browser and from extraction
                // checks, so refuse it rather than parsing what arrived before the cap.
                failure = Some(ArchiveError::Io(io::Error::other(format!(
                    "7z listing is larger than {} MiB; this archive is too large to list in full",
                    LISTING_CAP >> 20
                ))));
                let _ = child.kill();
                break;
            }
            Ok(ListingLine::Failed) => {
                failure = Some(ArchiveError::Io(io::Error::other(
                    "7z listing reader panicked before the listing was complete",
                )));
                let _ = child.kill();
                break;
            }
            Ok(ListingLine::Done) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Once the child has exited its pipe is normally at EOF and `Done` follows at
                // once; the poll bounds how long an idle cancel can go unnoticed, and one grace
                // interval past the exit the same poll abandons the wait. A descendant that
                // inherited the stdout write end keeps the pipe open with no EOF, and the reader
                // (non-blocking) then sees the closed flag at its next segment — empty poll or
                // not (see the per-segment check) — having first had the grace interval to drain
                // everything the child itself wrote at exit. The entries collected so far and the
                // reaped child status are the result; no thread is joined while it can still be
                // parked in a read.
                if child.try_wait().ok().flatten().is_some() {
                    match exited_since {
                        None => exited_since = Some(Instant::now()),
                        Some(since) if since.elapsed() >= POLL_MAX => {
                            // Exit first, closed second: a reader observing `closed` then
                            // also observes `reader_child_exited` and feeds its pending
                            // partial line (the exited child's own output) before `Done`.
                            reader_child_exited.store(true, Ordering::Release);
                            reader_closed.store(true, Ordering::Release);
                            abandoned_after_exit = true;
                            break;
                        }
                        Some(_) => {}
                    }
                }
                wait = (wait * 2).min(POLL_MAX);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // `Done` is the only success terminator; a disconnect means the reader ended
                // without sending it (for example, a panic). The child may already have exited
                // successfully, so its status cannot prove the listing was complete: refuse the
                // partial entries instead of presenting a truncated listing as whole.
                failure = Some(ArchiveError::Io(io::Error::other(
                    "7z listing reader terminated before the listing was complete",
                )));
                let _ = child.kill();
                break;
            }
        }
    }
    // Every failure arm above killed the child before breaking, so no join below can wait on a
    // live writer owned by the child: dropping the receiver unblocks a reader parked in `send`,
    // and killing the child closes its stdout write end so a reader parked in `fill_buf` sees
    // EOF. A descendant that inherited a pipe write end defeats both, so both reader threads are
    // also flagged closed first: their pipes are non-blocking, and they stop on `WouldBlock` or
    // after at most one further segment once the flag is set. Reaping below therefore never waits for output: failure arms
    // reaped a death already requested, and the `Done` case polls with a kill bound (see there).
    // Sole exception: the grace arm drains the receiver below (bounded, see there) until the
    // reader's `Done`, so the partial-line entry it feeds on abandonment is collected rather
    // than lost to the drop.
    reader_closed.store(true, Ordering::Release);
    stderr_closed.store(true, Ordering::Release);
    // Set only if the grace drain below times out: the reader handle is then dropped
    // (detached) instead of joined, so a wedged reader cannot re-block the return at the
    // join. Dropping `rx` right after also fails any `send` it is parked in, which exits
    // its loop; the closed flag (already set) exits it at its next segment/`WouldBlock`.
    let mut reader_detached = false;
    if abandoned_after_exit && failure.is_none() {
        // The reader feeds its pending partial line (and `finish()`) before `Done` on this
        // path only; drain until that terminator so those entries are collected, not sent
        // into a dropped receiver. The flagged reader abandons at its next segment or
        // `WouldBlock` poll (5 ms), so it should send any pending entry and `Done` at once —
        // but a bare `recv()` here was unbounded: a reader wedged anywhere else (scheduler
        // starvation, a path that never reaches a flag check) would hang the call despite
        // the child having exited. Poll on `recv_timeout` and give up at
        // [`TOOL_PROBE_TIMEOUT`], past which the entries collected by the main loop are the
        // result and the reader is detached below. The entries cap is honored here exactly
        // as in the collecting loop above.
        let deadline = Instant::now() + TOOL_PROBE_TIMEOUT;
        // The reader is expected at once; widen the probe instead of a fixed
        // 5 ms tick for the whole timeout when it is wedged.
        let mut drain_wait = POLL_FIRST;
        loop {
            match rx.recv_timeout(drain_wait) {
                Ok(ListingLine::Entry(entry)) => {
                    if entries.len() >= MAX_LISTING_ENTRIES {
                        failure = Some(ArchiveError::Unsupported(format!(
                            "archive has more than {MAX_LISTING_ENTRIES} entries"
                        )));
                        break;
                    }
                    entries.push(entry);
                }
                Ok(ListingLine::Done) => break,
                Ok(ListingLine::Failed) => {
                    failure = Some(ArchiveError::Io(io::Error::other(
                        "7z listing reader panicked before the listing was complete",
                    )));
                    break;
                }
                Ok(ListingLine::TooLarge) => {
                    failure = Some(ArchiveError::Io(io::Error::other(format!(
                        "7z listing is larger than {} MiB; this archive is too large to list in full",
                        LISTING_CAP >> 20
                    ))));
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        reader_detached = true;
                        break;
                    }
                    drain_wait = (drain_wait * 2).min(POLL_MAX);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    drop(rx);
    // Every failure arm killed the child before breaking, so its `wait()` only reaps a death
    // already requested. The `Done`/abandoned breaks (`failure` still `None`) prove no such
    // thing: `Done` proves only stdout EOF (a child can close stdout and keep running), and
    // the abandoned break is the one arm that already observed the exit via `try_wait`. Poll
    // like the probe instead of a bare `wait()` that could park unbounded on a live child and
    // never notice cancel: the first poll reaps the already-exited abandoned case at once,
    // cancel kills, and a child still live [`TOOL_PROBE_TIMEOUT`] past EOF (a real tool exits
    // as it closes stdout) is killed and reaped, surfacing as its signal status below.
    let status = if failure.is_some() {
        child.wait()
    } else {
        let deadline = Instant::now() + TOOL_PROBE_TIMEOUT;
        let mut poll_wait = POLL_FIRST;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if cancel.is_cancelled() => {
                    failure = Some(ArchiveError::Cancelled);
                    let _ = child.kill();
                    break child.wait();
                }
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(poll_wait);
                    poll_wait = (poll_wait * 2).min(POLL_MAX);
                }
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    break child.wait();
                }
            }
        }
    };
    // On a grace-drain timeout the reader is detached (handle dropped): joining it would
    // reintroduce exactly the unbounded wait the drain timeout just escaped. Every other
    // path joins as before — the flag-checked readers exit at their next segment/poll.
    if !reader_detached {
        let _ = reader.join();
    }
    let err = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    if let Some(failure) = failure {
        return Err(failure);
    }
    let status = status?;
    if !status.success() {
        return Err(ArchiveError::Io(io::Error::other(format!(
            "7z exited with {status}: {}",
            String::from_utf8_lossy(&err.bytes).trim()
        ))));
    }
    Ok(entries)
}

/// Parses `7z l -slt` output. Only the blocks after the separator line are entries.
#[must_use]
pub fn parse_listing(text: &str) -> Vec<Entry> {
    let mut parser = ListingParser::default();
    let mut entries = Vec::new();
    for line in text.lines() {
        if let Some(entry) = parser.feed(line) {
            entries.push(entry);
        }
    }
    if let Some(entry) = parser.finish() {
        entries.push(entry);
    }
    entries
}

/// Incremental `-slt` parser: one line in, at most one entry out. Only the fields an
/// entry needs are kept, so neither the whole output nor a whole block is materialized.
#[derive(Default)]
struct ListingParser {
    in_entries: bool,
    path: Option<String>,
    size: u64,
    // Derived from the `Attributes` line at feed time, so the line's text is never retained:
    // the flag byte and mode bits of the trailing unix-style token, and whether the leading
    // token carries the windows directory flag. A later `Attributes` line overwrites all three,
    // exactly as overwriting the retained string did.
    unix_first: Option<u8>,
    mode: Option<u32>,
    windows_dir: bool,
    folder: bool,
}

impl ListingParser {
    fn feed(&mut self, line: &str) -> Option<Entry> {
        if !self.in_entries {
            self.in_entries = line.trim_end() == "----------";
            return None;
        }
        if line.trim().is_empty() {
            return self.take_entry();
        }
        if let Some((key, value)) = line.split_once(" = ") {
            match key {
                "Path" => self.path = Some(value.to_owned()),
                "Size" => self.size = value.parse().unwrap_or(0),
                "Attributes" => {
                    self.windows_dir = value
                        .split_whitespace()
                        .next()
                        .is_some_and(|flags| flags.contains('D'));
                    let unix = value
                        .split_whitespace()
                        .last()
                        .filter(|token| token.len() == 10 && token.is_ascii());
                    self.unix_first = unix.map(|token| token.as_bytes()[0]);
                    self.mode = unix.map(unix_bits);
                }
                "Folder" => self.folder = value == "+",
                _ => {}
            }
        }
        None
    }

    fn finish(&mut self) -> Option<Entry> {
        if self.in_entries {
            self.take_entry()
        } else {
            None
        }
    }

    fn take_entry(&mut self) -> Option<Entry> {
        let path = self.path.take();
        let (size, folder, unix_first, mode, windows_dir) = (
            self.size,
            self.folder,
            self.unix_first.take(),
            self.mode.take(),
            self.windows_dir,
        );
        self.size = 0;
        self.folder = false;
        self.windows_dir = false;
        let path = path?;
        let kind = match unix_first {
            _ if folder || windows_dir => Kind::Dir,
            Some(b'd') => Kind::Dir,
            Some(b'l') => Kind::Symlink,
            Some(b'-') | None => Kind::File,
            Some(_) => Kind::Other,
        };
        Some(Entry {
            path: PathBuf::from(path),
            size,
            kind,
            mode,
            encrypted: false,
        })
    }
}

/// Permission bits from a `drwxr-xr-x` string. Set-id and sticky marks count as their base bit.
fn unix_bits(text: &str) -> u32 {
    text.bytes()
        .skip(1)
        .enumerate()
        .filter(|(_, ch)| *ch != b'-')
        .fold(0u32, |bits, (i, _)| bits | (0o400 >> i))
}

/// Names the tool must not extract: every symlink entry and every entry whose path has one as a
/// proper ancestor. `listed` holds the sanitised names in listing order. A link materialised
/// before a later child could redirect that child outside the staging directory, so both are
/// excluded up front instead of being pruned after the tool has written through the link.
pub(crate) fn symlink_exclusions(listed: &[(PathBuf, Kind)]) -> Vec<PathBuf> {
    let links = listed
        .iter()
        .filter(|(_, kind)| *kind == Kind::Symlink)
        .map(|(path, _)| path.as_path())
        .collect::<HashSet<_>>();
    if links.is_empty() {
        return Vec::new();
    }
    listed
        .iter()
        .filter(|(path, _)| path.ancestors().any(|ancestor| links.contains(ancestor)))
        .map(|(path, _)| path.clone())
        .collect()
}

/// Extracts a 7z archive. `selection` filters the top-level items moved into `dest`.
pub fn extract(
    archive: &Path,
    dest: &Path,
    selection: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    extract_with(&find_tool()?, archive, dest, selection, cancel, sink)
}

pub(crate) fn extract_with(
    tool: &Path,
    archive: &Path,
    dest: &Path,
    selection: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    let entries = list_with(tool, archive, cancel)?;
    // Every listed name is checked before the tool runs, so a hostile name writes nothing. The
    // sanitised names also drive the link exclusions below and match what the move loop uses.
    let mut listed = Vec::with_capacity(entries.len());
    for entry in &entries {
        if let Some(path) = safe_path::sanitize(&entry.path)? {
            listed.push((path, entry.kind));
        }
    }
    let excluded = symlink_exclusions(&listed);
    let roots = selection
        .iter()
        .map(|root| safe_path::sanitize(root))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if !selection.is_empty() && roots.is_empty() {
        return Err(selection_matches_nothing(selection));
    }
    let progress = Totals {
        bytes: entries
            .iter()
            .filter(|e| e.kind == Kind::File)
            // Sizes come from the untrusted listing: a wrapping sum could fall below the
            // free-space gate below, so it saturates instead.
            .fold(0u64, |total, e| total.saturating_add(e.size)),
        entries: entries.len(),
    };

    let created = !dest.exists();
    safe_path::reject_symlinks(dest, Path::new(""))?;
    fs::create_dir_all(dest)?;
    // Staging, moves and their rollback resolve names under this handle, not under the path.
    let root = safe_path::open_dir(dest)?;
    // The external tool expands the whole archive into the stage, so zip and tar's free-space
    // rule applies up front here too: refuse before it fills the disk instead of after. A
    // listing that reported no sizes (`bytes == 0`) cannot be checked.
    if progress.bytes != 0 {
        let free = crate::extract::available_bytes(dest)?;
        if progress.bytes > free.saturating_sub(crate::extract::SPACE_RESERVE) {
            return Err(ArchiveError::Io(crate::extract::no_space()));
        }
    }
    // The guard is armed inside `allocate_stage` immediately on `create_dir`
    // success, so no created stage is ever unguarded: a panic there cannot
    // orphan it in `dest`, and a panic unwinding through `stage_and_move`
    // (e.g. the progress sink in its move loop) is likewise covered.
    let (stage, _stage_guard) = allocate_stage(&root, dest, created)?;
    let stage_rel = stage
        .strip_prefix(dest)
        .map(Path::to_path_buf)
        .map_err(|_| ArchiveError::UnsafePath(stage.clone()))?;
    let result = stage_and_move(
        tool,
        archive,
        dest,
        &root,
        &stage,
        &stage_rel,
        &roots,
        &excluded,
        progress,
        cancel,
        sink,
    );
    let _ = fs::remove_dir_all(&stage);
    match result {
        Ok(summary) => Ok(summary),
        Err(err) => {
            remove_created_dest(dest, created);
            Err(err)
        }
    }
}

/// Allocates the unique staging directory and returns it with its guard
/// already armed, so there is no instant where the created directory is
/// unguarded. Unique per call (pid + shared sequence via
/// `unique_partial_path`), so concurrent extracts to the same destination
/// never share a stage: the guard's removal can only clear this call's own
/// staging tree. A stale leftover from a dead process whose pid was reused
/// (with the sequence restarted at 0) can still collide with the first
/// candidate, so regenerate on `AlreadyExists` a bounded number of times
/// instead of failing the whole extract.
fn allocate_stage(root: &OwnedFd, dest: &Path, created: bool) -> Result<(PathBuf, StageGuard)> {
    for _attempt in 0..3 {
        let candidate = unique_partial_path(&dest.join("flamewm-7z-stage"));
        let Some(name) = candidate.file_name() else {
            break;
        };
        match mkdirat(root.as_fd(), name, Mode::from_raw_mode(0o777)) {
            Ok(()) => {
                let guard = StageGuard(candidate.clone());
                return Ok((candidate, guard));
            }
            Err(Errno::EXIST) => {}
            Err(err) => {
                remove_created_dest(dest, created);
                return Err(safe_path::errno(err));
            }
        }
    }
    remove_created_dest(dest, created);
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "7z staging directory already exists",
    )
    .into())
}

/// Removes the 7z staging directory on drop (success is a no-op: it is
/// already removed and moved items are gone).
struct StageGuard(PathBuf);

impl Drop for StageGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
struct Totals {
    bytes: u64,
    entries: usize,
}

#[allow(clippy::too_many_arguments)]
fn stage_and_move(
    tool: &Path,
    archive: &Path,
    dest: &Path,
    root: &OwnedFd,
    stage: &Path,
    stage_rel: &Path,
    roots: &[PathBuf],
    excluded: &[PathBuf],
    totals: Totals,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    // `stage` was already created empty by the caller (see the bounded
    // unique-allocation loop there); extracting into it must not recreate it.
    let mut out_flag = OsString::from("-o");
    out_flag.push(stage);
    let mut args = vec![
        OsString::from("x"),
        OsString::from("-y"),
        OsString::from("-bd"),
        OsString::from("-bso0"),
        OsString::from("-bsp0"),
        out_flag,
    ];
    if !excluded.is_empty() {
        // `-spd` makes every following `-x!` a literal name, so a listed name containing `*` or
        // `?` cannot widen the exclusion. The name stays inside the switch's value, so one
        // beginning with `-` is never parsed as another switch.
        args.push(OsString::from("-spd"));
        for name in excluded {
            let mut arg = OsString::from("-x!");
            arg.push(name);
            args.push(arg);
        }
    }
    args.push(OsString::from("--"));
    args.push(archive.as_os_str().to_owned());
    run(tool, &args, None, cancel)?;
    // Last cancel point after the tool exits: `run` reports the child's success even when a
    // cancel arrived during its final phase, so without this check a cancelled call would
    // still prune and scan the stage, and with nothing to move would report success. The move
    // loop below re-checks before every rename; this one also skips that work and leaves the
    // destination untouched, while `StageGuard` cleans the stage on the error return.
    if cancel.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }

    // The excluded entries never reach the stage, so they are counted here exactly like the zip
    // and tar paths count a link they refuse to materialise; `prune` adds any special node the
    // tool still produced.
    let mut skipped = excluded.len();
    prune(stage, &mut skipped)?;
    let items = if roots.is_empty() {
        fs::read_dir(stage)?
            .map(|entry| entry.map(|e| PathBuf::from(e.file_name())))
            .collect::<io::Result<Vec<_>>>()?
    } else {
        covering_roots(roots)
    };

    // Check every target before the first move so a clash leaves the destination untouched.
    let mut pairs = Vec::new();
    for rel in items {
        let src = stage.join(&rel);
        let src_meta = match fs::symlink_metadata(&src) {
            Ok(meta) => meta,
            // A selected root the extraction did not produce is an error, never a silent skip.
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(selection_matches_nothing(std::slice::from_ref(&rel)));
            }
            Err(err) => return Err(err.into()),
        };
        if target_taken(root, &rel)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", dest.join(&rel).display()),
            )
            .into());
        }
        // Precheck above proved the target absent, so every recorded target below
        // is this run's own output and safe to remove on rollback.
        pairs.push((src, rel, src_meta.is_dir()));
    }

    let mut summary = Summary {
        skipped,
        ..Summary::default()
    };
    // The move loop reports on the same schedule as the other operations: the first move and the
    // last always report, and in between a snapshot goes out only when the interval has passed and
    // the values changed. An archive with thousands of top-level items would otherwise send one
    // channel message and one UI wake per item.
    let last_index = pairs.len().saturating_sub(1);
    let mut last_emit: Option<Instant> = None;
    let mut last_sent: Option<Progress> = None;
    // Every node this run moved into `dest`, parents before children, each with the identity it had
    // in the private stage. A rollback removes a node only while it still has that identity, so
    // anything another writer put into `dest`, including inside a moved directory, is left alone.
    let mut moved: Vec<MovedNode> = Vec::new();
    // Directories this run created to hold nested targets; a rollback removes them again.
    let mut made: Vec<PathBuf> = Vec::new();
    for (index, (src, rel, is_dir)) in pairs.into_iter().enumerate() {
        if cancel.is_cancelled() {
            rollback_moved(root, &mut moved, &mut made);
            return Err(ArchiveError::Cancelled);
        }
        // The tree is read while `src` is still this run's private stage. The move carries these
        // identities to `rel`, so a rollback can recognise exactly the nodes this move created.
        let mut nodes: Vec<MovedNode> = Vec::new();
        let moved_ok = record_tree(&src, &rel, &mut nodes, &mut summary)
            .and_then(|()| move_item(root, stage_rel, &rel, is_dir, &mut made));
        if let Err(err) = moved_ok {
            rollback_moved(root, &mut moved, &mut made);
            return Err(err);
        }
        moved.append(&mut nodes);
        let snapshot = Progress {
            bytes_done: summary.bytes,
            bytes_total: totals.bytes,
            entries_done: summary.files + summary.dirs,
            entries_total: totals.entries,
        };
        let due = index == last_index || last_emit.is_none_or(|at| at.elapsed() >= MIN_INTERVAL);
        if due && last_sent != Some(snapshot) {
            sink(snapshot);
            last_sent = Some(snapshot);
            last_emit = Some(Instant::now());
        }
    }
    Ok(summary)
}

/// Selected roots with duplicates and every root that lies under another selected root removed.
/// A selection can name a folder and one of its children. Moving the folder takes the child with
/// it, so a child moved after its folder finds no source and the whole extraction rolls back.
fn covering_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut unique = roots.to_vec();
    unique.sort();
    unique.dedup();
    unique
        .iter()
        .filter(|root| {
            !unique
                .iter()
                .any(|other| other != *root && root.starts_with(other))
        })
        .cloned()
        .collect()
}

/// Whether `rel` already names something under `root`, judged without following a symlink. A parent
/// that does not exist yet means the name is free.
fn target_taken(root: &OwnedFd, rel: &Path) -> Result<bool> {
    let (parent_rel, name) = safe_path::split_leaf(rel)?;
    let parent = match safe_path::open_dir_beneath(root.as_fd(), parent_rel, false) {
        Ok(parent) => parent,
        Err(ArchiveError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    Ok(statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW).is_ok())
}

/// Moves the staged item `rel` (which lives at `stage_rel` under `root`) to `rel` under `root`.
/// Missing parent directories are created first, and each one created is recorded in `made`.
fn move_item(
    root: &OwnedFd,
    stage_rel: &Path,
    rel: &Path,
    is_dir: bool,
    made: &mut Vec<PathBuf>,
) -> Result<()> {
    let (parent_rel, name) = safe_path::split_leaf(rel)?;
    let src_parent =
        safe_path::open_dir_beneath(root.as_fd(), &stage_rel.join(parent_rel), false)?;
    let dst_parent = safe_path::create_dir_beneath(root.as_fd(), parent_rel, made)?;
    rename_no_replace_at(src_parent.as_fd(), name, dst_parent.as_fd(), name, is_dir)?;
    Ok(())
}

/// One node a 7z move placed in the destination: its path relative to the destination, its kind,
/// and the device and inode it was moved with. The identity is what separates this run's nodes
/// from anything else.
pub(crate) struct MovedNode {
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
    pub(crate) dev: u64,
    pub(crate) ino: u64,
}

/// Undoes the moves of a failed or cancelled extraction, newest node first. A node is removed only
/// while it still has the device, inode and kind recorded when it was moved, so a file another
/// writer created or replaced at the same path is never deleted. Directories are unlinked with
/// `AT_REMOVEDIR`, which refuses a non-empty directory: a directory another writer filled keeps its
/// contents, and a recorded directory keeps any file this run did not create. Last, the
/// directories this run created to hold nested targets are removed the same way, deepest first.
///
/// Every lookup and unlink is made relative to `root`, the destination handle, so a path swapped
/// in the destination cannot redirect a rollback outside it.
pub(crate) fn rollback_moved(
    root: &OwnedFd,
    moved: &mut Vec<MovedNode>,
    made: &mut Vec<PathBuf>,
) {
    // `moved` lists each parent before its children, so walking it backwards removes children first.
    for node in moved.drain(..).rev() {
        let Ok((parent_rel, name)) = safe_path::split_leaf(&node.path) else {
            continue;
        };
        let Ok(parent) = safe_path::open_dir_beneath(root.as_fd(), parent_rel, false) else {
            continue;
        };
        let Ok(meta) = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        let is_dir = FileType::from_raw_mode(meta.st_mode) == FileType::Directory;
        if is_dir != node.is_dir
            || u64::from(meta.st_dev) != node.dev
            || u64::from(meta.st_ino) != node.ino
        {
            continue;
        }
        let flags = if node.is_dir {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        let _ = unlinkat(&parent, name, flags);
    }
    for dir in made.drain(..).rev() {
        let Ok((parent_rel, name)) = safe_path::split_leaf(&dir) else {
            continue;
        };
        if let Ok(parent) = safe_path::open_dir_beneath(root.as_fd(), parent_rel, false) {
            let _ = unlinkat(&parent, name, AtFlags::REMOVEDIR);
        }
    }
}

/// Removes symlinks and special nodes from the staging tree. Regular files and directories stay,
/// minus setuid/setgid/sticky (and, for directories, group/other write) exactly like the zip and
/// tar paths (`extract.rs`), which never restore them from an archive. Best effort: a failed
/// chmod never fails an otherwise complete extraction.
fn prune(dir: &Path, skipped: &mut usize) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        let file_type = meta.file_type();
        let mode = meta.permissions().mode() & 0o7777;
        if file_type.is_dir() {
            let safe = (mode & 0o755) | 0o700;
            if mode != safe {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(safe));
            }
            prune(&path, skipped)?;
        } else if file_type.is_file() {
            if mode & 0o7022 != 0 {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o755));
            }
        } else {
            fs::remove_file(&path)?;
            *skipped += 1;
        }
    }
    Ok(())
}

/// Records every node of the staged tree `src`, which is about to move to `target`, parents before
/// children, and adds their counts to `summary`. Reading before the rename keeps the identities tied
/// to this run: anything another writer adds under `target` later has an identity that is not in
/// `nodes`. Memory grows with the number of nodes in the moved tree, which the listing cap bounds.
pub(crate) fn record_tree(
    src: &Path,
    target: &Path,
    nodes: &mut Vec<MovedNode>,
    summary: &mut Summary,
) -> Result<()> {
    let meta = fs::symlink_metadata(src)?;
    let is_dir = meta.is_dir();
    nodes.push(MovedNode {
        path: target.to_path_buf(),
        is_dir,
        dev: meta.dev(),
        ino: meta.ino(),
    });
    if is_dir {
        summary.dirs += 1;
        for child in fs::read_dir(src)? {
            let child = child?;
            record_tree(
                &child.path(),
                &target.join(child.file_name()),
                nodes,
                summary,
            )?;
        }
    } else {
        summary.files += 1;
        summary.bytes = summary.bytes.saturating_add(meta.len());
    }
    Ok(())
}

/// Creates a 7z archive from `inputs`, which must share one parent folder.
pub fn create(
    out: &Path,
    inputs: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    create_with(&find_tool()?, out, inputs, cancel, sink)
}

fn create_with(
    tool: &Path,
    out: &Path,
    inputs: &[PathBuf],
    cancel: &CancelToken,
    sink: &mut dyn FnMut(Progress),
) -> Result<Summary> {
    // The 7z tool walks the filesystem itself from the top-level names, so creation never
    // needs a retained `Vec<Source>`: a streaming count supplies only the summary totals
    // (and the same walk errors / skipped symlink and special-node count as `collect`).
    let totals = count_inputs(inputs, &[])?;
    let folder_of = |input: &Path| {
        input
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    };
    let parent = inputs
        .first()
        .map_or_else(|| PathBuf::from("."), |i| folder_of(i));
    if inputs.iter().any(|input| folder_of(input) != parent) {
        return Err(ArchiveError::Unsupported(
            "7z create needs all inputs in one folder".to_owned(),
        ));
    }
    let names = inputs
        .iter()
        .map(|input| {
            input
                .file_name()
                .map(std::borrow::ToOwned::to_owned)
                .ok_or_else(|| ArchiveError::Unsupported(input.display().to_string()))
        })
        .collect::<Result<Vec<_>>>()?;

    // 7z updates an existing archive of the same name, so a stale partial is removed first.
    // The path is unique per invocation (see `unique_partial_path`): removal only clears a
    // pid/sequence collision with a leftover from a dead process, never a live peer's partial.
    let out_abs = std::path::absolute(out)?;
    let partial = unique_partial_path(&out_abs);
    let _ = fs::remove_file(&partial);
    // Armed before the tool creates `.partial`: a panic unwinding through
    // `run`/the sync/rename below would skip the manual removals and orphan
    // it (mirrors `create_inner`). Disarmed only after the successful rename.
    let mut partial_guard = PartialGuard {
        path: partial.clone(),
        armed: true,
    };
    let mut args = vec![
        OsString::from("a"),
        OsString::from("-t7z"),
        OsString::from("-y"),
        OsString::from("-bd"),
        OsString::from("-bso0"),
        OsString::from("-bsp0"),
        OsString::from("-snl"),
        OsString::from("--"),
        partial.as_os_str().to_owned(),
    ];
    args.extend(names);
    if let Err(err) = run(tool, &args, Some(&parent), cancel) {
        let _ = fs::remove_file(&partial);
        return Err(err);
    }
    // Cancel point before the sync: `run` reports the child's success even when a cancel
    // arrived during its final phase, and the archive must never publish once cancelled. The
    // partial is complete but unwanted here, so the armed `PartialGuard` removes it on return,
    // exactly like the `Err` arms below.
    if cancel.is_cancelled() {
        let _ = fs::remove_file(&partial);
        return Err(ArchiveError::Cancelled);
    }
    // The tool closed `.partial` on exit, but nothing syncs it, so a crash
    // could zero-fill a renamed archive. Sync before rename (fatal on
    // failure, temp removed), then best-effort sync the parent directory
    // so the rename itself is durable. `sync_and_rename` checks cancel again
    // after the sync. Mirrors `create::create_inner`.
    if let Err(err) = sync_and_rename(&partial, &out_abs, false, cancel) {
        let _ = fs::remove_file(&partial);
        return Err(err);
    }
    partial_guard.armed = false;

    let summary = Summary {
        files: totals.files,
        dirs: totals.dirs,
        skipped: totals.skipped,
        bytes: totals.bytes,
        replaced: 0,
    };
    sink(Progress {
        bytes_done: summary.bytes,
        bytes_total: summary.bytes,
        entries_done: totals.entries,
        entries_total: totals.entries,
    });
    Ok(summary)
}

#[cfg(test)]
mod no_replace_tests {
    use crate::tests::Scratch;
    use crate::writer::rename_no_replace_at;
    use rustix::fs::CWD;
    use std::fs;

    #[test]
    fn rename_no_replace_keeps_existing_target_and_moves_into_free_slot() {
        let scratch = Scratch::new("rename-no-replace");
        let dir = scratch.path();
        let src = dir.join("src.txt");
        let target = dir.join("target.txt");
        fs::write(&src, b"new").expect("src");
        fs::write(&target, b"old").expect("target");

        let err = rename_no_replace_at(CWD, src.as_os_str(), CWD, target.as_os_str(), false)
            .expect_err("must not replace");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).expect("target kept"), b"old");
        assert_eq!(fs::read(&src).expect("src kept"), b"new");

        let free = dir.join("free.txt");
        rename_no_replace_at(CWD, src.as_os_str(), CWD, free.as_os_str(), false)
            .expect("free slot");
        assert_eq!(fs::read(&free).expect("moved"), b"new");
        assert!(fs::symlink_metadata(&src).is_err());
    }
}
