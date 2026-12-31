//! Audio helper: owns the `PulseAudio` connection for the window manager.
//!
//! Reads requests on stdin and writes snapshot blocks on stdout. It exits when
//! its owner closes stdin. The connection stays subscribed while idle so
//! device hotplug updates reach the window manager without a user action.

mod equalizer;
mod governor;
mod session;

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use flamewm_api::FlameResult;
use flamewm_api::system::{
    AudioDefaultInputAction, AudioDefaultOutputAction, AudioMuteAction, AudioSnapshot,
    AudioVolumeAction, MAX_VOLUME_PERCENT, ServiceAvailability,
};
use flamewm_equalizer::settings;
use flamewm_integrations_linux::audio_protocol::{AudioRequest, encode_snapshot, parse_request};
use flamewm_integrations_linux::pulse::PulseAdapter;
use inotify::{Inotify, WatchMask};

use equalizer::Equalizer;
use session::{Backend, READY_WAIT, Requests, serve};

/// Stdout plus the last snapshot actually written. Every publish path (subscription callback,
/// request reconcile, absence record) goes through [`publish`], so comparing against `last` never
/// reads a stale copy: it compares with what the window manager already received.
struct Emitter {
    out: io::Stdout,
    last: Option<AudioSnapshot>,
    order: Option<(u64, u64, u64, usize)>,
}

type Stdout = Arc<Mutex<Emitter>>;

struct AudioBackend {
    adapter: PulseAdapter,
    wake: Arc<(Mutex<()>, Condvar)>,
    equalizer: Arc<Equalizer>,
}

impl Backend for AudioBackend {
    fn snapshot(&self) -> AudioSnapshot {
        self.equalizer.view(self.adapter.snapshot())
    }

    fn set_volume(&self, action: AudioVolumeAction) -> FlameResult<()> {
        self.adapter.set_volume(action)
    }

    fn set_mute(&self, action: AudioMuteAction) -> FlameResult<()> {
        self.adapter.set_mute(action)
    }

    fn set_default_output(&self, action: AudioDefaultOutputAction) -> FlameResult<()> {
        self.equalizer.default_output(&self.adapter, action)
    }

    fn tick(&self) {
        self.equalizer.tick(&self.adapter);
    }

    fn tick_after(&self) -> Option<Duration> {
        self.equalizer.tick_after(Instant::now())
    }

    fn set_default_input(&self, action: AudioDefaultInputAction) -> FlameResult<()> {
        self.adapter.set_default_input(action)
    }

