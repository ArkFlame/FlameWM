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
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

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

/// Cap on queued ordered requests. Value requests coalesce per target instead of queueing.
const ORDERED_CAP: usize = 32;
/// Cap on distinct targets with a pending value, so the latest-value map stays bounded too.
const PENDING_VALUES_CAP: usize = 64;

/// Delay before the next spawn after `failures` consecutive failures. Pure: 1 failure waits 1 s,
/// 2 wait 2 s, 3 wait 4 s, 4 wait 8 s, 5 wait 16 s, and 6 or more wait the 30 s cap.
fn backoff_delay(failures: u8) -> std::time::Duration {
    capped_doubling(failures, RETRY_FLOOR, RETRY_CAP)
}

/// Arm the bounded retry window after a failed spawn or a crashed helper, so an absent backend
/// is not respawned in a tight loop on every subsequent request.
fn schedule_retry(process: &mut Process) {
    process.failures = process.failures.saturating_add(1);
    process.retry_at = Some(std::time::Instant::now() + backoff_delay(process.failures));
}

type SnapshotCallback = Box<dyn FnMut(AudioSnapshot) + Send>;

/// One running helper. `id` lets a reader thread reap only the child it was started for.
struct Session {
    id: u64,
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
struct Process {
    next_id: u64,
    session: Option<Session>,
    /// Generations of the last published snapshot, so a synthesized Unavailable keeps its place.
    last_generation: u64,
    last_server_generation: u64,
    /// Earliest instant a failed spawn may be retried; None while no backoff is pending.
    retry_at: Option<std::time::Instant>,
    failures: u8,
}

/// Per-target latest value or ordered action waiting for the writer thread.
///
/// A value request (volume or mute) replaces the pending value for the same target instead of
/// queueing another line, so a burst of slider ticks keeps one entry per target and the newest
/// value is never dropped. Ordered requests (snapshot, default output) stay FIFO and exactly once.
#[derive(Default)]
struct RequestQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
}

#[derive(Default)]
struct QueueState {
    ordered: VecDeque<AudioRequest>,
    latest: BTreeMap<RequestKey, VersionedRequest>,
    next_version: u64,
    closed: bool,
}

#[derive(Clone, Copy)]
struct VersionedRequest {
    version: u64,
    request: AudioRequest,
}

/// One request taken from the queue; `value` identifies the slot so a failed delivery can put the
/// final value back without overwriting a newer one.
#[derive(Clone, Copy)]
struct Dequeued {
    request: AudioRequest,
    value: Option<(RequestKey, u64)>,
}

enum Pop {
    Request(Dequeued),
    Timeout,
    Closed,
}

