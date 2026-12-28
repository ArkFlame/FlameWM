//! Native `FlameWM` process monitor: one htop-like surface, no resident daemon.
//! /proc sampling happens on one on-demand worker; the X11 reactor sleeps between wakeups.
mod app;
mod graph;
mod model;
mod sample_gate;
mod sort;
mod ui_state;

use app::Application;

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use flamewm_api::settings::SettingsSnapshot;
use flamewm_control_dbus::{ControlSignal, ControlSignalClient, IFACE_SETTINGS, initial_settings};
use flamewm_ui_x11::{
    UiControllerEvent, UiWakeDrain, UiWindowConfig, UiWindowRole, X11WindowIdentity,
    decode_document, run_with_controller_events_role_and_two_readable_fds,
};

const UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-task-manager.rwr"));
const WIDTH: u32 = 1180;
const HEIGHT: u32 = 805;

// Only the existing on-demand sampler may execute process-control commands.
// UI callbacks enqueue requests without blocking X11 input or document rendering.
enum ProcessRequest {
    Nice {
        pid: u32,
        start: u64,
        nice: i32,
    },
    /// `force` sends SIGKILL; otherwise SIGTERM. Each is confirmed separately by the UI.
    Signal {
        pid: u32,
        start: u64,
        force: bool,
    },
    /// SIGSTOP when `resume` is false, SIGCONT when true. Reversible, so the UI sends it unconfirmed.
    Pause {
        pid: u32,
        start: u64,
        resume: bool,
    },
}
impl ProcessRequest {
    fn execute(self) -> String {
        match self {
            Self::Nice { pid, start, nice } => match model::change_nice(pid, start, nice) {
                Ok(()) => format!("PID {pid} priority changed to nice {nice}"),
                Err(error) => format!("Cannot change PID {pid}: {error}"),
            },
            Self::Signal {
                pid,
                start,
                force: false,
            } => match model::terminate(pid, start) {
                Ok(()) => format!("SIGTERM sent to {pid}"),
                Err(error) => format!("Cannot terminate {pid}: {error}"),
            },
            Self::Signal {
                pid,
                start,
                force: true,
            } => match model::kill(pid, start) {
                Ok(()) => format!("SIGKILL sent to {pid}"),
                Err(error) => format!("Cannot kill {pid}: {error}"),
            },
            Self::Pause {
                pid,
                start,
                resume: false,
            } => match model::pause(pid, start) {
                Ok(()) => format!("SIGSTOP sent to {pid}"),
                Err(error) => format!("Cannot pause {pid}: {error}"),
            },
            Self::Pause {
                pid,
                start,
                resume: true,
            } => match model::resume(pid, start) {
                Ok(()) => format!("SIGCONT sent to {pid}"),
                Err(error) => format!("Cannot resume {pid}: {error}"),
            },
        }
    }
}

/// Everything the sampler worker waits on: process requests from the UI and window visibility
/// changes. One channel keeps the worker asleep with no timer and lets a hide/uncover interrupt
/// the sample wait immediately, so a hidden window costs no further `/proc` walk and a shown one
/// samples at once.
enum WorkerMsg {
    Action(ProcessRequest),
    VisibilityChanged,
    RefreshNow,
    /// Focus or input returned after a focus loss: sample now, then return to the focused
    /// cadence. Sent on a real `FocusGained` and, as a fallback, on the first `Action`/`Key`
    /// after a loss (a grab can filter the focus notification out).
    FocusRegained,
    /// PIDs in the currently painted rows. The sampler defers off-screen `status`/`cmdline`
    /// probes (`detail_needed` false) for every PID not in this set. Sending an empty set is
    /// avoided by the UI, so before the first message the worker treats every PID as needed.
    VisiblePids(Vec<u32>),
}

/// Hard bound on deferred action results. A live UI that never drains the
/// bounded result channel would otherwise let this queue grow without limit;
/// status strings are short and the newest result matters most, so overflow
/// drops the oldest pending entries while FIFO order is preserved for the rest.
const MAX_PENDING_RESULTS: usize = 16;

/// Wake byte owed to the UI if a worker exits without its normal wake path
/// (a panic, or a failed channel send). Disarmed once the normal wake byte is
/// written, so completion wakes the UI exactly once. The sampler worker keeps
/// it armed for its whole life: its many interim wake bytes use a separate
/// clone, and this guard guarantees one final drain after any exit so the
/// wake drain can notice the dead sampler and respawn it.
struct WakeOnDrop {
    stream: UnixStream,
    armed: bool,
    /// Sampler only: set before the wake byte is written. This guard drops
    /// strictly before the worker thread reports finished, and its byte can
    /// coalesce with the sample's own wake byte into the single drain that
    /// read closure consumes both from, so `is_finished` alone can still
    /// read live in that drain — and no later wake is owed, since the byte
    /// was spent. The flag is the deterministic death signal: once set, the
    /// generation can send no further sample, so a drain that sees it must
    /// never clear the stopped/unavailable notice on that generation's
    /// sample, however fresh the sample was when sent.
    exiting: Option<Arc<AtomicBool>>,
}
impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        if self.armed {
            if let Some(exiting) = &self.exiting {
                exiting.store(true, Ordering::Relaxed);
            }
            let _ = write_wake_byte(&self.stream);
        }
    }
}

/// Exclusive state of the live settings route. The watcher callback and the
/// connect-failure path both move it to `Dead`; nothing moves it back, since
/// a callback cannot swap in the fd a reconnect would need.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsWatch {
    Live,
    Dead,
}

/// Bounded re-poll bookkeeping while the watcher is dead. `in_flight` is
/// shared with the detached poll thread's guard; `last` is the UI-thread
/// interval gate. They stay separate from `SettingsWatch` because a poll can
/// be in flight while the interval gate is closed.
struct SettingsPoll {
    in_flight: Arc<AtomicBool>,
    last: Cell<Option<Instant>>,
}

/// Releases one in-flight settings re-poll and wakes the UI. The flag resets
/// before the wake byte, as in `schedule_retry_wake`, so the drain the byte
/// prompts may arm the next attempt; dropping on thread exit (panic
/// included) guarantees the reset and the byte either way.
struct SettingsPollGuard {
    stream: UnixStream,
    in_flight: Arc<AtomicBool>,
}
impl Drop for SettingsPollGuard {
    fn drop(&mut self) {
        self.in_flight.store(false, Ordering::Relaxed);
        let _ = write_wake_byte(&self.stream);
    }
}

fn queue_pending_result(pending: &mut VecDeque<String>, message: String) {
    pending.push_back(message);
    while pending.len() > MAX_PENDING_RESULTS {
        pending.pop_front();
    }
}

/// Sends queued action results without ever blocking the sampler. A full result
/// channel keeps the message queued for the next loop turn instead of dropping
/// the only feedback for an already-executed kill/renice; a disconnected UI
/// discards the queue because nobody remains to read it.
fn flush_pending_results(
    result_tx: &mpsc::SyncSender<String>,
    pending: &mut VecDeque<String>,
) -> bool {
    let mut sent = false;
    while let Some(message) = pending.front() {
        match result_tx.try_send(message.clone()) {
            Ok(()) => {
                pending.pop_front();
                sent = true;
            }
            Err(mpsc::TrySendError::Full(_)) => break,
            Err(mpsc::TrySendError::Disconnected(_)) => {
                pending.clear();
                break;
            }
        }
    }
    sent
}

/// Outcome of one snapshot send from the sampler worker.
enum SnapshotSend {
    /// Queued on the capacity-1 snapshot channel; the caller writes the wake byte.
    Queued,
    /// Still full after dropping the stale queued snapshot and retrying once
    /// (defensive only: the sampler is the sole sender, so the slot cannot
    /// refill between the drain and the retry). The newest sample is dropped
    /// and no wake byte is owed: the queued snapshot's wake byte already
    /// prompts a drain, and the next sample supersedes. Never blocks the
    /// sampler behind a wedged UI.
    Full,
    /// The UI receiver is gone: the worker exits cleanly instead of taking
    /// further `/proc` walks nobody will read. Not latched terminal — that
    /// latch is reserved for wake-write errors (see `write_wake_byte`).
    Disconnected,
}

/// Sends one snapshot on the capacity-1 snapshot channel without ever blocking
/// the sampler. A plain `try_send` on `Full` would keep the stale queued
/// snapshot and silently drop the newest sample — the wrong kind to drop,
/// since snapshots supersede: the stale entry carries no information the
/// fresh one lacks. So on `Full` the queued stale snapshot is drained and
/// the fresh one retried once; the UI then paints only the newest sample.
fn send_snapshot_latest(
    sender: &mpsc::SyncSender<model::Snapshot>,
    receiver: &std::sync::Mutex<mpsc::Receiver<model::Snapshot>>,
    snapshot: model::Snapshot,
) -> SnapshotSend {
    match sender.try_send(snapshot) {
        Ok(()) => SnapshotSend::Queued,
        Err(mpsc::TrySendError::Full(fresh)) => {
            // Drop the stale queued snapshot (capacity 1: at most one). The
            // guard is released at the end of this statement, before the
            // retry send, so no lock is held across the send.
            let _ = receiver
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .try_recv();
            match sender.try_send(fresh) {
                Ok(()) => SnapshotSend::Queued,
                Err(mpsc::TrySendError::Full(_)) => SnapshotSend::Full,
                Err(mpsc::TrySendError::Disconnected(_)) => SnapshotSend::Disconnected,
            }
        }
        Err(mpsc::TrySendError::Disconnected(_)) => SnapshotSend::Disconnected,
    }
}