    fn wait_until_ready(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let (lock, wake) = &*self.wake;
        loop {
            // The snapshot is taken with no lock held: the Pulse callback takes `wake`, so calling Pulse
            // under it could deadlock. The wait is sliced, so a notification sent between the check and
            // the wait is seen within one slice instead of at the deadline.
            if self.snapshot().availability == ServiceAvailability::Available {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = wake
                .wait_timeout(guard, (deadline - now).min(READY_WAIT_SLICE))
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// Longest single wait between readiness checks while the backend is not ready yet.
const READY_WAIT_SLICE: Duration = Duration::from_millis(50);
const REQUEST_CAPACITY: usize = 256;

#[derive(Default)]
struct QueueState {
    lines: VecDeque<String>,
    closed: bool,
    receiver_closed: bool,
    /// Set by [`RequestQueue::wake`]; ends the next wait with no request so a tick runs.
    woken: bool,
}

#[derive(Default)]
struct RequestQueue {
    state: Mutex<QueueState>,
    changed: Condvar,
}

fn same_write(left: &str, right: &str) -> bool {
    match (parse_request(left), parse_request(right)) {
        (Ok(AudioRequest::Volume(a)), Ok(AudioRequest::Volume(b))) => {
            a.percent <= MAX_VOLUME_PERCENT
                && b.percent <= MAX_VOLUME_PERCENT
                && a.target == b.target
                && a.generation == b.generation
                && a.server_generation == b.server_generation
        }
        (Ok(AudioRequest::Mute(a)), Ok(AudioRequest::Mute(b))) => {
            a.target == b.target
                && a.generation == b.generation
                && a.server_generation == b.server_generation
        }
        _ => false,
    }
}

impl RequestQueue {
    fn push(&self, line: String) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while state.lines.len() == REQUEST_CAPACITY && !state.receiver_closed {
            if let Some(index) = state
                .lines
                .iter()
                .rposition(|pending| same_write(pending, &line))
            {
                state.lines.remove(index);
                break;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.receiver_closed {
            return false;
        }
        state.lines.push_back(line);
        self.changed.notify_one();
        true
    }

    fn close(&self, receiver: bool) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if receiver {
            state.receiver_closed = true;
        } else {
            state.closed = true;
        }
        self.changed.notify_all();
    }

    /// Ends the serve thread's current wait with `Ok(None)`, so it runs a tick. Sent when Pulse
    /// reports a change or the settings file was written; a wake while busy is kept for the next wait.
    fn wake(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.woken = true;
        self.changed.notify_all();
    }
}

impl Requests for RequestQueue {
    fn has_pending(&self) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lines
            .is_empty()
    }

    fn recv_tick(&self, period: Option<Duration>) -> Result<Option<String>, RecvTimeoutError> {
        let deadline = period.map(|period| Instant::now() + period);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(line) = state.lines.pop_front() {
                self.changed.notify_one();
                return Ok(Some(line));
            }
            if state.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            if std::mem::take(&mut state.woken) {
                return Ok(None);
            }
            state = match deadline {
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(None);
                    }
                    self.changed
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    fn recv(&self) -> Result<String, RecvTimeoutError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(line) = state.lines.pop_front() {
                self.changed.notify_one();
                return Ok(line);
            }
            if state.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<String, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(line) = state.lines.pop_front() {
                self.changed.notify_one();
                return Ok(line);
            }
            if state.closed {
                return Err(RecvTimeoutError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            state = self
                .changed
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// Writes one snapshot block unless it equals the last snapshot written. A repeat is dropped before
/// it is encoded, so an unchanged state costs a comparison, not an allocation; the client already
/// dedupes repeats too.
fn publish(stdout: &Stdout, snapshot: &AudioSnapshot) {
    // A poisoned lock (a panicked publisher) must not silence every later snapshot: the emitter
    // holds plain data, so recovering the guard is safe.
    let mut emitter = stdout.lock().unwrap_or_else(PoisonError::into_inner);
    // An equal snapshot has an equal order, so the repeat check can run first.
    if emitter.last.as_ref() == Some(snapshot) {
        return;
    }
    let order = publication_order(snapshot);
    if emitter.order.is_some_and(|last| order < last) {
        return;
    }
    let block = encode_snapshot(snapshot);
    let written = emitter.out.write_all(block.as_bytes()).is_ok();
    if written && emitter.out.flush().is_ok() {
        emitter.last = Some(snapshot.clone());
        emitter.order = Some(order);
    }
}

/// A delayed identity result must never overwrite a newer device state or replace
/// an enriched snapshot with the raw copy of the same revision.
fn publication_order(snapshot: &AudioSnapshot) -> (u64, u64, u64, usize) {
    let identities = snapshot
        .streams
        .iter()
        .map(|stream| {
            usize::from(
                stream
                    .app_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("steam_app_")),
            ) + usize::from(
                stream
                    .icon_name
                    .as_deref()
                    .is_some_and(|id| id.starts_with("steam_icon_")),
            ) + usize::from(
                stream
                    .process_binary
                    .as_deref()
                    .is_some_and(|binary| binary.ends_with("hl_linux"))
                    && stream
                        .app_name
                        .as_deref()
                        .is_some_and(|name| name != "hl_linux"),
            )
        })
        .sum();
    (
        snapshot.generation,
        snapshot.server_generation,
        snapshot.revision,
        identities,
    )
}

/// Consecutive watch failures (failed reads or failed re-creates) before the watch is abandoned.
const WATCH_RETRY_LIMIT: u32 = 5;
const WATCH_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Wakes `requests` whenever the settings file is written or replaced. The shell is the only writer
/// and does not send a request, so the helper watches the directory instead of polling the file.
fn watch_settings(path: &Path, requests: Arc<RequestQueue>) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("settings path has no directory"));
    };
    let dir = dir.to_owned();
    let name = name.to_owned();
    let inotify = open_settings_watch(&dir)?;
    thread::spawn(move || run_settings_watch(inotify, &dir, &name, &requests));
    Ok(())
}

fn open_settings_watch(dir: &Path) -> io::Result<Inotify> {
    let inotify = Inotify::init()?;
    inotify.watches().add(
        dir,
        WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO | WatchMask::CREATE | WatchMask::DELETE,
    )?;
    Ok(inotify)
}

/// Reads directory events until the watch is abandoned. A failed read is logged and the watch is
/// re-created after a delay. A successful read resets the failure count, but a re-created watch does
/// not, so a watch that fails at once every time still stops after `WATCH_RETRY_LIMIT` failures.
/// A re-created watch wakes the requests once, because a write may have landed while it was down.
fn run_settings_watch(mut inotify: Inotify, dir: &Path, name: &OsStr, requests: &RequestQueue) {
    let mut buffer = [0_u8; 1024];
    let mut failures = 0_u32;
    loop {
        match inotify.read_events_blocking(&mut buffer) {
            Ok(events) => {
                failures = 0;
                if events.into_iter().any(|event| event.name == Some(name)) {
                    requests.wake();
                }
            }
            // A signal interrupting the blocking read is not a failed watch: read again.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                failures += 1;
                eprintln!(
                    "flamewm-audio-helper: settings watch read failed ({failures}/{WATCH_RETRY_LIMIT}): {error}"
                );
                loop {
                    if failures >= WATCH_RETRY_LIMIT {
                        eprintln!(
                            "flamewm-audio-helper: settings watch abandoned; equalizer settings are no longer watched"
                        );
                        return;
                    }
                    thread::sleep(WATCH_RETRY_DELAY);
                    match open_settings_watch(dir) {
                        Ok(fresh) => {
                            inotify = fresh;
                            requests.wake();
                            break;
                        }
                        Err(reopen_error) => {
                            failures += 1;
                            eprintln!(
                                "flamewm-audio-helper: settings watch re-create failed ({failures}/{WATCH_RETRY_LIMIT}): {reopen_error}"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// First pause after a failed `PulseAudio` connect; doubles per failure up to the cap.
const PULSE_CONNECT_RETRY_FIRST: Duration = Duration::from_millis(250);
const PULSE_CONNECT_RETRY_CAP: Duration = Duration::from_secs(5);

fn next_connect_delay(delay: Duration) -> Duration {
    (delay * 2).min(PULSE_CONNECT_RETRY_CAP)
}

/// Retries `attempt` forever with doubling pauses, reporting each failure through `on_failure`.
/// Returns `None` when `pause` reports the owner is gone, so an orphaned helper stops retrying.
fn connect_pulse_with_retry<T>(
    mut attempt: impl FnMut() -> FlameResult<T>,
    mut on_failure: impl FnMut(&flamewm_api::FlameError),
    mut pause: impl FnMut(Duration) -> bool,
) -> Option<T> {
    let mut delay = PULSE_CONNECT_RETRY_FIRST;
    loop {
        match attempt() {
            Ok(value) => return Some(value),
            Err(error) => {
                on_failure(&error);
                if !pause(delay) {
                    return None;
                }
                delay = next_connect_delay(delay);
            }
        }
    }
}

/// Sleeps up to `pause` unless stdin closes first. Returns true while the owner is still there.
fn owner_alive_for(stdin_closed: &(Mutex<bool>, Condvar), pause: Duration) -> bool {
    let (closed, wake) = stdin_closed;
    let guard = closed.lock().unwrap_or_else(PoisonError::into_inner);
    let (guard, _) = wake
        .wait_timeout_while(guard, pause, |closed| !*closed)
        .unwrap_or_else(PoisonError::into_inner);
    !*guard
}

fn main() -> ExitCode {
    let stdout: Stdout = Arc::new(Mutex::new(Emitter {
        out: io::stdout(),
        last: None,
        order: None,
    }));
    let publisher = Arc::clone(&stdout);
    let wake = Arc::new((Mutex::new(()), Condvar::new()));
    let callback_wake = Arc::clone(&wake);
    let requests = Arc::new(RequestQueue::default());
    let callback_requests = Arc::clone(&requests);
    let settings_path = settings::default_path();
    let waker_requests = Arc::clone(&requests);
    let equalizer = Equalizer::new(
        settings_path.clone(),
        Arc::new(move || waker_requests.wake()),
    );
    let callback_equalizer = Arc::clone(&equalizer);
    // Stdin is read before the connect so an EOF (the WM went away) also stops the connect retries.
    let stdin_closed = Arc::new((Mutex::new(false), Condvar::new()));
    let lines = Arc::clone(&requests);
    let closed_signal = Arc::clone(&stdin_closed);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else {
                break;
            };
            if !lines.push(line) {
                break;
            }
        }
        lines.close(false);
        let (closed, wake) = &*closed_signal;
        *closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
        wake.notify_all();
    });
    // Retried, not fatal: a helper started before PipeWire/Pulse is up (boot race) must recover on
    // its own, because the WM only respawns a helper on demand, so an exit here leaves audio
    // Unavailable until the next request.
    let Some(adapter) = connect_pulse_with_retry(
        || {
            let wake = Arc::clone(&callback_wake);
            let publisher = Arc::clone(&publisher);
            let equalizer = Arc::clone(&callback_equalizer);
            let requests = Arc::clone(&callback_requests);
            PulseAdapter::connect(move |snapshot| {
                {
                    let _guard = wake.0.lock().unwrap_or_else(PoisonError::into_inner);
                    wake.1.notify_all();
                }
                publish(&publisher, &equalizer.view(snapshot));
                // A sink or default change may be what the equalizer is waiting for: reconcile now.
                requests.wake();
            })
        },
        |error| {
            eprintln!("flamewm-audio-helper: PulseAudio unavailable, retrying: {error}");
            publish(
                &stdout,
                &AudioSnapshot {
                    availability: ServiceAvailability::Unavailable,
                    ..AudioSnapshot::default()
                },
            );
        },
        |delay| owner_alive_for(&stdin_closed, delay),
    ) else {
        return ExitCode::SUCCESS;
    };

    let adapter = AudioBackend {
        adapter,
        wake,
        equalizer: Arc::clone(&equalizer),
    };
    if let Some(path) = &settings_path
        && let Err(error) = watch_settings(path, Arc::clone(&requests))
    {
        eprintln!("flamewm-audio-helper: equalizer settings are not watched: {error}");
    }
    serve(
        &adapter,
        &*requests,
        &|snapshot| publish(&stdout, snapshot),
        None,
        READY_WAIT,
    );
    // Stdin closed: put the default back on the real output and remove the filter before exiting.
    equalizer.shutdown(&adapter.adapter);
    requests.close(true);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_connect_stops_when_the_owner_is_gone() {
        let mut attempts = 0;
        let value: Option<u8> = connect_pulse_with_retry(
            || {
                attempts += 1;
                Err(flamewm_api::FlameError::unavailable("no pulse"))
            },
            |_| {},
            |_| false,
        );
        assert_eq!(value, None);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn pulse_connect_retries_with_doubling_backoff_until_ready() {
        let mut attempts = 0;
        let mut failures = 0;
        let mut pauses = Vec::new();
        let value = connect_pulse_with_retry(
            || {
                attempts += 1;
                if attempts < 4 {
                    Err(flamewm_api::FlameError::unavailable("no pulse"))
                } else {
                    Ok(7)
                }
            },
            |_| failures += 1,
            |delay| {
                pauses.push(delay);
                true
            },
        );
        assert_eq!(value, Some(7));
        assert_eq!(attempts, 4);
        assert_eq!(failures, 3);
        assert_eq!(pauses, [250, 500, 1000].map(Duration::from_millis).to_vec());
    }

    #[test]
    fn pulse_connect_backoff_is_capped() {
        assert_eq!(
            next_connect_delay(Duration::from_secs(4)),
            Duration::from_secs(5)
        );
        assert_eq!(
            next_connect_delay(Duration::from_secs(5)),
            Duration::from_secs(5)
        );
    }

    #[test]
    fn publication_order_fences_old_and_unresolved_snapshots() {
        let raw = AudioSnapshot {
            generation: 4,
            server_generation: 2,
            revision: 10,
            streams: vec![flamewm_api::system::AudioStreamSnapshot {
                process_binary: Some("hl_linux".to_owned()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut enriched = raw.clone();
        enriched.streams[0].app_id = Some("steam_app_70".to_owned());
        assert!(publication_order(&raw) < publication_order(&enriched));
        let mut newer = raw;
        newer.revision += 1;
        assert!(publication_order(&enriched) < publication_order(&newer));
    }

    #[test]
    fn full_queue_coalesces_only_matching_target_and_generation() {
        let queue = RequestQueue::default();
        assert!(queue.push("volume sink:1 10 1 1".into()));
        for _ in 1..REQUEST_CAPACITY {
            assert!(queue.push("get".into()));
        }
        assert!(queue.push("volume sink:1 90 1 1".into()));
        let state = queue.state.lock().unwrap();
        assert_eq!(state.lines.len(), REQUEST_CAPACITY);
        assert_eq!(state.lines.back().unwrap(), "volume sink:1 90 1 1");
        assert!(
            !state
                .lines
                .iter()
                .any(|line| line == "volume sink:1 10 1 1")
        );
        assert!(!same_write("volume sink:1 10 1 1", "volume sink:2 90 1 1"));
        assert!(!same_write("volume sink:1 10 1 2", "volume sink:1 90 1 1"));
        assert!(!same_write("volume sink:1 10 1 1", "mute sink:1 1 1 1"));
        assert!(same_write("mute sink:1 0 1 1", "mute sink:1 1 1 1"));
    }

    #[test]
    fn full_queue_preserves_distinct_writes_and_wakes_producer() {
        let queue = Arc::new(RequestQueue::default());
        for _ in 0..REQUEST_CAPACITY {
            assert!(queue.push("volume sink:1 10 1 1".into()));
        }
        let producer = Arc::clone(&queue);
        let thread = thread::spawn(move || producer.push("mute sink:1 1 1 1".into()));
        assert_eq!(
            queue.recv_timeout(Duration::ZERO).unwrap(),
            "volume sink:1 10 1 1"
        );
        assert!(thread.join().unwrap());
        let state = queue.state.lock().unwrap();
        assert_eq!(state.lines.len(), REQUEST_CAPACITY);
        assert_eq!(state.lines.back().unwrap(), "mute sink:1 1 1 1");
    }

    #[test]
    fn queue_reports_pending_only_while_requests_wait() {
        let queue = RequestQueue::default();
        assert!(!queue.has_pending());
        assert!(queue.push("volume sink:1 10 1 1".into()));
        assert!(queue.has_pending());
        assert_eq!(
            queue.recv_timeout(Duration::ZERO).unwrap(),
            "volume sink:1 10 1 1"
        );
        assert!(!queue.has_pending());
    }
}