impl RequestQueue {
    /// Queue one request. Blocks only when a cap is reached, never on the helper itself.
    fn push(&self, request: AudioRequest) -> bool {
        let mut state = lock(&self.state);
        if state.closed {
            return false;
        }
        if let Some(key) = request.coalesce_key() {
            while !state.latest.contains_key(&key)
                && state.latest.len() >= PENDING_VALUES_CAP
                && !state.closed
            {
                state = self
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.closed {
                return false;
            }
            state.next_version = state.next_version.wrapping_add(1);
            let version = state.next_version;
            state
                .latest
                .insert(key, VersionedRequest { version, request });
        } else {
            while state.ordered.len() >= ORDERED_CAP && !state.closed {
                state = self
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.closed {
                return false;
            }
            state.ordered.push_back(request);
        }
        self.wake.notify_all();
        true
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
        match item.value {
            Some((key, version)) => {
                let superseded = state
                    .latest
                    .get(&key)
                    .is_some_and(|entry| entry.version > version);
                if !superseded {
                    state.latest.insert(
                        key,
                        VersionedRequest {
                            version,
                            request: item.request,
                        },
                    );
                }
            }
            None => state.ordered.push_front(item.request),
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

    fn pop_next(&mut self) -> Option<Dequeued> {
        if let Some(request) = self.ordered.pop_front() {
            return Some(Dequeued {
                request,
                value: None,
            });
        }
        let (&key, entry) = self.latest.iter().next()?;
        let item = Dequeued {
            request: entry.request,
            value: Some((key, entry.version)),
        };
        self.latest.remove(&key);
        Some(item)
    }
}

/// Helper process state shared by the writer thread and the reader threads it starts.
struct Core {
    program: PathBuf,
    args: Vec<String>,
    on_snapshot: Arc<Mutex<SnapshotCallback>>,
    process: Arc<Mutex<Process>>,
    requests: Arc<RequestQueue>,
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
        });
        let writer_core = Arc::clone(&core);
        let writer = thread::Builder::new()
            .name("flamewm-audio-writer".to_owned())
            .spawn(move || writer_core.run_writer())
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

    /// Queue one request for the writer thread. Never blocks on the helper; fails only when the
    /// writer has stopped.
    fn send(&self, request: &AudioRequest) -> FlameResult<()> {
        let queue = self.requests.as_ref().ok_or_else(writer_stopped)?;
        if queue.push(*request) {
            Ok(())
        } else {
            Err(writer_stopped())
        }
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
    FlameError::new(
        ErrorCode::Unavailable,
        "audio helper writer thread is not running",
    )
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
        if let Some(session) = lock(&self.process).session.take() {
            retire(session.child);
        }
    }

    /// Write one encoded request, spawning or respawning the helper as needed.
    fn deliver(&self, line: &str) -> FlameResult<()> {
        let mut process = lock(&self.process);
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
        for _attempt in 0..2 {
            reap_exited(&mut process);
            if process.session.is_none() && self.spawn(&mut process).is_err() {
                break;
            }
            let Some(session) = process.session.as_mut() else {
                break;
            };
            // An accepted write proves nothing: a helper that dies at connect still takes the line
            // into its pipe. The failure count resets only when a helper reports it is available.
            if writeln!(session.stdin, "{line}")
                .and_then(|()| session.stdin.flush())
                .is_ok()
            {
                return Ok(());
            }
            if let Some(session) = process.session.take() {
                retire(session.child);
            }
        }
        schedule_retry(&mut process);
        drop(process);
        publish_unavailable(&self.on_snapshot, &self.process);
        Err(FlameError::new(
            ErrorCode::Unavailable,
            "audio helper is not accepting requests",
        ))
    }

    fn spawn(&self, process: &mut Process) -> FlameResult<()> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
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
        process.next_id = process.next_id.wrapping_add(1);
        let id = process.next_id;
        let callback = Arc::clone(&self.on_snapshot);
        let shared = Arc::clone(&self.process);
        // The reader blocks on the process lock held here until the session is installed.
        let reader = thread::Builder::new()
            .name("flamewm-audio-reader".to_owned())
            .spawn(move || read_events(stdout, &callback, &shared, id));
        if let Err(error) = reader {
            retire(child);
            return Err(FlameError::new(ErrorCode::IoFailure, error.to_string()));
        }
        process.session = Some(Session { id, child, stdin });
        Ok(())
    }
}

impl Drop for AudioHelper {
    fn drop(&mut self) {
        // Kill the live helper first so a writer blocked on its stdin wakes with an error, then
        // close the queue (waking any backoff wait) and join the writer.
        if let Some(session) = lock(&self.core.process).session.take() {
            retire(session.child);
        }
        self.requests.take();
        self.core.requests.close();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn read_events(
    stdout: ChildStdout,
    callback: &Mutex<SnapshotCallback>,
    process: &Mutex<Process>,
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
                {
                    let mut state = lock(process);
                    state.last_generation = snapshot.generation;
                    state.last_server_generation = snapshot.server_generation;
                    // Only a helper that connected to its backend clears the backoff.
                    if snapshot.availability == ServiceAvailability::Available {
                        state.failures = 0;
                    }
                }
                if let Ok(mut emit) = callback.lock() {
                    emit(snapshot);
                }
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
    let child = {
        let mut process = lock(process);
        if process
            .session
            .as_ref()
            .is_some_and(|session| session.id == id)
        {
            process.session.take().map(|session| session.child)
        } else {
            None
        }
    };
    let Some(mut child) = child else {
        return;
    };
    let _ = child.kill();
    let Ok(status) = child.wait() else {
        return;
    };
    // A successful exit hides nothing.
    if status.success() {
        return;
    }
    // A backend that died mid-session must not be respawned at once on the next request, and its
    // controls must be hidden.
    schedule_retry(&mut lock(process));
    publish_unavailable(callback, process);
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

/// Stop and collect a helper that is no longer usable. Returns its status when it is already
/// collected. `retire` runs under the process mutex, so a child stuck in uninterruptible I/O must
/// not hold that lock in `wait`: an exit that is not yet visible goes to a detached reaper.
fn retire(mut child: Child) -> Option<ExitStatus> {
    let _ = child.kill();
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
/// and repeated failures dedupe instead of republishing on every retry.
fn publish_unavailable(callback: &Mutex<SnapshotCallback>, process: &Mutex<Process>) {
    let (generation, server_generation) = {
        let state = lock(process);
        (state.last_generation, state.last_server_generation)
    };
    let mut emit = lock(callback);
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

    #[test]
    fn exited_helper_is_reaped_without_waiting_for_next_request() {
        let (seen, helper) = recorder();
        helper.request_snapshot().expect("queue first request");
        let pid = wait_for_spawn_and_exit(&helper);
        assert_eq!(lock(&seen).len(), 1);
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
        // The respawned helper reports the same snapshot as the first, so it is dropped as a repeat
        // and only the first delivery reaches the consumer.
        assert_eq!(lock(&seen).len(), 1);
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
                stdin,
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
}