/// Writes one wake byte to the nonblocking wake socket, classifying errors
/// once for every sampler write site. Returns `true` only for errors that
/// cannot self-heal on the retained, owned fd: the peer is gone
/// (`BrokenPipe`) or the fd itself is invalid (`EBADF` and peers) — no code
/// closes a live clone, so neither is a transient race worth respawning
/// into. `WouldBlock` (EAGAIN on this `set_nonblocking` socket) means the
/// buffer is already wake-readable, and `Interrupted` is retried in place
/// rather than dropping the byte; both return `false`.
fn write_wake_byte(mut writer: &UnixStream) -> bool {
    loop {
        match writer.write(&[1]) {
            Ok(_) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return false,
            Err(_) => return true,
        }
    }
}

const SAMPLER_UNAVAILABLE: &str = "Process sampling unavailable; no samples collected";
const SAMPLER_STOPPED: &str = "Process sampling stopped; showing the last sample";
/// Sample cadence while the window is focused, and while it is visible but unfocused. CPU and
/// network rates are deltas over the real elapsed time, so a longer gap only coarsens the graphs.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const UNFOCUSED_INTERVAL: Duration = Duration::from_secs(3);
/// Minimum spacing between settings re-poll attempts after the live watcher
/// dies (see the watcher block in `run`): at most one detached poll thread
/// per interval while the bus stays dead, driven only by wake drains the
/// sampler cadence already produces.
const SETTINGS_REPOLL_INTERVAL: Duration = Duration::from_secs(5);
/// Total budget for the settings worker's connect plus its 250 ms reply call
/// (`initial_settings`). The control-dbus API bounds only the reply; its
/// connect (`BusPump::connect` over libdbus) has no timeout variant, so the
/// join in `run()` is bounded by timing out the receive here instead. A
/// timed-out inner thread stays parked in that connect until it returns and
/// then drops its result on the closed channel; at most one such thread
/// exists per run. Twice the reply timeout covers a normal local connect.
/// That one parked thread cannot accumulate across openings: both entry
/// points call `run()` once as the sole work of a dedicated process (the
/// standalone binary and the `flamewm-apps` argv0 dispatch), and the shell
/// launches that binary as a child process, so a parked thread dies with
/// the process when the window closes rather than leaking per open.
const SETTINGS_BUDGET: Duration = Duration::from_millis(500);

fn window_backdrop(snapshot: &SettingsSnapshot) -> flamewm_ui_x11::backdrop::WindowBackdrop {
    let (opacity, blur) = flamewm_ui_core::glass::surface_opacity_blur(snapshot);
    let (opacity_percent, blur_percent) =
        flamewm_ui_core::glass::window_backdrop_material(snapshot, opacity, blur);
    flamewm_ui_x11::backdrop::WindowBackdrop {
        wallpaper: flamewm_ui_x11::backdrop::desktop_source(
            snapshot,
            &flamewm_api::paths::workspace_packaged_root(),
        ),
        opacity_percent,
        blur_percent,
    }
}

/// Exclusive phase of the window's single sampler generation.
///
/// These three states are the only mutually exclusive ones: a live
/// generation, a gated respawn, or a permanently failed wake socket.
/// Painted-sample evidence (`SamplerOwner::accepted`) and the per-generation
/// `exiting` flag are independent of the phase and stay outside it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SamplerPhase {
    Running,
    Retrying,
    Terminal,
}

/// One typed owner for the sampler's exclusive phase and its retry episode.
///
/// The join handle, the phase, the retry gate stamp and the sleeper count
/// move together through explicit transitions (`spawn_ok`, `spawn_err`,
/// `died`, `terminal`), so no reader can observe a handle without its phase
/// or a retry without its backoff. The sleeper count is an `Arc` because the
/// detached sleeper thread releases its own slot before writing the wake
/// byte (see `schedule_retry_wake`).
struct SamplerLifecycle {
    phase: SamplerPhase,
    handle: Option<std::thread::JoinHandle<()>>,
    last_attempt: Option<Instant>,
    /// Pending one-shot sleeper threads (0 or 1), shared with the sleeper,
    /// which releases its slot before writing the wake byte. A count rather
    /// than a bool cannot be cleared early by a stale non-sleeper byte.
    sleepers: Arc<AtomicUsize>,
}

impl SamplerLifecycle {
    fn new() -> Self {
        Self {
            phase: SamplerPhase::Retrying,
            handle: None,
            last_attempt: None,
            sleepers: Arc::new(AtomicUsize::new(0)),
        }
    }
    /// Whether the once-per-`SAMPLE_INTERVAL` spawn gate is open.
    fn gate_open(&self) -> bool {
        self.last_attempt
            .is_none_or(|last| last.elapsed() >= SAMPLE_INTERVAL)
    }
    /// Records one attempt and consumes the gate.
    fn note_attempt(&mut self) {
        self.last_attempt = Some(Instant::now());
    }
    /// Remaining time to the gate deadline, measured from the attempt stamp
    /// so the spawn attempt's own duration cannot drift the retry later.
    fn retry_remaining(&self) -> Duration {
        self.last_attempt.map_or(Duration::ZERO, |last| {
            SAMPLE_INTERVAL.saturating_sub(last.elapsed())
        })
    }
    /// Arms the next retry wake if the sleeper slot is free.
    fn arm_retry(&self, writer: &UnixStream) -> bool {
        schedule_retry_wake(writer, self.retry_remaining(), &self.sleepers)
    }
    /// Whether the running generation's thread has finished. Reads `phase`
    /// so the enum, not a bare handle, is the authority.
    fn generation_finished(&self) -> bool {
        self.phase == SamplerPhase::Running
            && self
                .handle
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
    }
    fn spawn_ok(&mut self, handle: std::thread::JoinHandle<()>) {
        self.handle = Some(handle);
        self.phase = SamplerPhase::Running;
    }
    fn spawn_err(&mut self) {
        self.handle = None;
        self.phase = SamplerPhase::Retrying;
    }
    /// Drains a dead generation: returns the handle to join and leaves the
    /// owner ready to respawn.
    fn died(&mut self) -> Option<std::thread::JoinHandle<()>> {
        self.phase = SamplerPhase::Retrying;
        self.handle.take()
    }
    /// Latches the terminal wake failure: no respawn may follow.
    fn terminal(&mut self) {
        self.phase = SamplerPhase::Terminal;
        self.handle = None;
    }
}

/// Retained ingredients for (re)spawning the sampler worker, kept for the
/// window's life so a transient thread-exhaustion at startup can recover on a
/// later wake drain, and so a sampler that panics mid-run can be respawned the
/// same way instead of leaving a stale table forever. Retaining the snapshot
/// sender means that channel never disconnects while the window lives, so
/// sampler death is detected via `JoinHandle::is_finished` in the wake drain
/// (the worker's `WakeOnDrop` write guarantees that drain runs), not via
/// `TryRecvError::Disconnected`.
struct SamplerSpawn {
    sender: mpsc::SyncSender<model::Snapshot>,
    /// Shared with the worker so a full snapshot channel can drop its stale
    /// queued entry and supersede it with the newest sample
    /// (`send_snapshot_latest`); the UI wake drain locks it only to `try_recv`.
    snapshot_rx: Arc<std::sync::Mutex<mpsc::Receiver<model::Snapshot>>>,
    result_tx: mpsc::SyncSender<String>,
    action_rx: Arc<std::sync::Mutex<mpsc::Receiver<WorkerMsg>>>,
    writer: UnixStream,
    active: Arc<AtomicBool>,
    gate: Arc<sample_gate::SampleGate>,
    hidden: Arc<AtomicBool>,
    unfocused: Arc<AtomicBool>,
    /// Set by a worker that hits a non-`WouldBlock` wake-socket write error
    /// just before breaking out: that exit is reported (via the result
    /// channel), not transient, because the same socket is retained for
    /// every respawn. Without this latch the drain would respawn the
    /// worker at the 1 s gate only for it to fail the same write again.
    /// Panics and unexpected disconnects never set it and still respawn.
    terminal_error: Arc<AtomicBool>,
    /// Cleared by `spawn_sampler` before each spawn; set by the worker's
    /// `WakeOnDrop` as its first drop action. Unlike the terminal latch this
    /// resets per generation, and unlike `JoinHandle::is_finished` it is
    /// already true in the drain its own wake byte prompts.
    exiting: Arc<AtomicBool>,
    /// Exclusive phase, join handle, retry gate stamp and sleeper count move
    /// together through this one owner (see `SamplerLifecycle`).
    lifecycle: SamplerLifecycle,
}

