//! WM-side client for the `flamewm-audio-helper` process.
//!
//! The helper owns libpulse. This client spawns it on the first audio command, keeps its stdin
//! for requests, and forwards decoded snapshot events from a reader thread. The helper remains
//! subscribed while idle and exits when stdin closes. The reader thread reaps the child when its
//! stdout closes, and every send reaps an already-exited child before deciding whether to respawn,
//! so no zombie outlives its helper.
//!
//! The window manager also sends one `get` at startup, so the helper is started once before the
//! first user action; that is the only eager spawn.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use rustix::process::{Pid, Signal, kill_process_group};

use flamewm_api::system::{
    AudioDefaultInputAction, AudioDefaultOutputAction, AudioMuteAction, AudioSnapshot,
    AudioVolumeAction, ServiceAvailability,
};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

use crate::absent_service::capped_doubling;
use crate::audio_protocol::{
    AudioRequest, MAX_LINE_BYTES, RequestKey, SnapshotDecoder, encode_request,
};

/// Executable name of the helper, installed next to the WM binary.
pub const HELPER_BINARY: &str = "flamewm-audio-helper";

/// A helper that cannot start retries on a doubling schedule (1, 2, 4, 8, 16, then capped at 30 s),
/// never a fixed short tick.
const RETRY_FLOOR: std::time::Duration = std::time::Duration::from_secs(1);
const RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(30);
/// Longest Drop waits for the writer and reader threads. Drop runs on the compositor thread, so a
/// thread that is still blocked after this is detached rather than joined.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_millis(200);

/// Cap on queued ordered requests. Value requests coalesce per target instead of queueing.
const ORDERED_CAP: usize = 32;
/// Cap on distinct targets with a pending value, so the latest-value map stays bounded too.
const PENDING_VALUES_CAP: usize = 64;
const WRITER_STOPPED: &str = "audio helper writer thread is not running";
const QUEUE_FULL: &str = "audio helper request queue is full";

/// Delay before the next spawn after `failures` consecutive failures. Pure: 1 failure waits 1 s,
/// 2 wait 2 s, 3 wait 4 s, 4 wait 8 s, 5 wait 16 s, and 6 or more wait the 30 s cap.
fn backoff_delay(failures: u8) -> std::time::Duration {
    capped_doubling(failures, RETRY_FLOOR, RETRY_CAP)
}

/// Arm the bounded retry window after a failed spawn or any helper exit, so an absent backend
/// is not respawned in a tight loop on every subsequent request.
fn schedule_retry(process: &mut Process) {
    process.failures = process.failures.saturating_add(1);
    process.retry_at = Some(std::time::Instant::now() + backoff_delay(process.failures));
}

type SnapshotCallback = Box<dyn FnMut(AudioSnapshot) + Send>;

/// One running helper. `id` lets a reader thread reap only the child it was started for. `stdin`
/// is None while the writer thread holds it for one write, so the lock is never held during I/O.
struct Session {
    id: u64,
    child: Child,
    stdin: Option<ChildStdin>,
}

#[derive(Default)]
struct Process {
    next_id: u64,
    session: Option<Session>,
    /// Set by Drop. A writer that is still spawning must not install a helper after this.
    shutdown: bool,
    /// Generations of the last published snapshot, so a synthesized Unavailable keeps its place.
    last_generation: u64,
    last_server_generation: u64,
    /// Earliest instant a failed spawn may be retried; None while no backoff is pending.
    retry_at: Option<std::time::Instant>,
    failures: u8,
    /// Set by the reader thread in the same critical section that takes an exited session out.
    /// It stays set until the reader records its verdict (backoff or none), and no request may
    /// spawn or check the backoff in between; see `Core::await_reap`.
    reaping: bool,
    /// Reader threads of the sessions started so far. Finished ones are pruned on each spawn; Drop
    /// waits a bounded time for the rest.
    readers: Vec<JoinHandle<()>>,
}

/// Count of the writer and reader threads still running. Drop waits on it with a deadline instead
/// of joining, so a thread blocked on a pipe that outlives the helper cannot hang the caller.
#[derive(Default)]
struct Liveness {
    running: Mutex<usize>,
    idle: Condvar,
}

/// Held by one thread for its lifetime. Dropping it, whether the thread ran or its spawn failed,
/// releases the count.
struct LiveGuard(Arc<Liveness>);

impl Liveness {
    fn enter(self: &Arc<Self>) -> LiveGuard {
        *lock(&self.running) += 1;
        LiveGuard(Arc::clone(self))
    }

    /// Waits until no thread is running or `deadline` passes, whichever comes first.
    fn wait_idle(&self, deadline: std::time::Instant) {
        let mut running = lock(&self.running);
        while *running > 0 {
            let Some(timeout) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return;
            };
            running = self
                .idle
                .wait_timeout(running, timeout)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut running = lock(&self.0.running);
        *running -= 1;
        if *running == 0 {
            self.0.idle.notify_all();
        }
    }
}

/// Per-target latest value or ordered action waiting for the writer thread.
///
/// A value request (volume or mute) replaces the pending value for the same target instead of
/// queueing another line, so a burst of slider ticks keeps one entry per target and the newest
/// value is never dropped. Ordered requests (snapshot, default output) stay FIFO and exactly once.
///
/// Both kinds leave in submission order: the writer always takes the oldest entry, so a snapshot
/// `get` sent after a volume write is answered after that write, never before it. A coalesced value
/// takes the place of its newest submission.
#[derive(Default)]
struct RequestQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
}