/// Arms the next sampler-retry wake: a detached thread sleeps `delay`, writes
/// one wake byte, and exits. The reactor loop behind
/// `run_with_controller_events_role_and_two_readable_fds` exposes no deadline
/// to this closure, and a dead sampler sends no sample wakes, so without this
/// byte a failed or gate-deferred (re)spawn would wait indefinitely for an
/// unrelated readable event (pointer events never reach the wake drain).
/// At most one sleeper is pending per retry episode (see
/// `SamplerLifecycle::sleepers`): this no-ops while `pending` is
/// nonzero, so no wake batch — sleeper or stale — can clear the dedupe
/// early and proliferate sleepers. A refused sleeper spawn schedules
/// nothing and leaves the prior wake-driven retry exactly as
/// promptless-but-safe as before. The sleeper holds only a wake-socket
/// clone, the shared count, and this bounded delay, so a window closed
/// meanwhile costs one ignored write.
fn schedule_retry_wake(writer: &UnixStream, delay: Duration, pending: &Arc<AtomicUsize>) -> bool {
    if pending.load(Ordering::Relaxed) > 0 {
        return false;
    }
    let Ok(writer) = writer.try_clone() else {
        return false;
    };
    pending.fetch_add(1, Ordering::Relaxed);
    let sleeper_pending = Arc::clone(pending);
    let spawned = std::thread::Builder::new()
        .name("flamewm-task-manager-retry-wake".into())
        .spawn(move || {
            std::thread::sleep(delay);
            // Release the slot before the byte, not after: the drain
            // this byte prompts must be able to re-arm, and no other
            // drain runs between here and the write except one an
            // unrelated byte prompts, which then accounts its own
            // replacement sleeper correctly (see the field doc).
            sleeper_pending.fetch_sub(1, Ordering::Relaxed);
            let _ = write_wake_byte(&writer);
        })
        .is_ok();
    if !spawned {
        pending.fetch_sub(1, Ordering::Relaxed);
    }
    spawned
}

pub fn run() -> Result<(), String> {
    // Settings are not needed for the first frame: paint the defaults at once and swap in the live
    // snapshot (and its window backdrop) from the wake socket when the worker answers.
    let theme = SettingsSnapshot::new(0);
    let backdrop = window_backdrop(&theme);
    let mut document = decode_document(UI)?.with_window_backdrop(backdrop);
    let (action_tx, action_rx) = mpsc::sync_channel::<WorkerMsg>(8);
    let (result_tx, result_rx) = mpsc::sync_channel::<String>(8);
    // Cloned before the UI takes the sender: the visibility handler nudges the sampler at once,
    // so a hide stops the current wait and an uncover samples immediately instead of up to 1 s later.
    let visibility_tx = action_tx.clone();
    // Retained for teardown: `gate.wake()` below releases a sampler parked on
    // the visibility condvar, but not one sleeping in `recv_timeout` on the
    // action channel (up to `UNFOCUSED_INTERVAL`), so teardown needs its own
    // sender clone to interrupt that wait; the event closure's clone is gone
    // by then. Held for `run()`'s whole life, like the other senders, so it
    // does not extend the channel's lifetime past the window.
    let shutdown_tx = action_tx.clone();
    let mut app = Application::new(theme, action_tx);
    app.paint(&mut document)?;
    let (mut reader, writer) = UnixStream::pair().map_err(|e| e.to_string())?;
    reader.set_nonblocking(true).map_err(|e| e.to_string())?;
    writer.set_nonblocking(true).map_err(|e| e.to_string())?;
    // The control-bus settings round trip runs on a worker: the window paints its default theme
    // first and the live snapshot is applied from the same wake socket as the samples.
    let (settings_tx, settings_rx) = mpsc::sync_channel::<(Instant, SettingsSnapshot)>(1);
    let settings_wake = writer.try_clone().map_err(|e| e.to_string())?;
    // Retained clone for the spawn-refusal branch below: the closure owns
    // `settings_wake`, so without this the refusal would drop it without a
    // byte and the Disconnected resolution (drop the dead receiver, keep the
    // painted defaults) would wait for the next unrelated wake. `None` on
    // clone failure keeps refusal exactly as promptless-but-safe as before.
    let settings_wake_refusal = writer.try_clone().ok();
    // A refused thread keeps the default theme and backdrop; it must not abort the window.
    let settings_worker = std::thread::Builder::new()
        .name("flamewm-taskmgr-settings".into())
        .spawn(move || {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<(Instant, SettingsSnapshot)>(1);
            // Detached on purpose: joining this thread would reintroduce the
            // unbounded connect wait. A refused spawn drops `reply_tx`, so the
            // receive below fails at once instead of waiting out the budget.
            // `try_send`, mirroring the snapshot send below: this is the only
            // send on a capacity-1 channel whose receiver lives in the outer
            // thread, so while that receiver is alive the slot is empty and
            // the send succeeds exactly as a blocking `send` would; if the
            // outer thread has already timed out and dropped the receiver
            // (or the slot were somehow full), the reply is best-effort —
            // the painted defaults stay — and this detached thread exits
            // instead of parking forever on a channel nobody will drain.
            let _ = std::thread::Builder::new()
                .name("flamewm-taskmgr-settings-io".into())
                .spawn(move || {
                    // Stamp at fetch completion: the drain compares stamps
                    // across lanes so a slower older fetch arriving later
                    // cannot overwrite a fresher snapshot (see the drain).
                    let snapshot = initial_settings();
                    let _ = reply_tx.try_send((Instant::now(), snapshot));
                });
            // An inner-thread panic disconnects `reply_rx`, so the defaults
            // below already take the normal send+wake path. This guard covers
            // the remaining exit with no wake byte (a panic in this thread,
            // or a failed send): promptness only, since the defaults were
            // painted first and the wake drain tolerates a disconnected
            // settings channel. The send cannot be `Full`: the channel at
            // the spawn site is bounded by 1 (never the 0-capacity
            // rendezvous channel, on which `try_send` always fails), this
            // thread holds the only sender, and this is its only send, so
            // the slot is necessarily empty. On failure the guard's byte
            // still prompts a drain, which then sees `Disconnected` (or,
            // for any queued snapshot, applies it) and keeps the painted
            // defaults; the live watcher path needs no channel message.
            let mut wake = WakeOnDrop {
                stream: settings_wake,
                armed: true,
                exiting: None,
            };
            let snapshot = reply_rx
                .recv_timeout(SETTINGS_BUDGET)
                .unwrap_or_else(|_| (Instant::now(), SettingsSnapshot::new(0)));
            if settings_tx.try_send(snapshot).is_ok() {
                let _ = write_wake_byte(&wake.stream);
                wake.armed = false;
            }
        });
    let settings_worker = if let Ok(worker) = settings_worker {
        // Spawn success makes the refusal branch unreachable; the closure's
        // `WakeOnDrop` covers every thread exit (normal and panic paths
        // alike), so this now-idle clone would only hold one fd for the
        // rest of `run()`'s life if retained.
        drop(settings_wake_refusal);
        Some(worker)
    } else {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        // Mirror the `WakeOnDrop` byte contract: one wake byte before
        // this clone drops, so the drain resolves the disconnected
        // settings channel (defaults already painted) promptly instead
        // of waiting for a wake of any other kind.
        if let Some(wake) = &settings_wake_refusal {
            let _ = write_wake_byte(wake);
        }
        if WARNED.set(()).is_ok() {
            eprintln!(
                "flamewm-task-manager: settings worker could not start; defaults stay in use"
            );
        }
        None
    };
    let (sender, receiver) = mpsc::sync_channel::<model::Snapshot>(1);
    let snapshot_rx = Arc::new(std::sync::Mutex::new(receiver));
    let running = Arc::new(AtomicBool::new(true));
    let active = Arc::clone(&running);
    let gate = Arc::new(sample_gate::SampleGate::default());
    let worker_gate = Arc::clone(&gate);
    // Mirrors the gate: the worker needs the state without blocking to decide whether a visibility
    // nudge means "stop now" (hidden) or "sample now" (shown).
    let hidden = Arc::new(AtomicBool::new(true));
    let worker_hidden = Arc::clone(&hidden);
    // Set by FocusLost, cleared by the first input afterwards. Selects the slower cadence.
    let unfocused = Arc::new(AtomicBool::new(false));
    let worker_unfocused = Arc::clone(&unfocused);
    let terminal_error = Arc::new(AtomicBool::new(false));
    let worker_terminal_error = Arc::clone(&terminal_error);
    let sampler_exiting = Arc::new(AtomicBool::new(false));
    let sampler_exiting_wake = Arc::clone(&sampler_exiting);
    let event_unfocused = Arc::clone(&unfocused);
    // One sampler exists only while this window is open; never a permanent desktop daemon.
    // The spawn ingredients stay in `SamplerSpawn` so a failed attempt can be retried
    // from the wake drain (see there) instead of being one-shot for the process life.
    let action_rx = Arc::new(std::sync::Mutex::new(action_rx));
    // Retained clone for the initial-spawn refusal below, mirroring
    // `settings_wake_refusal`: the spawn state owns `writer`, so without this
    // the refusal could not prompt the first wake drain (which arms the
    // gated retry timer) and would wait for an unrelated wake. `None` on
    // clone failure keeps refusal exactly as promptless-but-safe as before.
    let sampler_spawn_wake_initial = writer.try_clone().ok();
    // Cloned before `writer` moves into the sampler spawn state below.
    let settings_poll_writer = writer.try_clone().ok();
    let spawn_state = SamplerSpawn {
        sender,
        snapshot_rx: Arc::clone(&snapshot_rx),
        result_tx,
        action_rx,
        writer,
        active,
        gate: worker_gate,
        hidden: worker_hidden,
        unfocused: worker_unfocused,
        terminal_error,
        exiting: sampler_exiting,
        lifecycle: SamplerLifecycle::new(),
    };
    let spawn_sampler = |state: &SamplerSpawn| -> std::io::Result<std::thread::JoinHandle<()>> {
        let sender = state.sender.clone();
        let snapshot_rx = Arc::clone(&state.snapshot_rx);
        let result_tx = state.result_tx.clone();
        let action_rx = Arc::clone(&state.action_rx);
        let writer = state.writer.try_clone()?;
        let wake_writer = state.writer.try_clone()?;
        let active = Arc::clone(&state.active);
        let worker_gate = Arc::clone(&state.gate);
        let worker_hidden = Arc::clone(&state.hidden);
        let worker_unfocused = Arc::clone(&state.unfocused);
        let worker_terminal_error = Arc::clone(&state.terminal_error);
        let worker_exiting = Arc::clone(&state.exiting);
        // Per-generation death flag: cleared here, before the spawn, so a
        // previous generation's set in its `WakeOnDrop` drop cannot leak
        // into this one. A refused spawn leaves it clear with no live
        // worker, which the drain already represents via the empty handle.
        state.exiting.store(false, Ordering::Relaxed);
        std::thread::Builder::new()
            .name("flamewm-task-manager-sampler".into())
            .spawn(move || {
                // Any exit (panic included) writes one wake byte so the drain
                // runs, notices the death, and respawns this worker. The
                // guard sets `exiting` before that byte (see `WakeOnDrop`).
                let _wake_on_drop = WakeOnDrop {
                    stream: wake_writer,
                    armed: true,
                    exiting: Some(worker_exiting),
                };
                let mut sampler = model::Sampler::default();
                // Worker-local visible-row set (no lock needed: only this thread reads it at
                // `collect_gated` and only this thread's recv loop writes it). `None` until the
                // UI paints a non-empty viewport, preserving the all-details-needed behavior.
                let mut visible_pids: Option<HashSet<u32>> = None;
                let mut pending_results: VecDeque<String> = VecDeque::new();
                'sampler: while active.load(Ordering::Relaxed) {
                    // Obscured: sleep with no timer until uncovered. Visible: sample at once.
                    if !worker_gate.wait_visible(|| active.load(Ordering::Relaxed)) {
                        break;
                    }
                    // A hide can land between the gate check and the walk. Re-read the mirrored
                    // flag so an obscured/minimized window pays no `/proc` pass on that race.
                    if worker_hidden.load(Ordering::Relaxed) {
                        continue;
                    }
                    // Retry results an earlier full channel deferred; wake the UI again
                    // only when this turn actually delivered one. This top-of-loop retry
                    // cannot spin on a full channel: a turn is reached only via the sample
                    // deadline (1 s focused / 3 s unfocused), a distinct UI break event
                    // (refresh, focus regain, uncover), or the visibility gate, while the
                    // `Action`/`VisiblePids` wait arms stay in `recv_timeout` without
                    // re-entering here. While hidden the gate parks on its condvar with no
                    // timer, so pending results add no timed wakeups there either.
                    if flush_pending_results(&result_tx, &mut pending_results)
                        && write_wake_byte(&writer)
                    {
                        worker_terminal_error.store(true, Ordering::Relaxed);
                        queue_pending_result(&mut pending_results, SAMPLER_UNAVAILABLE.into());
                        let _ = flush_pending_results(&result_tx, &mut pending_results);
                        break;
                    }
                    // Drain, in channel order, everything queued during the previous walk (or
                    // while parked hidden, where the sleep loop never drains the channel) before
                    // this sample. Viewport updates gate it directly; a queued process operation
                    // must also run before it, not after: holding the first non-viewport message
                    // for the post-sample wait executed it one sample late and, for
                    // `RefreshNow`/`FocusRegained`, triggered a redundant extra walk. The gate
                    // and the mirrored hidden flag below remain the visibility authority, so a
                    // queued `VisibilityChanged` needs no action here beyond that recheck; the
                    // imminent sample itself fulfils a refresh/focus nudge. `execute()` still
                    // rechecks PID+start-time, so an operation whose target exited meanwhile is
                    // rejected there exactly as it was from the post-sample wait. Once teardown
                    // has begun (`active` false) a queued operation is dropped, not executed:
                    // the process is exiting, so a partial signal during shutdown is worse
                    // than none, and dropping keeps the drain (and the join) prompt.
                    loop {
                        // Bind the result so the receiver guard drops at this
                        // statement: a `match` scrutinee temporary would stay
                        // live across `execute`, the result `try_send` flush
                        // and the wake-byte write below (V25-10ae scrutinee
                        // class, as at the snapshot drain).
                        let received = action_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .try_recv();
                        match received {
                            Ok(WorkerMsg::VisiblePids(pids)) => {
                                visible_pids = Some(pids.into_iter().collect());
                            }
                            Ok(WorkerMsg::Action(command)) => {
                                if active.load(Ordering::Relaxed) {
                                    queue_pending_result(&mut pending_results, command.execute());
                                    let _ = flush_pending_results(&result_tx, &mut pending_results);
                                    if write_wake_byte(&writer) {
                                        worker_terminal_error.store(true, Ordering::Relaxed);
                                        queue_pending_result(
                                            &mut pending_results,
                                            SAMPLER_UNAVAILABLE.into(),
                                        );
                                        let _ =
                                            flush_pending_results(&result_tx, &mut pending_results);
                                        break 'sampler;
                                    }
                                }
                            }
                            Ok(
                                WorkerMsg::VisibilityChanged
                                | WorkerMsg::FocusRegained
                                | WorkerMsg::RefreshNow,
                            ) => {}
                            Err(_) => break,
                        }
                    }
                    // The drain waited on the channel, so a hide can have landed meanwhile.
                    if worker_hidden.load(Ordering::Relaxed) {
                        continue;
                    }
                    // Teardown landed during the drain: exit instead of paying
                    // one more `/proc` walk for a window that is closing. (A
                    // walk already in progress when teardown begins abandons
                    // at its next per-pid gate check; see below.)
                    if !active.load(Ordering::Relaxed) {
                        break;
                    }
                    // Gated collect: a hide landing mid-walk abandons the rest of the
                    // /proc pass instead of completing a sample that will be dropped.
                    // Teardown joins the gate for the same reason: `collect_gated`
                    // (model.rs) rechecks this closure before each pid, so folding
                    // `!active` in bounds the join wait to the pid in flight (one
                    // stat, plus due status/cmdline probes) instead of the whole
                    // /proc pass. The loop lives in model.rs; this closure is the
                    // lib-owned half of that check.
                    //
                    // Teardown-join bound per ungated segment of that walk (all in
                    // model.rs, past the entry check at its line 554; this crate
                    // cannot inject a check into those internals, so each segment
                    // must be finite on its own): the head reads (lines 560-565,
                    // five fixed small /proc files, plus the once-only /etc/passwd
                    // and auxv reads on the first sample) finish once started;
                    // the discovery scan (lines 600-615) reads no file contents,
                    // only directory names bounded by the /proc entry count; the
                    // per-pid loop (line 621) rechecks the gate before every
                    // `sample_task`, whose in-flight pid costs one stat read plus
                    // the due status/cmdline probes, all kernel-generated procfs
                    // files with no pipe, socket, lock or sleep waits; the tail
                    // (lines 640-655: retain, depth assignment, hot-set rebuild)
                    // is pure computation over the already-sampled rows. No
                    // segment waits on anything unbounded, so a teardown landing
                    // past the entry check costs at most the rest of the head,
                    // the discovery scan and the pid in flight — never the
                    // whole per-pid walk, which the gate abandons at its next
                    // iteration.
                    // Cadence is measured from the walk start, not from after it.
                    let cycle_start = std::time::Instant::now();
                    let snapshot = sampler.collect_gated(
                        &|| {
                            worker_hidden.load(Ordering::Relaxed) || !active.load(Ordering::Relaxed)
                        },
                        &|pid| visible_pids.as_ref().is_none_or(|set| set.contains(&pid)),
                    );
                    // Read before the snapshot moves into the channel: a near-exhausted machine backs
                    // off the cadence below, so the sampler stops competing with the swapping system.
                    let pressured =
                        model::under_memory_pressure(snapshot.mem_total, snapshot.mem_used);
                    // The hide can also land *during* the walk, after the flag check above. A sample
                    // completed once the window is obscured must not write the wake socket: that is
                    // the one residual reactor tick a hidden window could still cause. Drop it; the
                    // next visible sample refreshes the table and the graphs gain no hidden point.
                    // Teardown mid-walk likewise returns the default snapshot from the
                    // gate; exit here instead of queueing that empty sample.
                    if !active.load(Ordering::Relaxed) {
                        break;
                    }
                    if worker_hidden.load(Ordering::Relaxed) {
                        continue;
                    }
                    match send_snapshot_latest(&sender, &snapshot_rx, snapshot) {
                        SnapshotSend::Queued
                            if !worker_hidden.load(Ordering::Relaxed)
                                && write_wake_byte(&writer) =>
                        {
                            // Terminal for this window: the retained wake socket
                            // is the same for every respawn, so a respawn would
                            // only rewrite the failure at the 1 s gate. Latch it,
                            // report via the result lane (drained after the
                            // snapshot lane, so it overwrites the
                            // stopped/unavailable notice), and exit; the drain
                            // must not respawn.
                            worker_terminal_error.store(true, Ordering::Relaxed);
                            queue_pending_result(&mut pending_results, SAMPLER_UNAVAILABLE.into());
                            let _ = flush_pending_results(&result_tx, &mut pending_results);
                            break;
                        }
                        // Queued with its wake byte written (or suppressed by a
                        // hide landing after the check above), or Full after
                        // the drop-stale retry: either way keep the sample
                        // cadence; a wedged UI never parks the sampler.
                        SnapshotSend::Queued | SnapshotSend::Full => {}
                        // UI receiver gone: exit cleanly now instead of walking
                        // /proc for a reader that no longer exists. The
                        // WakeOnDrop byte still prompts the drain; no terminal
                        // latch (reserved for wake-write errors).
                        SnapshotSend::Disconnected => break,
                    }
                    // Sleep on the worker channel until the next sample is due: no 100 ms polling timer.
                    // A queued process operation wakes the worker at once; the sample cadence stays 1 s.
                    let base = if worker_unfocused.load(Ordering::Relaxed) {
                        UNFOCUSED_INTERVAL
                    } else {
                        SAMPLE_INTERVAL
                    };
                    let interval = model::stretched_interval(base, pressured);
                    let deadline = cycle_start + interval;
                    loop {
                        if !active.load(Ordering::Relaxed) {
                            break;
                        }
                        // The gate is the authority for visibility: never arm the 1 s channel timer
                        // while hidden, even when a queued hide message was dropped by the bounded
                        // channel. Parking here keeps an obscured window at zero timed wakeups.
                        if worker_hidden.load(Ordering::Relaxed) {
                            if !worker_gate.wait_visible(|| active.load(Ordering::Relaxed)) {
                                break 'sampler;
                            }
                            break;
                        }
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        // Only this worker ever locks the receiver, so holding the guard
                        // across the timed wait blocks nobody in the UI.
                        let received = action_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .recv_timeout(remaining);
                        match received {
                            // Process operations may block, but only on this sampler worker.
                            // The caller-selected PID/start-time pair is checked by the operation.
                            // After teardown begins the operation is dropped instead: the
                            // loop-top `active` check then exits promptly, with no result
                            // flush or wake byte for a UI that is already closing.
                            Ok(WorkerMsg::Action(command)) => {
                                if active.load(Ordering::Relaxed) {
                                    queue_pending_result(&mut pending_results, command.execute());
                                    let _ = flush_pending_results(&result_tx, &mut pending_results);
                                    if write_wake_byte(&writer) {
                                        worker_terminal_error.store(true, Ordering::Relaxed);
                                        queue_pending_result(
                                            &mut pending_results,
                                            SAMPLER_UNAVAILABLE.into(),
                                        );
                                        let _ =
                                            flush_pending_results(&result_tx, &mut pending_results);
                                        break 'sampler;
                                    }
                                }
                            }
                            // A hide interrupts the wait at once and parks with no timer; an uncover
                            // releases the same wait, so the next sample is taken now, not up to 1 s
                            // later. The gate has no clock and the graph gains no fake samples.
                            Ok(WorkerMsg::VisibilityChanged) => {
                                if worker_hidden.load(Ordering::Relaxed) {
                                    if !worker_gate.wait_visible(|| active.load(Ordering::Relaxed))
                                    {
                                        break 'sampler;
                                    }
                                    // Uncovered after a real pause: sample now. A stale show message
                                    // that arrives while already visible just leaves the wait running.
                                    break;
                                }
                            }
                            // Input after a focus loss: take the sample now instead of waiting out the
                            // slow unfocused interval.
                            Ok(WorkerMsg::FocusRegained | WorkerMsg::RefreshNow) => break,
                            // Viewport moved: record the new set and keep waiting out the
                            // deadline; the next scheduled sample applies it. The update
                            // lands on receipt, not at the deadline: `recv_timeout`
                            // returns at once for a message queued mid-walk or mid-wait,
                            // and `remaining` is recomputed against the fixed deadline
                            // above, so applying it early never extends the cadence. A
                            // set queued while parked hidden stays in the channel and is
                            // applied by the pre-sample drain on uncover, before the
                            // next walk; the sample already in flight is unaffected.
                            Ok(WorkerMsg::VisiblePids(pids)) => {
                                visible_pids = Some(pids.into_iter().collect());
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            // The UI side is gone: exit now instead of arming a final timed sleep.
                            Err(mpsc::RecvTimeoutError::Disconnected) => break 'sampler,
                        }
                    }
                }
            })
    };
    // A refused sampler thread leaves an empty table; the window still runs instead of the
    // process aborting on a spawn failure. Say so in the window at once, not only on stderr:
    // no wake byte may ever arrive to trigger the drain below. The spawn state is kept
    // for the window's life — on failure for the bounded wake-drain retry, on success
    // so a sampler that later dies can be respawned from the same ingredients (death
    // is then detected via `is_finished`, since the retained sender masks disconnect).
    // The warned flag is a resettable cell rather than a `OnceLock`, which cannot be
    // re-armed after a successful spawn.
    let mut sampler_spawn = Some(spawn_state);
    let sampler_spawn_warned = Rc::new(Cell::new(false));
    if let Some(state) = sampler_spawn.as_mut() {
        state.lifecycle.note_attempt();
        // Bind the spawn result before matching: the `&SamplerSpawn` borrow
        // must end before the arms mutate the lifecycle (scrutinee rule).
        let spawned = spawn_sampler(state);
        match spawned {
            Ok(handle) => {
                // Spawn success makes the refusal branch unreachable; drop the
                // idle clone rather than holding one fd for `run()`'s life.
                drop(sampler_spawn_wake_initial);
                state.lifecycle.spawn_ok(handle);
            }
            Err(error) => {
                // One wake byte, mirroring the settings refusal: the drain it
                // prompts finds the gate closed and arms the delayed retry wake
                // for the remaining `SAMPLE_INTERVAL`, instead of waiting for a
                // wake of any other kind — none is owed, since no sampler lives.
                if let Some(wake) = &sampler_spawn_wake_initial {
                    let _ = write_wake_byte(wake);
                }
                sampler_spawn_warned.set(true);
                eprintln!("flamewm-task-manager: sampler worker could not start: {error}");
                app.message = SAMPLER_UNAVAILABLE.into();
                let _ = app.paint(&mut document);
                state.lifecycle.spawn_err();
            }
        }
    }
    let sampler_terminal_error_wake = Arc::clone(&worker_terminal_error);
    let sampler_spawn_retry = Rc::new(RefCell::new(sampler_spawn));
    let queue = Arc::clone(&snapshot_rx);
    // Whether any snapshot reached the UI, so a disconnected sampler that never
    // sampled is reported as unavailable rather than as showing a last sample.
    let sampler_accepted = Rc::new(Cell::new(false));
    let sampler_accepted_wake = Rc::clone(&sampler_accepted);
    let window = Rc::new(RefCell::new(app));
    let event_window = Rc::clone(&window);
    let visibility_gate = Arc::clone(&gate);
    let wake_window = Rc::clone(&window);
    let wake_queue = Arc::clone(&queue);
    let incoming = Rc::new(RefCell::new(None::<SettingsSnapshot>));
    let settings_incoming = Rc::clone(&incoming);
    // Store time of the watcher snapshot in `incoming`, stamped by the
    // watcher callback beside the store. The wake drain compares it with
    // fetch-completion stamps from the initial/poll lanes so the lane that
    // fetched or stored last paints, whichever drain order the lanes'
    // wake bytes happen to produce.
    let incoming_at = Rc::new(Cell::new(None::<Instant>));
    let settings_incoming_at = Rc::clone(&incoming_at);
    // Set by the watcher callback the moment a live snapshot is stored. The detached
    // initial-settings worker may answer after that (its read started earlier, so its
    // snapshot can be older); the wake drain must then drop the initial result instead
    // of overwriting the newer live snapshot until the next settings change.
    let live_settings = Rc::new(Cell::new(false));
    let live_settings_watcher = Rc::clone(&live_settings);
    let live_settings_wake = Rc::clone(&live_settings);
    // Set by the watcher callback (or the connect failure below) the moment
    // the live route is gone for this window's life; the wake drain reads it
    // to start bounded snapshot re-polls. Poll results return over their own
    // channel because a detached poll thread cannot hold the `Rc` lanes the
    // watcher callback uses.
    let settings_watch = Rc::new(Cell::new(SettingsWatch::Live));
    let settings_watch_watcher = Rc::clone(&settings_watch);
    let settings_poll = Rc::new(SettingsPoll {
        in_flight: Arc::new(AtomicBool::new(false)),
        last: Cell::new(None),
    });
    let (settings_poll_tx, settings_poll_rx) = mpsc::sync_channel::<(Instant, SettingsSnapshot)>(1);
    // No watcher retry is possible from either failure path below and neither
    // may fail silently: the reactor polls the fd handed over here, and a
    // callback cannot swap in the different fd a reconnect would produce.
    // Retrying `on_ready` after it fails would also spin on a dead
    // connection's EOF-readable fd. Both failures instead flag the watcher
    // dead (once, in the `Err` arm) so the wake drain re-polls the snapshot
    // on a bounded cadence; the theme then follows later settings changes
    // only as fast as that poll, and stands still while the bus stays dead.
    let settings = match ControlSignalClient::connect_session_scoped(Some(IFACE_SETTINGS)) {
        Ok(signals) => {
            let fd = signals.watch().fd;
            Some((
                fd,
                Box::new(move || {
                    match signals.on_ready(|signal| {
                        if let ControlSignal::SettingsSnapshotChanged { snapshot } = signal {
                            live_settings_watcher.set(true);
                            settings_incoming_at.set(Some(Instant::now()));
                            *settings_incoming.borrow_mut() = Some(snapshot);
                        }
                    }) {
                        Ok(_) => UiWakeDrain::Keep,
                        Err(error) => {
                            static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
                            settings_watch_watcher.set(SettingsWatch::Dead);
                            if WARNED.set(()).is_ok() {
                                eprintln!(
                                    "flamewm-task-manager: settings watcher stopped: {error}; \
                                     theme follows settings only by re-poll"
                                );
                            }
                            UiWakeDrain::Retire
                        }
                    }
                }) as Box<dyn FnMut() -> UiWakeDrain>,
            ))
        }
        Err(error) => {
            settings_watch.set(SettingsWatch::Dead);
            eprintln!(
                "flamewm-task-manager: settings watcher could not start: {error}; \
                 theme follows settings only by re-poll"
            );
            None
        }
    };
    // `Option` so the wake drain drops the receiver for good on disconnect
    // (see the settings drain below) instead of polling a dead channel per wake.
    let mut settings_rx = Some(settings_rx);
    let settings_poll_rx = Some(settings_poll_rx);
    let settings_watch_wake = Rc::clone(&settings_watch);
    let incoming_at_wake = Rc::clone(&incoming_at);
    // Fetch/store stamp of the theme the wake drain last painted, from any
    // lane. A lane result stamped earlier than this was fetched (or, for
    // the watcher, stored) before the painted snapshot, so applying it
    // would repaint stale settings over fresher ones; the drain drops it
    // instead. Stamp comparison, not revision ordering, is the gate, so a
    // restarted service republishing a lower revision still applies.
    let mut theme_stamp = None::<Instant>;
    let sampler_spawn_wake = Rc::clone(&sampler_spawn_retry);
    let sampler_spawn_warned_wake = Rc::clone(&sampler_spawn_warned);
    let fd = reader.as_raw_fd();
    let outcome = run_with_controller_events_role_and_two_readable_fds(
        document,
        UiWindowConfig {
            width: WIDTH,
            height: HEIGHT,
            x: 75,
            y: 55,
            title: "FlameWM Task Manager".into(),
            identity: Some(X11WindowIdentity {
                instance: "flamewm-task-manager".into(),
                class: "flamewm-task-manager".into(),
            }),
        },
        UiWindowRole::Normal,
        fd,
        move || {
            let mut buffer = [0_u8; 128];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => return UiWakeDrain::Retire,
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // No dedupe state is cleared here: the pending
                        // sleeper releases its slot itself, just before
                        // writing its byte (see `schedule_retry_wake`),
                        // so a stale non-sleeper byte in this batch
                        // cannot clear the dedupe early and let this
                        // drain spawn a duplicate sleeper.
                        return UiWakeDrain::Keep;
                    }
                    Err(_) => return UiWakeDrain::Retire,
                }
            }
        },
        settings,
        move |event, doc| {
            let mut app = event_window.borrow_mut();
            // Input after a focus loss means the window is in use again: one nudge re-arms the
            // focused cadence and samples now. The flag swap makes this at most once per focus loss.
            if matches!(
                event,
                UiControllerEvent::Action(_) | UiControllerEvent::Key(_)
            ) && event_unfocused.swap(false, Ordering::Relaxed)
            {
                let _ = visibility_tx.try_send(WorkerMsg::FocusRegained);
            }
            match event {
                UiControllerEvent::Action(action) => app.action(action, doc),
                UiControllerEvent::Key(key) => app.key(key, doc),
                UiControllerEvent::Resized { width, height } => {
                    app.set_viewport(*height);
                    app.window = (*width as f32, *height as f32);
                    app.metrics_dirty = true;
                    app.forget_painted_rows();
                    // The core meter track width follows the window, so every lane re-emits.
                    app.core_marks_dirty = true;
                    app.paint(doc)
                }
                UiControllerEvent::Drag(_) => Ok(()),
                UiControllerEvent::FocusLost => {
                    // Visible but not in use: the sampler slows to UNFOCUSED_INTERVAL.
                    event_unfocused.store(true, Ordering::Relaxed);
                    Ok(())
                }
                UiControllerEvent::FocusGained => {
                    // Focus is back: re-arm the focused cadence and sample now instead of waiting
                    // out the slow unfocused interval. The swap keeps it at most once per loss,
                    // and the atomic alone already restores 1 s even if the nudge is dropped.
                    let regained = event_unfocused.swap(false, Ordering::Relaxed);
                    // While obscured the sampler is parked and the uncover nudge samples anyway,
                    // so a queued nudge here would only add a duplicate zero-span sample.
                    if regained && !hidden.load(Ordering::Relaxed) {
                        let _ = visibility_tx.try_send(WorkerMsg::FocusRegained);
                    }
                    Ok(())
                }
                UiControllerEvent::Visibility { obscured } => {
                    hidden.store(*obscured, Ordering::Relaxed);
                    visibility_gate.set_visible(!*obscured);
                    app.window_visible = !*obscured;
                    if !*obscured {
                        app.forget_painted_rows();
                    }
                    // Interrupt the sampler's 1 s wait: a hide parks it now, an uncover samples now.
                    let _ = visibility_tx.try_send(WorkerMsg::VisibilityChanged);
                    Ok(())
                }
            }
        },
        move |doc| {
            let mut app = wake_window.borrow_mut();
            let mut changed = false;
            // Set on accept below, but only committed to `sampler_accepted`
            // after this wake's paint succeeds: the flag must mean "a sample
            // reached the painted table", not merely "a sample was accepted
            // into app state". The same-wake disconnect branch below reads
            // this local, so its stopped/unavailable choice is unchanged.
            let mut accepted_this_wake = false;
            // Handle presence lives inside the sampler lifecycle; this view
            // borrows only for the statement so callers never hold the cell.
            let sampler_handle_live = || {
                sampler_spawn_wake
                    .borrow()
                    .as_ref()
                    .is_some_and(|state| state.lifecycle.handle.is_some())
            };
            // Sampler death (a panic mid-run, or any other exit): the retained
            // spawn state holds a snapshot sender, so the snapshot channel
            // never disconnects and cannot signal this. The worker's
            // `WakeOnDrop` write guarantees this drain runs, but not that it
            // runs after the thread reports finished: the death byte can
            // coalesce with the last sample's byte into this one drain, which
            // the read closure reaches while the dying thread is still in
            // its drop, and no second wake is then owed. `exiting` (set as
            // that drop's first action, before the byte) closes the gap:
            // either signal means no further sample can come from this
            // generation. A finished handle is joined (cannot block) to
            // report a panic once; an exiting-but-unfinished one is simply
            // dropped — detaching a thread already in its final drop, which
            // sends nothing more — rather than blocking the UI on its join.
            // The respawn path below then runs with the retained ingredients.
            // A sampler that panics on every spawn is bounded by the same
            // once-per-`SAMPLE_INTERVAL` gate as a failed spawn.
            let missing_message = if sampler_accepted_wake.get() {
                SAMPLER_STOPPED
            } else {
                SAMPLER_UNAVAILABLE
            };
            let (dead_handle, was_dead) = {
                let mut spawn = sampler_spawn_wake.borrow_mut();
                match spawn.as_mut() {
                    Some(state)
                        if state.exiting.load(Ordering::Relaxed)
                            || state.lifecycle.generation_finished() =>
                    {
                        (state.lifecycle.died(), true)
                    }
                    _ => (None, false),
                }
            };
            if let Some(worker) = dead_handle
                && worker.is_finished()
                && worker.join().is_err()
            {
                static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
                if WARNED.set(()).is_ok() {
                    eprintln!("flamewm-task-manager: sampler worker panicked");
                }
            }
            if was_dead && app.message != missing_message {
                app.message = missing_message.into();
                changed = true;
            }
            // Bounded sampler (re)spawn: while no live sampler exists, retry
            // at most once per `SAMPLE_INTERVAL`. Wake drains are driven only
            // by the wake socket and settings fd readable events the reactor
            // already polls; pointer/UI events take the event closure, not
            // this drain. Those sources can still burst, so the attempt
            // timestamp in the retained state gates retries. But a dead
            // sampler sends no sample wakes and the death wake byte was spent
            // reaching this drain, so a gate-closed restore — or a failed
            // spawn below — must arm its own next wake (`schedule_retry_wake`,
            // one pending sleeper per episode) or the retry would stall
            // until an unrelated readable event, indefinitely for a user
            // only moving the pointer over the window. A successful spawn
            // re-arms the once-per-streak log, but the honest
            // stopped/unavailable message stays until its first sample is
            // accepted (see the snapshot drain below), so a
            // respawned-but-not-yet-sampling
            // worker never paints the stale table as live.
            let sampler_missing = sampler_spawn_wake
                .borrow()
                .as_ref()
                .is_none_or(|state| state.lifecycle.handle.is_none());
            if sampler_missing {
                let pending_state = sampler_spawn_wake.borrow_mut().take();
                if let Some(mut state) = pending_state {
                    if state.terminal_error.load(Ordering::Relaxed) {
                        state.lifecycle.terminal();
                        // Reported writer failure: drop the retained state
                        // (do not restore it) so no respawn re-attempts the
                        // same dead wake socket at the 1 s gate. The honest
                        // stopped/unavailable message above stays (and the
                        // worker's result-lane report, when delivered, lands
                        // after it below). Panic/disconnect deaths never set
                        // the latch and fall through to the respawn below.
                    } else if state.lifecycle.gate_open() {
                        state.lifecycle.note_attempt();
                        // This attempt consumes the gate. A still-pending
                        // retry sleeper (count nonzero) is left alone: if
                        // the spawn below fails, `schedule_retry_wake`
                        // no-ops and that sleeper's byte retries at the
                        // gate instead of a duplicate interval sleeper.
                        // Drop any snapshot queued by the previous sampler
                        // before spawning its replacement: accepting it
                        // below would paint pre-panic data as the respawned
                        // worker's first live sample and clear the
                        // stopped/unavailable notice. No sampler is alive
                        // here (`sampler_missing` holds, and a dead handle
                        // was joined above), so this cannot discard a fresh
                        // sample from the worker about to be spawned. The
                        // drained entry stays dropped on spawn failure too:
                        // requeueing it would let the snapshot drain below
                        // accept it in this same wake, clearing the notice
                        // just set above and flipping later wakes to the
                        // "stopped, showing the last sample" message on the
                        // strength of a sample never legitimately accepted.
                        let _ = wake_queue
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .try_recv();
                        let spawned = spawn_sampler(&state);
                        match spawned {
                            Ok(handle) => {
                                state.lifecycle.spawn_ok(handle);
                                sampler_spawn_warned_wake.set(false);
                                // `sampler_accepted` is deliberately not reset:
                                // it records whether the painted table holds a
                                // sample, which a respawn alone does not change.
                                if app.message != missing_message {
                                    app.message = missing_message.into();
                                    changed = true;
                                }
                            }
                            Err(error) => {
                                if !sampler_spawn_warned_wake.get() {
                                    sampler_spawn_warned_wake.set(true);
                                    eprintln!(
                                        "flamewm-task-manager: sampler worker could not start: {error}"
                                    );
                                }
                                if app.message != missing_message {
                                    app.message = missing_message.into();
                                    changed = true;
                                }
                                // The death/trigger byte is spent and no
                                // sampler lives to send the next one: arm the
                                // retry wake for the remaining interval to
                                // this attempt's gate deadline (the stamp
                                // just above), not a full interval slept from
                                // here, so the spawn attempt's own duration
                                // cannot drift the retry later each cycle.
                                state.lifecycle.spawn_err();
                                let _ = state.lifecycle.arm_retry(&state.writer);
                            }
                        }
                        // Restore the retained ingredients in every non-terminal
                        // case, a successful respawn included: the next death
                        // needs them again, and dropping them here would strand
                        // the lifecycle in `Retrying` with no spawn state.
                        *sampler_spawn_wake.borrow_mut() = Some(state);
                    } else {
                        // Gate closed: arm the retry wake for the remaining
                        // interval (once per episode) so this restore does
                        // not depend on a further unrelated wake arriving.
                        // A zero remainder (the gate opened between the check
                        // above and here) still schedules: the sleeper fires
                        // at once and that drain retries, instead of stranding
                        // the restore with no wake owed.
                        let _ = state.lifecycle.arm_retry(&state.writer);
                        *sampler_spawn_wake.borrow_mut() = Some(state);
                    }
                }
            }
            // Drain the initial result even when superseded so it is never reconsidered,
            // but apply it only if no live watcher snapshot has been stored yet.
            // Disconnected means the settings worker and its sender are gone
            // (normal exit after its one send, spawn failure, or panic): keep
            // the defaults/live snapshot already in place, and drop the
            // receiver so later wakes never poll the dead channel again.
            let settings_received = settings_rx
                .as_ref()
                .map(std::sync::mpsc::Receiver::try_recv);
            match settings_received {
                Some(Ok((stamp, snapshot))) => {
                    if !live_settings_wake.get()
                        && theme_stamp.is_none_or(|painted| stamp >= painted)
                    {
                        doc.request_window_backdrop(Some(window_backdrop(&snapshot)));
                        app.theme = snapshot;
                        app.theme_dirty = true;
                        changed = true;
                        theme_stamp = Some(stamp);
                    }
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    settings_rx = None;
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) | None => {}
            }
            if let Some(theme) = incoming.borrow_mut().take() {
                let stamp = incoming_at_wake.take();
                // The watcher callback stamps before storing (see its
                // registration), so a `None` stamp here is unreachable
                // today; treat it as oldest rather than applying it
                // unconditionally over an already-painted theme.
                if theme_stamp.is_none_or(|painted| stamp.is_some_and(|s| s >= painted)) {
                    doc.request_window_backdrop(Some(window_backdrop(&theme)));
                    app.theme = theme;
                    app.theme_dirty = true;
                    changed = true;
                    if stamp.is_some() {
                        theme_stamp = stamp;
                    }
                }
            }
            // Settings re-poll after watcher death (see the watcher block):
            // a watcher still routes snapshots through `incoming` above, so
            // deposits here come only from poll threads. `initial_settings`
            // answers the revision-0 empty snapshot both when the bus is
            // unreachable and before any settings apply, so only a
            // revision-bearing snapshot that differs from the painted theme
            // is applied; a bus-down poll can never paint the defaults over
            // a live theme, and a restarted service's lower revision still
            // recovers because equality, not revision ordering, is the gate.
            // The stamp is the second gate: a poll result stamped before
            // the painted theme's stamp was fetched before that snapshot
            // existed, so it is dropped as stale even when its values
            // differ. Drained after `incoming` so a fresher poll wins over
            // a queued watcher snapshot in the same wake.
            if let Some(rx) = &settings_poll_rx {
                while let Ok((stamp, snapshot)) = rx.try_recv() {
                    if snapshot.revision > 0
                        && snapshot != app.theme
                        && theme_stamp.is_none_or(|painted| stamp >= painted)
                    {
                        doc.request_window_backdrop(Some(window_backdrop(&snapshot)));
                        app.theme = snapshot;
                        app.theme_dirty = true;
                        changed = true;
                        theme_stamp = Some(stamp);
                    }
                }
            }
            // Arm the next poll when the watcher is dead, none is in flight,
            // and the interval gate since the last attempt has opened. Wake
            // drains arrive on the sampler cadence (and on retry-sleeper
            // bytes when no sampler lives), so a dead bus costs at most one
            // detached connect attempt per interval; while the window is
            // hidden no drain runs and polling pauses with it. The attempt
            // stamp is taken before the spawn so a refused spawn is gated
            // like any other attempt instead of spinning per wake.
            // There is deliberately no watchdog clearing the latch while
            // its thread stays parked in `initial_settings`: the only
            // resets are the guard drop and the refused-spawn store
            // below, so a connect that never returns leaves at most one
            // parked thread per process life and the theme standing
            // still — the same state as a dead watcher with no recovery.
            // A replacement poll would repeat the identical connect to
            // the same session-bus address, so a second parked thread
            // would add no recovery path the first does not already have.
            if settings_watch_wake.get() == SettingsWatch::Dead
                && !settings_poll.in_flight.load(Ordering::Relaxed)
                && settings_poll
                    .last
                    .get()
                    .is_none_or(|last| last.elapsed() >= SETTINGS_REPOLL_INTERVAL)
                && let Some(poll_writer) = &settings_poll_writer
                && let Ok(stream) = poll_writer.try_clone()
            {
                settings_poll.last.set(Some(Instant::now()));
                settings_poll.in_flight.store(true, Ordering::Relaxed);
                let poll_tx = settings_poll_tx.clone();
                let in_flight = Arc::clone(&settings_poll.in_flight);
                let spawned = std::thread::Builder::new()
                    .name("flamewm-taskmgr-settings-repoll".into())
                    .spawn(move || {
                        let _guard = SettingsPollGuard { stream, in_flight };
                        let snapshot = initial_settings();
                        let _ = poll_tx.try_send((Instant::now(), snapshot));
                    })
                    .is_ok();
                if !spawned {
                    settings_poll.in_flight.store(false, Ordering::Relaxed);
                }
            }
            loop {
                // `snapshot_rx` is a leaf lock: acquired alone here (the spawn
                // `RefCell` borrows above are statements, already dropped),
                // never nested with `action_rx` or any UI `RefCell`, and the
                // worker only ever locks it alone in `send_snapshot_latest`.
                // Binding the result drops the guard at this statement, so it
                // is not held across `accept` below — a scrutinee temporary
                // would live for the whole `match`, delaying the sampler's
                // drop-stale retry. Poison recovers via `into_inner`, as at
                // every other receiver lock in this file.
                let received = wake_queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .try_recv();
                match received {
                    // No viewport-generation check on apply, deliberately: a resize
                    // landing while this sample was walking cannot mis-index it.
                    // The snapshot is self-consistent (its processes carry the
                    // pid+start identities the rebuilt hits index into), and the
                    // sampler probed detail only for the viewport painted when
                    // the walk started, so the one inaccuracy a resize can cause
                    // is stale detail on rows the new viewport just revealed:
                    // off-screen rows defer due probes as `detail_pending` with
                    // placeholder user/command (model.rs), never another
                    // process's data, and the resize paint's `VisiblePids` update
                    // (applied by the sampler in channel order, last one wins)
                    // makes the next sample read them. A shrink symmetrically
                    // wastes at most the in-flight walk's probes for rows no
                    // longer shown. Dropping the whole sample over a generation
                    // mismatch would also discard its viewport-independent
                    // CPU/memory/network data, so apply-and-lag-detail is the
                    // correct bound in both resize directions.
                    Ok(snapshot) => {
                        app.accept(snapshot);
                        accepted_this_wake = true;
                        // A live sample supersedes the stopped/unavailable
                        // notice of a dead or not-yet-started sampler. A
                        // terminally failed sampler's already-queued sample
                        // is not live, so keep the notice (the worker's
                        // result-lane report then overwrites it below).
                        // The same applies with no terminal latch when no
                        // live handle exists at accept time: the gate-delayed
                        // respawn path above does not drop the dead worker's
                        // queued snapshot (only an attempted spawn drops it),
                        // so accepting it here updates the table without
                        // making it live — the notice stays until the
                        // respawned worker's first sample arrives under a
                        // live handle. Statement-bound borrow, dropped
                        // before the block, per the scrutinee rule above.
                        // `exiting` is checked as well as handle presence:
                        // a dying generation's last sample was fresh when
                        // sent, but its `WakeOnDrop` may already have set
                        // the flag (and spent its byte on this very drain)
                        // while its handle still reads unfinished. Clearing
                        // on it would paint live with no later wake owed to
                        // correct it; the downgrade branch below keeps the
                        // notice instead. A finished handle implies the
                        // flag too (the drop precedes thread exit), so this
                        // subsumes an `is_finished` recheck here.
                        let sampler_live =
                            sampler_handle_live() && !sampler_exiting_wake.load(Ordering::Relaxed);
                        if sampler_live
                            && !sampler_terminal_error_wake.load(Ordering::Relaxed)
                            && (app.message == SAMPLER_STOPPED
                                || app.message == SAMPLER_UNAVAILABLE)
                        {
                            app.message.clear();
                        } else if app.message == SAMPLER_UNAVAILABLE
                            && (accepted_this_wake || sampler_accepted_wake.get())
                        {
                            // The death/respawn branch above chose UNAVAILABLE
                            // from painted evidence before this accept existed.
                            // The queued pre-death sample just accepted makes
                            // that wording false (the table now shows it), so
                            // downgrade to the stopped notice — the same
                            // accepted-this-wake choice as the disconnect
                            // branch below and the result-lane downgrade.
                            // The notice is kept, not cleared: no live
                            // generation produced this sample.
                            app.message = SAMPLER_STOPPED.into();
                        }
                        changed = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    // Unreachable while the spawn state is retained (its sender
                    // keeps the channel open; death is handled via
                    // `is_finished` above), but kept as the honest fallback if
                    // that ever changes. Keep the last table and say so once,
                    // instead of repainting nothing on every later wake. A
                    // sampler that never delivered has no last sample to show,
                    // so it stays "unavailable".
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        let stopped = if sampler_accepted_wake.get() || accepted_this_wake {
                            SAMPLER_STOPPED
                        } else {
                            SAMPLER_UNAVAILABLE
                        };
                        if app.message != stopped {
                            stopped.clone_into(&mut app.message);
                            changed = true;
                        }
                        break;
                    }
                }
            }
            while let Ok(message) = result_rx.try_recv() {
                // Per-kind staleness at this drain. Action results are
                // ungated: they report an operation this worker actually
                // executed, the worker-local pending queue dies with its
                // generation, and only results already flushed to this
                // shared channel survive — truthful whenever applied, and
                // carrying no generation tag to gate on. The terminal
                // `SAMPLER_UNAVAILABLE` report is gated like the
                // notice-clear above: a producer sets the terminal latch
                // before queueing it and then exits, so with a live handle
                // held and the latch clear, a queued report cannot come
                // from the live generation — it is a dead generation's,
                // flushed to the shared channel before its death and
                // drained only after a respawn success above replaced it.
                // Applying it would paint the dead sampler's verdict over
                // live painting state. With no live handle, or the latch
                // set, the report is current and applies as before; a
                // live generation that later fails terminally queues its
                // own report then. Statement-bound borrow, dropped before
                // the assignment, per the scrutinee rule above.
                let stale_terminal = message == SAMPLER_UNAVAILABLE
                    && sampler_handle_live()
                    && !sampler_terminal_error_wake.load(Ordering::Relaxed);
                if !stale_terminal {
                    // The snapshot lane above ran first, so a sample accepted
                    // in this wake (or painted in an earlier one) is already
                    // in the table this wake paints. A genuine terminal
                    // report must not then repaint that table as "no samples
                    // collected": downgrade it to the stopped notice the
                    // death/disconnect branches above choose from the same
                    // accepted evidence. Action results are unaffected: the
                    // snapshot accept's notice-clear only clears the two
                    // sampler constants, so a confirmation applied here,
                    // after that clear, is the final message of the wake.
                    let message = if message == SAMPLER_UNAVAILABLE
                        && (accepted_this_wake || sampler_accepted_wake.get())
                    {
                        SAMPLER_STOPPED.into()
                    } else {
                        message
                    };
                    app.message = message;
                    changed = true;
                }
            }
            if changed {
                app.paint(doc)?;
            }
            if accepted_this_wake {
                sampler_accepted_wake.set(true);
            }
            Ok(())
        },
    );
    running.store(false, Ordering::Relaxed);
    gate.wake();
    // Interrupt a visible sampler sleeping in `recv_timeout` on the action
    // channel, which the gate wake cannot reach: without this the join below
    // waits out the remainder of its 1 s/3 s cadence. Safe in every sampler
    // state: the pre-sample drain ignores `VisibilityChanged`; the timed wait
    // rechecks `active` at its loop top and exits; and a sampler that instead
    // enters `wait_visible` after this send still observes shutdown, because
    // the gate checks `keep_running` before its first wait. `try_send` on the
    // bounded channel never blocks teardown if the queue is full; a full
    // queue needs no wake regardless, because the sampler's next receive (the
    // pre-sample drain or the timed wait) returns a queued message at once,
    // both `Action` arms now drop the operation instead of executing it once
    // `running` is false, and the post-drain / wait-loop-top checks then exit
    // — at most one walk already in progress remains for the join to wait out.
    let _ = shutdown_tx.try_send(WorkerMsg::VisibilityChanged);
    let worker = sampler_spawn_retry
        .borrow_mut()
        .as_mut()
        .and_then(|state| state.lifecycle.handle.take());
    if let Some(worker) = worker {
        // A panic in the sampler must not take the process down with it; report it once.
        if worker.join().is_err() {
            static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            if WARNED.set(()).is_ok() {
                eprintln!("flamewm-task-manager: sampler worker panicked");
            }
        }
    }
    // The settings worker waits at most `SETTINGS_BUDGET` for its connect plus
    // 250 ms reply call, so this join is bounded even if the connect itself
    // stalls; a timed-out inner connect thread is detached and drops its
    // result on a closed channel when it eventually returns.
    if let Some(worker) = settings_worker
        && worker.join().is_err()
    {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if WARNED.set(()).is_ok() {
            eprintln!("flamewm-task-manager: settings worker panicked");
        }
    }
    outcome
}