#[derive(Default)]
struct QueueState {
    /// Ordered requests with their submission sequence, oldest first.
    ordered: VecDeque<(u64, AudioRequest)>,
    latest: BTreeMap<RequestKey, VersionedRequest>,
    /// Sequence of the newest submission. Ordered and value requests draw from one counter.
    next_seq: u64,
    /// Sequence of a `get` that is queued and not taken by the writer yet. A `get` submitted when
    /// nothing was submitted after that one adds nothing: its snapshot would be taken at the same
    /// point in the order.
    pending_get: Option<u64>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct VersionedRequest {
    version: u64,
    request: AudioRequest,
}

/// One request taken from the queue. `seq` is its submission sequence, so a failed delivery goes
/// back to its place; `key` names the value slot of a coalesced request, None for an ordered one.
#[derive(Clone, Copy)]
struct Dequeued {
    request: AudioRequest,
    seq: u64,
    key: Option<RequestKey>,
}

enum Pop {
    Request(Dequeued),
    Timeout,
    Closed,
}

impl RequestQueue {
    /// Queue one request without waiting. The caller is the compositor thread, and a full queue means
    /// the writer is stalled, so the request is refused at once. Returns the reason when it was not
    /// queued.
    fn push(&self, request: AudioRequest) -> Result<(), &'static str> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(WRITER_STOPPED);
        }
        let is_get = request == AudioRequest::Get;
        if is_get && state.pending_get == Some(state.next_seq) {
            return Ok(());
        }
        if let Some(key) = request.coalesce_key() {
            if !state.latest.contains_key(&key) && state.latest.len() >= PENDING_VALUES_CAP {
                return Err(QUEUE_FULL);
            }
            state.next_seq = state.next_seq.wrapping_add(1);
            let version = state.next_seq;
            state
                .latest
                .insert(key, VersionedRequest { version, request });
        } else {
            if state.ordered.len() >= ORDERED_CAP {
                return Err(QUEUE_FULL);
            }
            state.next_seq = state.next_seq.wrapping_add(1);
            let seq = state.next_seq;
            if is_get {
                state.pending_get = Some(seq);
            }
            state.ordered.push_back((seq, request));
        }
        self.wake.notify_all();
        Ok(())
    }

    /// Take the next request. With `hold_until`, waits for that instant first so a request queued
    /// during a retry backoff is delivered after the backoff instead of being dropped.
    fn pop(&self, hold_until: Option<std::time::Instant>) -> Pop {
        let mut state = lock(&self.state);
        if let Some(at) = hold_until {
            loop {
                if state.closed || std::time::Instant::now() >= at {
                    break;
                }
                let timeout = at.saturating_duration_since(std::time::Instant::now());
                state = self
                    .wake
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if state.closed {
                return Pop::Closed;
            }
            if state.is_empty() {
                return Pop::Timeout;
            }
        }
        loop {
            if state.closed {
                return Pop::Closed;
            }
            if let Some(item) = state.pop_next() {
                self.wake.notify_all();
                return Pop::Request(item);
            }
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Put a request back after a failed delivery. A newer value for the same target wins.
    fn requeue(&self, item: Dequeued) {
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        if let Some(key) = item.key {
            let superseded = state
                .latest
                .get(&key)
                .is_some_and(|entry| entry.version > item.seq);
            if !superseded {
                state.latest.insert(
                    key,
                    VersionedRequest {
                        version: item.seq,
                        request: item.request,
                    },
                );
            }
        } else {
            // The taken request was the oldest entry, so it goes back to the front.
            if item.request == AudioRequest::Get && state.pending_get.is_none() {
                state.pending_get = Some(item.seq);
            }
            state.ordered.push_front((item.seq, item.request));
        }
        self.wake.notify_all();
    }

    fn close(&self) {
        lock(&self.state).closed = true;
        self.wake.notify_all();
    }
}

impl QueueState {
    fn is_empty(&self) -> bool {
        self.ordered.is_empty() && self.latest.is_empty()
    }

    /// Takes the oldest submission: the front ordered request, or the oldest pending value when it
    /// was submitted before that request. `latest` holds at most `PENDING_VALUES_CAP` entries, so
    /// the scan is bounded.
    fn pop_next(&mut self) -> Option<Dequeued> {
        let oldest_value = self
            .latest
            .iter()
            .min_by_key(|(_, entry)| entry.version)
            .map(|(&key, &entry)| (key, entry));
        let ordered_first = match (self.ordered.front(), oldest_value) {
            (Some(&(seq, _)), Some((_, value))) => seq < value.version,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if ordered_first {
            let (seq, request) = self.ordered.pop_front()?;
            if request == AudioRequest::Get && self.pending_get == Some(seq) {
                self.pending_get = None;
            }
            return Some(Dequeued {
                request,
                seq,
                key: None,
            });
        }
        let (key, entry) = oldest_value?;
        self.latest.remove(&key);
        Some(Dequeued {
            request: entry.request,
            seq: entry.version,
            key: Some(key),
        })
    }
}

/// Helper process state shared by the writer thread and the reader threads it starts.
struct Core {
    program: PathBuf,
    args: Vec<String>,
    on_snapshot: Arc<Mutex<SnapshotCallback>>,
    process: Arc<Mutex<Process>>,
    requests: Arc<RequestQueue>,
    /// Notified when a reader thread records its verdict and clears `Process::reaping`.
    reaped: Arc<Condvar>,
    /// Counts the writer and reader threads, so Drop can wait for them with a bound.
    live: Arc<Liveness>,
}

/// Lazily spawned audio helper; holds no libpulse state in the WM process.
///
/// Requests are queued to one writer thread, so a caller (the WM control thread) never blocks on
/// spawning the helper or on a full helper stdin pipe. Ordered requests keep FIFO order, while
/// volume and mute requests coalesce to the latest value per target, so a slider burst cannot grow
/// the queue without bound and the last value is still delivered.
pub struct AudioHelper {
    core: Arc<Core>,
    requests: Option<Arc<RequestQueue>>,
    writer: Option<JoinHandle<()>>,
}

impl AudioHelper {
    /// Create the client. The helper is not started until the first request.
    pub fn connect<F>(on_snapshot: F) -> FlameResult<Self>
    where
        F: FnMut(AudioSnapshot) + Send + 'static,
    {
        Self::new(helper_program(), Vec::new(), Box::new(on_snapshot))
    }

    fn new(
        program: PathBuf,
        args: Vec<String>,
        on_snapshot: SnapshotCallback,
    ) -> FlameResult<Self> {
        // A respawned or re-reporting helper often publishes the state it already reported. Those
        // repeats are dropped here so the consumer's wake source fires only for a real change.
        let mut on_snapshot = on_snapshot;
        let mut last_published: Option<AudioSnapshot> = None;
        let deduped: SnapshotCallback = Box::new(move |snapshot: AudioSnapshot| {
            if last_published.as_ref() == Some(&snapshot) {
                return;
            }
            last_published = Some(snapshot.clone());
            on_snapshot(snapshot);
        });
        let requests = Arc::new(RequestQueue::default());
        let core = Arc::new(Core {
            program,
            args,
            on_snapshot: Arc::new(Mutex::new(deduped)),
            process: Arc::new(Mutex::new(Process::default())),
            requests: Arc::clone(&requests),
            reaped: Arc::new(Condvar::new()),
            live: Arc::new(Liveness::default()),
        });
        let writer_core = Arc::clone(&core);
        let writer_live = core.live.enter();
        let writer = thread::Builder::new()
            .name("flamewm-audio-writer".to_owned())
            .spawn(move || {
                let _live = writer_live;
                writer_core.run_writer();
            })
            .map_err(|error| FlameError::new(ErrorCode::IoFailure, error.to_string()))?;
        Ok(Self {
            core,
            requests: Some(requests),
            writer: Some(writer),
        })
    }

    /// Ask the helper for its current snapshot, starting it if needed.
    pub fn request_snapshot(&self) -> FlameResult<()> {
        self.send(&AudioRequest::Get)
    }

    pub fn set_volume(&self, action: AudioVolumeAction) -> FlameResult<()> {
        self.send(&AudioRequest::Volume(action))
    }

    pub fn set_mute(&self, action: AudioMuteAction) -> FlameResult<()> {
        self.send(&AudioRequest::Mute(action))
    }

    pub fn set_default_output(&self, action: AudioDefaultOutputAction) -> FlameResult<()> {
        self.send(&AudioRequest::DefaultOutput(action))
    }

    pub fn set_default_input(&self, action: AudioDefaultInputAction) -> FlameResult<()> {
        self.send(&AudioRequest::DefaultInput(action))
    }

    /// Queue one request for the writer thread. Never waits, on the helper or on queue room; fails
    /// with Unavailable when the writer has stopped or the queue is full.
    fn send(&self, request: &AudioRequest) -> FlameResult<()> {
        let queue = self.requests.as_ref().ok_or_else(writer_stopped)?;
        queue
            .push(*request)
            .map_err(|reason| FlameError::new(ErrorCode::Unavailable, reason))
    }

    #[cfg(test)]
    fn child_pid(&self) -> Option<u32> {
        lock(&self.core.process)
            .session
            .as_ref()
            .map(|session| session.child.id())
    }
}

fn writer_stopped() -> FlameError {
    FlameError::new(ErrorCode::Unavailable, WRITER_STOPPED)
}

impl Core {
    /// Writer thread body: delivers queued lines until the queue is closed.
    fn run_writer(&self) {
        loop {
            let retry_at = lock(&self.process).retry_at;
            let item = match self.requests.pop(retry_at) {
                Pop::Request(item) => item,
                Pop::Timeout => {
                    // The retry deadline passed with nothing queued: probe with a snapshot request.
                    if let Err(error) = self.deliver(&encode_request(&AudioRequest::Get)) {
                        eprintln!("flamewm-integrations-linux: audio request dropped: {error}");
                    }
                    continue;
                }
                Pop::Closed => break,
            };
            if let Err(error) = self.deliver(&encode_request(&item.request)) {
                // Keep the request (the final value wins over older ones) for after the backoff.
                eprintln!("flamewm-integrations-linux: audio request requeued: {error}");
                self.requests.requeue(item);
            }
        }
        let session = lock(&self.process).session.take();
        if let Some(session) = session {
            retire(session.child);
        }
    }

    /// Write one encoded request, spawning or respawning the helper as needed.
    ///
    /// The process lock guards only the session bookkeeping. The stdin is taken out of the session
    /// for the write, so a write blocked on a full pipe (a helper that stopped reading) holds no
    /// lock: the reader thread and Drop can always take it and kill the child, which unblocks the
    /// write with an error.
    fn deliver(&self, line: &str) -> FlameResult<()> {
        {
            let mut process = self.await_reap(lock(&self.process));
            if process
                .retry_at
                .is_some_and(|at| std::time::Instant::now() < at)
            {
                return Err(FlameError::new(
                    ErrorCode::Unavailable,
                    "audio helper is backing off",
                ));
            }
            process.retry_at = None;
        }
        for _attempt in 0..2 {
            if !self.ensure_session() {
                break;
            }
            let Some((id, mut stdin)) = self.checkout() else {
                break;
            };
            // An accepted write proves nothing: a helper that dies at connect still takes the line
            // into its pipe. The failure count resets only when a helper reports it is available.
            let written = writeln!(stdin, "{line}")
                .and_then(|()| stdin.flush())
                .is_ok();
            if self.checkin(id, stdin, written) {
                return Ok(());
            }
        }
        {
            let mut process = lock(&self.process);
            if process.shutdown {
                return Err(writer_stopped());
            }
            // `retry_at` was cleared at the top of this call, so a set value means `ensure_session`
            // already armed the window for a crash it reaped. A reap still in flight means the reader
            // will record the verdict itself. Arming in either case would double the delay.
            if process.retry_at.is_none() && !process.reaping {
                schedule_retry(&mut process);
            }
        }
        publish_unavailable(&self.on_snapshot, &self.process);
        Err(FlameError::new(
            ErrorCode::Unavailable,
            "audio helper is not accepting requests",
        ))
    }

    /// Blocks while a reader thread is still collecting an exited helper. Its verdict is recorded in
    /// the same critical section that clears `reaping`, so the caller sees either the backoff that
    /// the crash armed or a clean slate. Without this wait a request could spawn in the gap between
    /// the reader taking the session and arming the backoff, and the arm would then hit the new
    /// healthy helper.
    fn await_reap<'a>(&self, mut process: MutexGuard<'a, Process>) -> MutexGuard<'a, Process> {
        while process.reaping {
            process = self
                .reaped
                .wait(process)
                .unwrap_or_else(PoisonError::into_inner);
        }
        process
    }

    /// Ensure a live session exists, reaping an exited one and spawning a helper when none is
    /// running. Only the writer thread spawns, so no other thread can install a session meanwhile.
    /// Returns false when no helper could be started, a backoff is armed, or Drop has begun.
    fn ensure_session(&self) -> bool {
        {
            let mut process = self.await_reap(lock(&self.process));
            if process.shutdown {
                return false;
            }
            // A crash the reader recorded while this call waited for its verdict: do not respawn
            // inside the backoff window.
            if process
                .retry_at
                .is_some_and(|at| std::time::Instant::now() < at)
            {
                return false;
            }
            // A crash the writer reaps before the reader thread sees EOF must arm the same retry
            // window the reader would. Respawning at once would skip the backoff.
            if let Some(status) = reap_exited(&mut process)
                && !status.success()
            {
                schedule_retry(&mut process);
                return false;
            }
            if process.session.is_some() {
                return true;
            }
        }
        // The fork and exec run without the lock.
        let Ok((child, stdin, stdout)) = self.spawn_child() else {
            return false;
        };
        let mut process = lock(&self.process);
        if process.shutdown || process.session.is_some() {
            drop(process);
            retire(child);
            return false;
        }
        process.next_id = process.next_id.wrapping_add(1);
        let id = process.next_id;
        let callback = Arc::clone(&self.on_snapshot);
        let shared = Arc::clone(&self.process);
        let reaped = Arc::clone(&self.reaped);
        let requests = Arc::clone(&self.requests);
        // Counted under the process lock; Drop sets `shutdown` under that lock, so it sees this thread.
        let live = self.live.enter();
        // The reader blocks on the process lock until the session below is installed, so it can
        // never see its own session missing and skip the reap.
        let Ok(reader) = thread::Builder::new()
            .name("flamewm-audio-reader".to_owned())
            .spawn(move || {
                let _live = live;
                read_events(stdout, &callback, &shared, &reaped, &requests, id);
            })
        else {
            drop(process);
            retire(child);
            return false;
        };
        process.readers.retain(|handle| !handle.is_finished());
        process.readers.push(reader);
        process.session = Some(Session {
            id,
            child,
            stdin: Some(stdin),
        });
        true
    }

    /// Start the helper process with piped stdin and stdout.
    fn spawn_child(&self) -> FlameResult<(Child, ChildStdin, ChildStdout)> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            // Its own group, so `kill_helper_tree` also reaches anything the helper started.
            .process_group(0)
            .spawn()
            .map_err(|error| {
                FlameError::new(
                    ErrorCode::IoFailure,
                    format!("failed to start {HELPER_BINARY}: {error}"),
                )
            })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            retire(child);
            return Err(FlameError::new(
                ErrorCode::IoFailure,
                format!("{HELPER_BINARY} pipes are missing"),
            ));
        };
        Ok((child, stdin, stdout))
    }

    /// Take the session's stdin for one write. Returns the session id with it.
    fn checkout(&self) -> Option<(u64, ChildStdin)> {
        let mut process = lock(&self.process);
        let session = process.session.as_mut()?;
        let stdin = session.stdin.take()?;
        Some((session.id, stdin))
    }

    /// Give the stdin back after a write. Returns true when the write succeeded and the session
    /// is still the one it was taken from. A failed write retires that session, outside the lock.
    fn checkin(&self, id: u64, stdin: ChildStdin, written: bool) -> bool {
        let mut process = lock(&self.process);
        if process.session.as_ref().is_none_or(|s| s.id != id) {
            // The reader or Drop already took this session; the write went to a dead helper.
            return false;
        }
        if written {
            if let Some(session) = process.session.as_mut() {
                session.stdin = Some(stdin);
            }
            return true;
        }
        let failed = process.session.take();
        drop(process);
        if let Some(session) = failed {
            retire(session.child);
        }
        false
    }
}

impl Drop for AudioHelper {
    fn drop(&mut self) {
        // Runs on the compositor thread, so every wait here is bounded. Mark shutdown and take the
        // live session and the thread handles under the lock, then kill the session outside it. The
        // kill unblocks a writer stuck on a full stdin pipe; `shutdown` stops a writer that is still
        // spawning from installing a new helper (readers are spawned under the same lock, after that
        // check), and stops readers and `publish_unavailable` from emitting. Then close the queue
        // (waking any backoff wait) and wait up to `SHUTDOWN_GRACE` for the threads to finish.
        let (session, handles) = {
            let mut process = lock(&self.core.process);
            process.shutdown = true;
            (process.session.take(), std::mem::take(&mut process.readers))
        };
        if let Some(session) = session {
            retire(session.child);
        }
        self.requests.take();
        self.core.requests.close();
        let writer = self.writer.take();
        self.core
            .live
            .wait_idle(std::time::Instant::now() + SHUTDOWN_GRACE);
        // A finished thread is joined at once. One still blocked on a pipe that a process outside
        // the helper's group holds open is detached: it ends when that pipe closes, and it emits
        // nothing meanwhile because `shutdown` is set.
        for handle in writer.into_iter().chain(handles) {
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

fn read_events(
    stdout: ChildStdout,
    callback: &Mutex<SnapshotCallback>,
    process: &Mutex<Process>,
    reaped: &Condvar,
    requests: &RequestQueue,
    id: u64,
) {
    let mut decoder = SnapshotDecoder::default();
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let Ok(read) = reader
            .by_ref()
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut buffer)
        else {
            break;
        };
        if read == 0 {
            break;
        }
        if buffer.last() == Some(&b'\n') {
            buffer.pop();
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
        } else if read > MAX_LINE_BYTES {
            // No terminator within the cap: a newline-free flood would grow the buffer forever.
            break;
        }
        let Ok(line) = std::str::from_utf8(&buffer) else {
            // Invalid UTF-8 fails the block just like a malformed line.
            decoder = SnapshotDecoder::default();
            continue;
        };
        match decoder.push_line(line) {
            Ok(Some(snapshot)) => {
                // Lock order is callback, then process (as in `publish_unavailable`). `shutdown` is
                // checked under both, so nothing is emitted once Drop has begun.
                let Ok(mut emit) = callback.lock() else {
                    continue;
                };
                {
                    let mut state = lock(process);
                    if state.shutdown {
                        break;
                    }
                    state.last_generation = snapshot.generation;
                    state.last_server_generation = snapshot.server_generation;
                    // Only a helper that connected to its backend clears the backoff.
                    if snapshot.availability == ServiceAvailability::Available {
                        state.failures = 0;
                    }
                }
                emit(snapshot);
            }
            Ok(None) => {}
            Err(_) => decoder = SnapshotDecoder::default(),
        }
    }
    // stdout closed: the helper exited or closed its own stdout. This
    // reader thread takes the child of its own session only (a newer session has a different id
    // and is left alone), kills it so the wait is bounded, and collects the status here. The
    // status is always known, so a crash always arms the retry window; no detached reaper thread
    // is needed and no request can race the exit.
    //
    // The session leaves the process and `reaping` is set in one critical section. A request
    // waits on that flag (`Core::await_reap`), so none can respawn before the verdict below.
    let taken = {
        let mut process = lock(process);
        if process
            .session
            .as_ref()
            .is_some_and(|session| session.id == id)
        {
            process.reaping = true;
            process.session.take()
        } else {
            None
        }
    };
    let Some(Session { mut child, .. }) = taken else {
        return;
    };
    // A helper that already exited keeps its real status; only a live one is killed first.
    let status = match child.try_wait() {
        Ok(Some(status)) => Ok(status),
        _ => {
            kill_helper_tree(&mut child);
            child.wait()
        }
    };
    // The verdict and the cleared flag share one critical section, so a waiting request wakes to
    // either a backoff or a clean slate, never to the gap between them. Any exit while the owner is
    // alive (clean or not) arms a capped backoff, and the writer respawns after it without a request.
    let respawn_in = {
        let mut process = lock(process);
        process.reaping = false;
        if process.shutdown {
            None
        } else {
            schedule_retry(&mut process);
            Some(backoff_delay(process.failures))
        }
    };
    reaped.notify_all();
    if let Some(delay) = respawn_in {
        // Its controls must be hidden until the replacement reports.
        publish_unavailable(callback, process);
        match status {
            Ok(status) => eprintln!(
                "flamewm-integrations-linux: audio helper exited ({status}); respawning in {delay:?}"
            ),
            Err(error) => eprintln!(
                "flamewm-integrations-linux: audio helper exited (status unknown: {error}); respawning in {delay:?}"
            ),
        }
        // Wakes the writer, which holds this request through the backoff and then spawns the helper.
        let _ = requests.push(AudioRequest::Get);
    }
}

/// Reap the helper if it has already exited. Returns its status when it was collected.
fn reap_exited(process: &mut Process) -> Option<ExitStatus> {
    let session = process.session.as_mut()?;
    match session.child.try_wait() {
        Ok(None) => None,
        Ok(Some(status)) => {
            process.session = None;
            Some(status)
        }
        Err(_) => {
            if let Some(session) = process.session.take() {
                retire(session.child);
            }
            None
        }
    }
}

/// Kill the helper and every process in its group, so a grandchild that inherited the helper's
/// pipes dies too and the reader sees EOF. Must run before the child is reaped: the group id is the
/// leader's pid, and that pid is not reused while the group still has members, so the signal
/// cannot reach a stranger.
fn kill_helper_tree(child: &mut Child) {
    let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    let _ = child.kill();
}

/// Stop and collect a helper that is no longer usable. Returns its status when it is already
/// collected. Callers take the child out of the process lock first, so a child stuck in
/// uninterruptible I/O never holds that lock in `wait`: an exit that is not yet visible goes to a
/// detached reaper. The one caller that still runs it under the lock is `reap_exited`'s error
/// path, which needs a failing `waitpid`; it does no I/O on the helper.
fn retire(mut child: Child) -> Option<ExitStatus> {
    kill_helper_tree(&mut child);
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    // If no thread can start, the child is dropped unreaped (it was already killed) and is collected at exit.
    let _ = thread::Builder::new()
        .name("audio-helper-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
    None
}

/// Publish Unavailable with the last seen generations so the host accepts the state change
/// and repeated failures dedupe instead of republishing on every retry. Nothing is published after
/// Drop has begun. Lock order is callback, then process, as in `read_events`.
fn publish_unavailable(callback: &Mutex<SnapshotCallback>, process: &Mutex<Process>) {
    let mut emit = lock(callback);
    let (generation, server_generation) = {
        let state = lock(process);
        if state.shutdown {
            return;
        }
        (state.last_generation, state.last_server_generation)
    };
    emit(AudioSnapshot {
        availability: ServiceAvailability::Unavailable,
        generation,
        server_generation,
        ..AudioSnapshot::default()
    });
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn helper_program() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(HELPER_BINARY)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(HELPER_BINARY))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use flamewm_api::system::{AudioEndpointKind, AudioTarget};

    /// Fake helper: answers the first request with one snapshot block, then exits like an idle
    /// helper would. Runs over real stdin/stdout pipes; never touches `PulseAudio`.
    /// The short sleep keeps the child alive long enough for a poll to observe its pid.
    const ONE_SHOT_HELPER: &str =
        "read _line; printf 'snapshot available 9 1 1 50 0 x\\nend\\n'; sleep 0.2; exit 0";

    fn recorder() -> (Arc<Mutex<Vec<AudioSnapshot>>>, AudioHelper) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), ONE_SHOT_HELPER.to_owned()],
            Box::new(move |snapshot| lock(&sink).push(snapshot)),
        )
        .expect("writer thread starts");
        (seen, helper)
    }

    fn volume_action() -> AudioVolumeAction {
        AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: 1,
                kind: AudioEndpointKind::Sink,
            },
            percent: 50,
            generation: 1,
            server_generation: 1,
        }
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for helper event"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the writer thread to spawn a child and returns its pid once the child exits.
    fn wait_for_spawn_and_exit(helper: &AudioHelper) -> u32 {
        let mut pid = None;
        wait_for(|| {
            pid = pid.or_else(|| helper.child_pid());
            pid.is_some() && helper.child_pid().is_none()
        });
        pid.expect("spawned child pid")
    }

    // REGRESSION: the compositor calls `send`, so a full queue must refuse at once instead of
    // holding the caller for room. Distinct endpoints fill the value map to its cap.
    #[test]
    fn full_value_queue_refuses_a_new_target_without_waiting() {
        let queue = RequestQueue::default();
        for index in 0..PENDING_VALUES_CAP {
            let target = AudioTarget::Endpoint {
                id: u32::try_from(index).expect("small index"),
                kind: AudioEndpointKind::Sink,
            };
            let action = AudioVolumeAction {
                target,
                ..volume_action()
            };
            queue
                .push(AudioRequest::Volume(action))
                .expect("room below the cap");
        }
        let extra = AudioVolumeAction {
            target: AudioTarget::Endpoint {
                id: u32::try_from(PENDING_VALUES_CAP).expect("small index"),
                kind: AudioEndpointKind::Sink,
            },
            ..volume_action()
        };
        assert_eq!(
            queue.push(AudioRequest::Volume(extra)),
            Err(QUEUE_FULL),
            "a target beyond the cap is refused"
        );
        let repeat = AudioVolumeAction {
            percent: 7,
            ..volume_action()
        };
        assert_eq!(
            queue.push(AudioRequest::Volume(repeat)),
            Ok(()),
            "a known target still coalesces at the cap"
        );
    }

    #[test]
    fn exited_helper_is_reaped_without_waiting_for_next_request() {
        let (seen, helper) = recorder();
        helper.request_snapshot().expect("queue first request");
        let pid = wait_for_spawn_and_exit(&helper);
        // The exit publishes Unavailable after the snapshot. `child_pid()` turns `None` before that
        // publish, so wait for it rather than sampling the list once.
        wait_for(|| lock(&seen).len() >= 2);
        {
            let seen = lock(&seen);
            assert_eq!(seen[0].availability, ServiceAvailability::Available);
            assert_eq!(seen[1].availability, ServiceAvailability::Unavailable);
        }
        // `child_pid()` turns `None` when the session is taken, a kill+wait before the reap, so
        // wait for the real condition (the pid gone) instead of sampling /proc once.
        wait_for(|| !Path::new(&format!("/proc/{pid}")).exists());
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "exited helper left a zombie"
        );
    }

    // REGRESSION: a crashed helper must arm the retry window; without it an absent backend is
    // respawned on every following request with no delay.
    #[test]
    fn crashed_helper_arms_bounded_retry() {
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), "read _line; exit 3".to_owned()],
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        helper.request_snapshot().expect("queue first request");
        wait_for(|| lock(&helper.core.process).retry_at.is_some());
        let retry_at = lock(&helper.core.process).retry_at.expect("retry armed");
        assert!(
            retry_at.saturating_duration_since(std::time::Instant::now()) <= RETRY_CAP,
            "retry window exceeded cap"
        );
    }

    #[test]
    fn respawns_after_helper_exit_and_applies_next_request() {
        let (seen, helper) = recorder();
        helper.request_snapshot().expect("queue first request");
        let first = wait_for_spawn_and_exit(&helper);
        helper
            .set_volume(volume_action())
            .expect("queue respawn for volume");
        wait_for(|| helper.child_pid().is_some());
        let second = helper.child_pid().expect("respawned child");
        assert_ne!(first, second);
        // The exit publishes Unavailable, then the respawned helper's snapshot is delivered. The
        // helper exits again after its own snapshot, so only the prefix is fixed.
        wait_for(|| lock(&seen).len() >= 3);
        let seen = lock(&seen);
        assert_eq!(seen[0].availability, ServiceAvailability::Available);
        assert_eq!(seen[1].availability, ServiceAvailability::Unavailable);
        assert_eq!(seen[2].availability, ServiceAvailability::Available);
    }

    #[test]
    fn send_reaps_an_already_exited_child() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn fake child");
        let stdin = child.stdin.take().expect("stdin");
        let pid = child.id();
        let mut process = Process {
            next_id: 1,
            session: Some(Session {
                id: 1,
                child,
                stdin: Some(stdin),
            }),
            ..Process::default()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = reap_exited(&mut process) {
                break status;
            }
            assert!(Instant::now() < deadline, "child never exited");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(status.code(), Some(3));
        assert!(process.session.is_none());
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    // REGRESSION: a crash that the writer reaps before the reader thread sees EOF must arm the retry
    // window. Respawning at once skipped the backoff and reported no Unavailable.
    #[test]
    fn writer_reaped_crash_arms_retry_instead_of_respawning() {
        let helper = AudioHelper::new(
            PathBuf::from("/no/such/flamewm-audio-helper"),
            Vec::new(),
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        let child = Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .spawn()
            .expect("spawn fake child");
        let pid = child.id();
        // No reader thread is started for this session, so only the writer path can reap it.
        lock(&helper.core.process).session = Some(Session {
            id: 1,
            child,
            stdin: None,
        });
        // Wait for the exit without reaping it: a zombie's `stat` state field is `Z`.
        wait_for(|| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit(')')
                    .next()
                    .is_some_and(|rest| rest.trim_start().starts_with('Z'))
            })
        });
        assert!(
            !helper.core.ensure_session(),
            "a crashed helper must back off, not respawn"
        );
        let process = lock(&helper.core.process);
        assert!(process.session.is_none());
        assert_eq!(process.failures, 1);
        assert!(process.retry_at.is_some());
    }

    // REGRESSION: a helper that never reads stdin must not block the caller once its pipe is full
    // (the raise-maximum freeze). Requests queue to the writer thread, so every send returns at once.
    // MUTATION: writing synchronously on the caller thread makes this test hang past its budget.
    #[test]
    fn requests_to_a_helper_that_never_reads_do_not_block_the_caller() {
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        let started = Instant::now();
        for _ in 0..2000 {
            helper.set_volume(volume_action()).expect("request queued");
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "queueing 2000 requests blocked the caller for {:?}",
            started.elapsed()
        );
    }

    // REGRESSION: a grandchild that inherits the helper's stdout keeps the pipe open after the
    // helper exits. Drop runs on the compositor thread, so it must return within its bound instead
    // of joining the reader, and nothing may be emitted after it.
    #[test]
    fn drop_is_bounded_when_a_grandchild_holds_the_helper_stdout() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec![
                "-c".to_owned(),
                "sleep 30 & read _line; printf 'snapshot available 9 1 1 50 0 x\\nend\\n'; exit 0"
                    .to_owned(),
            ],
            Box::new(move |snapshot| lock(&sink).push(snapshot)),
        )
        .expect("writer thread starts");
        helper.request_snapshot().expect("request queued");
        wait_for(|| !lock(&seen).is_empty());
        let started = Instant::now();
        drop(helper);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "dropping the helper waited {:?} for a grandchild",
            started.elapsed()
        );
    }

    // REGRESSION: a queued request after the writer has stopped reports Unavailable instead of
    // being silently dropped.
    #[test]
    fn send_after_writer_stop_reports_unavailable() {
        let mut helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), "exit 0".to_owned()],
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        helper.requests.take();
        let error = helper
            .request_snapshot()
            .expect_err("stopped writer must refuse requests");
        assert_eq!(error.code, ErrorCode::Unavailable);
    }

    // REGRESSION: an absent helper used to leave the snapshot at Unknown, so the shell kept the
    // audio controls visible forever. It must publish Unavailable and schedule a backed-off retry.
    #[test]
    fn missing_helper_hides_audio_and_retries_with_backoff() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let helper = AudioHelper::new(
            PathBuf::from("/no/such/flamewm-audio-helper"),
            Vec::new(),
            Box::new(move |snapshot| lock(&sink).push(snapshot)),
        )
        .expect("writer thread starts");
        helper.request_snapshot().expect("queue request");
        wait_for(|| !lock(&seen).is_empty());
        assert_eq!(
            lock(&seen)[0].availability,
            ServiceAvailability::Unavailable
        );
        let (failures, retry_at) = {
            let process = lock(&helper.core.process);
            (process.failures, process.retry_at)
        };
        assert_eq!(failures, 1);
        assert!(retry_at.is_some());
    }

    // REGRESSION: a helper that exits at PulseAudio connect still accepts the write, so the old
    // reset-on-write kept failures at 0 and the delay stuck at 600 ms. Backoff must grow 1,2,4,8,16,30 s.
    #[test]
    fn backoff_doubles_from_one_second_to_thirty_second_cap() {
        let delays: Vec<u64> = (1..=7).map(|n| backoff_delay(n).as_secs()).collect();
        assert_eq!(delays, vec![1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(backoff_delay(0).as_secs(), 1);
        assert_eq!(backoff_delay(u8::MAX), RETRY_CAP);
    }

    // REGRESSION: a request that arrives while the reader is collecting an exited helper must not
    // spawn a replacement before the crash verdict is recorded. The verdict is recorded from the
    // test here, in either order the threads may run, so the outcome does not depend on timing.
    #[test]
    fn spawn_in_reap_window_waits_for_crash_verdict() {
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        lock(&helper.core.process).reaping = true;
        let core = Arc::clone(&helper.core);
        let attempt = thread::spawn(move || core.ensure_session());
        {
            let mut process = lock(&helper.core.process);
            process.reaping = false;
            process.failures = 1;
            process.retry_at = Some(std::time::Instant::now() + Duration::from_secs(60));
        }
        helper.core.reaped.notify_all();
        assert!(!attempt.join().expect("attempt thread"));
        let process = lock(&helper.core.process);
        assert!(
            process.session.is_none(),
            "a request in the reap window must not respawn past a crash"
        );
    }

    // REGRESSION: a request in the reap window spawns once the reap clears, when no backoff is armed.
    #[test]
    fn spawn_in_reap_window_proceeds_after_clean_exit() {
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        lock(&helper.core.process).reaping = true;
        let core = Arc::clone(&helper.core);
        let attempt = thread::spawn(move || core.ensure_session());
        lock(&helper.core.process).reaping = false;
        helper.core.reaped.notify_all();
        assert!(attempt.join().expect("attempt thread"));
        let process = lock(&helper.core.process);
        assert!(process.session.is_some());
        assert!(
            process.retry_at.is_none(),
            "a clean exit must not arm backoff"
        );
        assert_eq!(process.failures, 0);
    }

    // REGRESSION: a clean exit with the owner alive is respawned by the writer after the backoff,
    // with no further request, and the absence is published as Unavailable in between.
    #[test]
    fn clean_exit_respawns_after_backoff_without_a_request() {
        let (seen, helper) = recorder();
        helper.request_snapshot().expect("queue first request");
        let first = wait_for_spawn_and_exit(&helper);
        wait_for(|| !lock(&helper.core.process).reaping);
        wait_for(|| helper.child_pid().is_some_and(|pid| pid != first));
        assert!(
            seen.lock()
                .expect("recorder lock")
                .iter()
                .any(|snapshot| snapshot.availability == ServiceAvailability::Unavailable),
            "the exit must publish Unavailable"
        );
    }

    // REGRESSION: a clean exit with the owner gone (Drop) must not respawn.
    #[test]
    fn clean_exit_during_shutdown_does_not_respawn() {
        let helper = AudioHelper::new(
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), "sleep 30".to_owned()],
            Box::new(|_| {}),
        )
        .expect("writer thread starts");
        let core = Arc::clone(&helper.core);
        helper.request_snapshot().expect("queue first request");
        wait_for(|| helper.child_pid().is_some());
        // Shutdown is set while the helper is still alive and before the exit is seen, so the reader
        // must take the shutdown branch. Killing under the same lock keeps the order deterministic.
        {
            let mut process = lock(&core.process);
            process.shutdown = true;
            if let Some(session) = process.session.as_mut() {
                kill_helper_tree(&mut session.child);
            }
        }
        wait_for(|| {
            let process = lock(&core.process);
            process.session.is_none() && !process.reaping
        });
        assert!(lock(&core.process).retry_at.is_none());
    }

    fn take(queue: &RequestQueue) -> Dequeued {
        match queue.pop(None) {
            Pop::Request(item) => item,
            Pop::Timeout | Pop::Closed => panic!("expected a queued request"),
        }
    }

    // REGRESSION: queued requests leave in submission order. A snapshot `get` must not be answered
    // before a volume write submitted ahead of it, and a value must not wait behind an ordered
    // request submitted after it. A `get` with nothing submitted after it is not queued twice.
    #[test]
    fn queue_delivers_in_submission_order() {
        let queue = RequestQueue::default();
        let volume = volume_action();
        let mute = AudioMuteAction {
            target: volume.target,
            muted: true,
            generation: 1,
            server_generation: 1,
        };
        queue
            .push(AudioRequest::Volume(volume))
            .expect("volume queued");
        queue.push(AudioRequest::Get).expect("get queued");
        queue
            .push(AudioRequest::Get)
            .expect("duplicate get skipped");
        queue.push(AudioRequest::Mute(mute)).expect("mute queued");
        assert_eq!(take(&queue).request, AudioRequest::Volume(volume));
        assert_eq!(take(&queue).request, AudioRequest::Get);
        assert_eq!(take(&queue).request, AudioRequest::Mute(mute));
        assert!(lock(&queue.state).is_empty(), "duplicate get was queued");

        queue.push(AudioRequest::Get).expect("get queued");
        queue
            .push(AudioRequest::Volume(volume))
            .expect("volume queued");
        queue
            .push(AudioRequest::Get)
            .expect("get after volume queued");
        assert_eq!(take(&queue).request, AudioRequest::Get);
        assert_eq!(take(&queue).request, AudioRequest::Volume(volume));
        assert_eq!(take(&queue).request, AudioRequest::Get);
        assert!(lock(&queue.state).is_empty());
    }

    // REGRESSION: a failed delivery goes back to its place. A requeued ordered request is retried
    // first, and a requeued value that a newer submission superseded is dropped.
    #[test]
    fn requeue_restores_submission_position() {
        let queue = RequestQueue::default();
        let volume = volume_action();
        let mut louder = volume;
        louder.percent = 70;
        queue.push(AudioRequest::Get).expect("get queued");
        queue
            .push(AudioRequest::Volume(volume))
            .expect("volume queued");
        let first = take(&queue);
        queue.requeue(first);
        assert_eq!(take(&queue).request, AudioRequest::Get);
        assert_eq!(take(&queue).request, AudioRequest::Volume(volume));

        queue
            .push(AudioRequest::Volume(volume))
            .expect("volume queued");
        let stale = take(&queue);
        queue
            .push(AudioRequest::Volume(louder))
            .expect("newer volume queued");
        queue.requeue(stale);
        assert_eq!(take(&queue).request, AudioRequest::Volume(louder));
        assert!(lock(&queue.state).is_empty());
    }
}
