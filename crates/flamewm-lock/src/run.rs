//! Interactive lock loop: one override-redirect surface, keyboard and pointer
//! keyboard grab, PAM and power actions on worker threads, the idle screensaver,
//! and live control snapshots. Input that wakes the screen is consumed in the same turn.
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use calloop::Interest;
use flamewm_api::Rect;
use flamewm_api::display::DisplaySnapshot;
use flamewm_api::session::SessionCapabilities;
use flamewm_control_dbus::{ControlSignal, ControlSignalClient};
use flamewm_reactor::{FdAction, Reactor, ReactorHandle, WakeDeadline};
use flamewm_ui_x11::{
    ActionPhase, RuntimeImage, SurfaceConfig, SurfaceHandle, SurfaceInputMode, SurfaceRole,
    SurfaceRuntime, UiBackendError, X11WindowIdentity, run_surface_runtime_with_reactor_access,
    surface_visibility,
};

use crate::document;
use crate::native_time::{local_now, minute_timer_delay};
use crate::pam::{self, Outcome};
use crate::power::{
    self, Effect as PowerEffect, POWER_ORDER, PowerEvent, PowerState, PowerUi, PowerView,
};
use crate::preview::PreviewInput;
use crate::ribbons::{FRAME_INTERVAL, RibbonFrames};
use crate::screensaver::{Phase, Screensaver};
use crate::secret::{PasswordBuffer, push_key, wipe_keys};
use crate::wake::Waker;

mod change;
mod control_watch;
mod idle;
mod input;
mod live;
mod paint;
mod preview_mode;
mod steps;
mod surface;
mod surfaces;
mod tick;

use self::change::{
    background_changed, latest_control_snapshots, output_rects_need_rebuild, typography_changed,
};
use self::control_watch::watch_control_signals;
use self::preview_mode::preview_loop;
use self::steps::{keep_lock_step, log_after_unlock, settle};
use self::surface::{
    create_lock_surface, create_lock_surface_cheap, overlay_config, restore_surface_backgrounds,
    set_saver_coverage, show_raised, update_animated_backgrounds,
};
use crate::settings::LockSettings;
use crate::signals;
use crate::state::{Effect, Key, LockState, Status};
use crate::view::LockView;
use crate::x11::{KeyBatch, PointerState, Session};

/// Safety net for state the server does not announce: grab and stacking re-asserts, and
/// DPMS settling. It stays at 10 s and must never be lengthened: it is the only idle
/// re-assert of the keyboard grab. Screensaver phase changes have their own one-shot
/// deadline (see `LockLoop::arm_saver_deadline`) and do not wait for this interval. Keys,
/// pointer activity, control snapshots and worker results wake the reactor directly. The
/// Ribbons frame pacer adds its own wakes while the animation runs.
const SAFETY_NET: Duration = Duration::from_secs(10);
/// Minimum spacing of the grab and stacking safety nets, independent of the wake rate.
const HOUSEKEEPING: Duration = Duration::from_secs(1);
/// Preview safety net: input wakes the reactor directly; this only bounds SIGTERM and
/// a stale keymask, so the preview never needs a 50 ms polling timer.
const PREVIEW_SAFETY: Duration = Duration::from_secs(1);
/// Primary mouse button in X core numbering.
const BUTTON_PRIMARY: u32 = 1;

/// Shows the lock screen until an authentication succeeds. The caller already holds the
/// keyboard grab in `session` (see [`Session::open_grabbed`]), so no key is lost while
/// the settings load and the surfaces are built. `load_settings` runs beside the output
/// query, so two slow services cost one budget before the surfaces map, not two.
pub fn run(
    session: Session,
    load_settings: impl FnOnce() -> LockSettings + Send,
    username: &str,
) -> Result<(), String> {
    // Lock-screen probes must not reuse pre-lock backend decisions cached in this process.
    // The grab is already held by the caller, so this cannot weaken the lock boundary.
    flamewm_session_core::invalidate_session_probes();
    std::thread::scope(|scope| {
        let settings = scope.spawn(load_settings);
        let mut runtime =
            SurfaceRuntime::new().map_err(|error| format!("create UI runtime: {error:?}"))?;
        runtime.watch_root_changes();
        let (width, height) = runtime.root_geometry();
        let root = Rect::new(0, 0, width as i32, height as i32);
        let outputs = crate::session::lock_output_rects(root);
        // A panicked loader falls back to the defaults, like a timed-out service.
        let settings = settings.join().unwrap_or_default();
        lock_on(&mut runtime, &settings, username, root, outputs, session)
    })
}

/// Shows the lock UI as a settings preview: no keyboard or pointer grab, no PAM,
/// no power actions and no screensaver. Closes on the first input after the grace
/// period, or on SIGTERM.
pub fn run_preview(settings: &LockSettings, username: &str) -> Result<(), String> {
    preview_loop(settings, username, false)
}

/// Shows the Ribbons screensaver over the lock UI as a temporary preview. Same
/// dismissal as [`run_preview`]. It takes no grab, never authenticates, never changes
/// DPMS and owns no idle timer, so the real lock's idle state is untouched.
pub fn run_screensaver_preview(settings: &LockSettings, username: &str) -> Result<(), String> {
    preview_loop(settings, username, true)
}

#[derive(Clone)]
struct LockSurface {
    handle: SurfaceHandle,
    rect: Rect,
    base_background: document::SharedBackground,
}

fn lock_on(
    runtime: &mut SurfaceRuntime,
    settings: &LockSettings,
    username: &str,
    root: Rect,
    outputs: Vec<Rect>,
    session: Session,
) -> Result<(), String> {
    let outputs = if outputs.is_empty() {
        vec![root]
    } else {
        outputs
    };
    // Keep full-root coverage under the output surfaces so stale monitor geometry
    // after a layout change cannot reveal the desktop.
    //
    // First paint uses a solid theme fill: decoding and compositing the wallpaper is
    // expensive and must not stand between the grab and the first secure frame. The
    // real background is applied right after that frame through the live-settings
    // path (`live_background_dirty` is set on the loop below).
    let fallback = Some(create_lock_surface_cheap(
        runtime,
        settings,
        root,
        "FlameWM lock coverage",
    )?);
    let mut surfaces = outputs
        .iter()
        .enumerate()
        .map(|(index, rect)| {
            create_lock_surface_cheap(
                runtime,
                settings,
                *rect,
                &format!("FlameWM lock {}", index + 1),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    if surfaces.is_empty() {
        surfaces.push(create_lock_surface_cheap(
            runtime,
            settings,
            root,
            "FlameWM lock",
        )?);
    }

    let session = Rc::new(RefCell::new(session));
    let keys = Rc::new(RefCell::new(KeyBatch::default()));
    let clicks = Rc::new(RefCell::new(Vec::<String>::new()));
    let control_signals = Rc::new(RefCell::new(Vec::<ControlSignal>::new()));
    let (outcome_tx, outcome_rx) = mpsc::channel::<(u64, Outcome)>();
    let (power_tx, power_rx) = mpsc::channel::<PowerEvent>();
    let (mut wake_reader, wake_writer) =
        UnixStream::pair().map_err(|error| format!("frame pacer socket: {error}"))?;
    let frame_pacer = FramePacer::start(wake_writer)?;
    let waker = frame_pacer.waker();
    power::fetch_capabilities_on_worker(power_tx.clone(), waker.clone());
    let input_wakes = Rc::new(Cell::new(0));
    let input_activity = Rc::new(Cell::new(false));
    let reactor_wakes = Rc::new(Cell::new(0));
    let clock_due = Rc::new(Cell::new(false));
    let safety_due = Rc::new(Cell::new(false));
    let visibility_inbox = Rc::new(RefCell::new(Vec::<(SurfaceHandle, bool)>::new()));
    let mut lock = LockLoop {
        waker,
        surfaces,
        fallback,
        root,
        settings: settings.clone(),
        session: Rc::clone(&session),
        keys: Rc::clone(&keys),
        clicks: Rc::clone(&clicks),
        control_signals: Rc::clone(&control_signals),
        state: LockState::default(),
        power: PowerUi::new(SessionCapabilities::default()),
        power_tx,
        power_rx,
        shown_power: None,
        power_state_seen: PowerState::Idle,
        painted_key: None,
        settings_revision: 0,
        power_revision: 0,
        saver: Screensaver::new(settings.saver.clone()),
        frames: None,
        background_stale: false,
        next_frame: Instant::now(),
        frame_pacer,
        last_tick: Instant::now(),
        input_wakes: Rc::clone(&input_wakes),
        input_activity: Rc::clone(&input_activity),
        reactor_wakes: Rc::clone(&reactor_wakes),
        clock_due: Rc::clone(&clock_due),
        safety_due: Rc::clone(&safety_due),
        visibility_inbox: Rc::clone(&visibility_inbox),
        obscured_windows: Vec::new(),
        obscured: false,
        saver_deadline: None,
        auth_deadline: None,
        wakes: WakeBookkeeping::default(),
        last_housekeeping: Instant::now(),
        last_pointer: None,
        pending_root_geometry: None,
        pending_display_snapshot: None,
        live_typography_dirty: false,
        // The first frame painted a solid theme fill; the next turn replaces it with
        // the composed wallpaper through `sync_live_settings`.
        live_background_dirty: true,
        caps_lock: false,
        shown: None,
        ui_shown_wanted: true,
        ui_visibility_dirty: false,
        display_on_pending: false,
        display_retry_last: None,
        display_retry_at: None,
        username: username.to_string(),
        outcome_tx,
        outcome_rx,
        worker_slots: pam::WorkerSlots::new(pam::MAX_LIVE_WORKERS),
        unlocked: false,
    };
    lock.repaint(runtime);
    lock.show_surfaces(runtime)?;
    // `show_surfaces` maps, presents and flushes every surface before returning, so the solid
    // first frame is already queued on the server. Applying the real background here cannot
    // precede it and does not delay showing, and it makes the first-tick guarantee independent
    // of event delivery. The tick path stays idempotent: `sync_live_settings` clears the dirty
    // flags, so its later call returns immediately.
    lock.sync_live_settings(runtime);
    // Every output surface and the full-root fallback receive ordinary pointer events;
    // the lock's security boundary is the shared keyboard grab.

    let mut reactor = Reactor::new().map_err(|error| format!("create reactor: {error}"))?;
    // The frame cadence shares this reactor wake slot with the other idle/window timers;
    // no pacer thread and no socket byte are needed while Ribbons runs.
    lock.frame_pacer.attach(reactor.owned_wake_deadline());
    lock.saver_deadline = Some(reactor.owned_wake_deadline());
    lock.arm_saver_deadline(Instant::now());
    lock.auth_deadline = Some(reactor.owned_wake_deadline());
    lock.display_retry_at = Some(reactor.owned_wake_deadline());
    watch_control_signals(&mut reactor, control_signals);
    let key_fd = session.borrow().fd();
    // Set once a genuine (non-synthetic) XI2 raw event has been read this session. Only observed
    // raw delivery proves that motion reaches the loop as raw input; a successful XISelectEvents
    // return does not, because server-side selection errors arrive asynchronously.
    let raw_observed = Rc::new(Cell::new(false));
    let raw_reader = Rc::clone(&raw_observed);
    let input_counter = Rc::clone(&input_wakes);
    let activity_counter = Rc::clone(&input_activity);
    reactor
        .register_raw_fd_with_action(key_fd, Interest::READ, move |_, _| {
            let read = session.borrow_mut().drain_events();
            if read.any {
                input_counter.set(input_counter.get() + 1);
            }
            if read.raw_input {
                raw_reader.set(true);
            }
            if read.pointer || read.raw_input || read.keys.presses > 0 {
                activity_counter.set(true);
            }
            // The drained batch is moved key by key, then its allocation is wiped before it is freed.
            let mut incoming = read.keys.keys;
            let mut queue = keys.borrow_mut();
            for &key in &incoming {
                push_key(&mut queue.keys, key);
            }
            wipe_keys(&mut incoming);
            queue.presses += read.keys.presses;
            FdAction::Continue
        })
        .map_err(|error| format!("watch keyboard events: {error}"))?;
    wake_reader
        .set_nonblocking(true)
        .map_err(|error| format!("frame pacer socket: {error}"))?;
    let reactor_counter = Rc::clone(&reactor_wakes);
    reactor
        .register_raw_fd_with_action(wake_reader.as_raw_fd(), Interest::READ, move |_, _| {
            let mut sink = [0u8; 64];
            loop {
                match wake_reader.read(&mut sink) {
                    Ok(read) if read > 0 => reactor_counter.set(reactor_counter.get() + read),
                    _ => break,
                }
            }
            FdAction::Continue
        })
        .map_err(|error| format!("watch frame pacer: {error}"))?;
    arm_minute_clock(&reactor.handle(), Rc::clone(&clock_due))
        .map_err(|error| format!("register minute clock: {error}"))?;
    let safety_flag = Rc::clone(&safety_due);
    reactor
        .register_timer(SAFETY_NET, true, move || safety_flag.set(true))
        .map_err(|error| format!("register lock safety net: {error}"))?;

    run_surface_runtime_with_reactor_access(
        runtime,
        &mut reactor,
        move |event, _runtime| {
            // The window's VisibilityNotify verdict is server state, not user input: it must not
            // wake a dark display or reset the idle clock. The next tick applies it.
            // Each lock window reports its own verdict; the inbox keeps them keyed by handle.
            if let Some(obscured) = surface_visibility(&event) {
                visibility_inbox
                    .borrow_mut()
                    .push((event.surface, obscured));
                return Ok(());
            }
            // Power icons, the confirm strip and the Other list are action nodes; only
            // a primary press means a click. Queued here, applied in the tick.
            input_wakes.set(input_wakes.get() + 1);
            // Hover is enter, leave or a motion without a button. X sends enter and leave when a
            // window appears or stacks under a still pointer, so it is not user input once raw
            // input has been observed (raw motion then carries genuine movement). Until that
            // happens, every Hover counts: doubt keeps counting as input.
            if event.action.phase != ActionPhase::Hover || !raw_observed.get() {
                input_activity.set(true);
            }
            if event.action.phase == ActionPhase::Press && event.action.button == BUTTON_PRIMARY {
                clicks.borrow_mut().push(event.action.action);
            }
            Ok(())
        },
        |runtime| lock.tick(runtime).map_err(UiBackendError::Renderer),
    )
    .map_err(|error| format!("lock loop: {error:?}"))?;

    if lock.unlocked {
        Ok(())
    } else {
        Err("lock surface closed without authentication".to_string())
    }
}

/// Every input the lock projection reads. Equal keys mean the last paint is still current.
/// `settings_revision` and `power_revision` are bumped wherever those inputs change.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintKey {
    time: Option<crate::native_time::LocalTime>,
    password_len: usize,
    status: crate::state::Status,
    caps_lock: bool,
    settings_revision: u32,
    power_revision: u32,
}

/// Reactor wake counts the loop has consumed. A no-op reactor cycle has no new input
/// and no worker result, so it can skip sampling X, the power reducer and the clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WakeBookkeeping {
    seen_input: usize,
    seen_reactor: usize,
}

impl WakeBookkeeping {
    fn is_new(&self, input: usize, reactor: usize) -> bool {
        self.seen_input != input || self.seen_reactor != reactor
    }

    fn input_is_new(&self, input: usize) -> bool {
        self.seen_input != input
    }

    fn commit(&mut self, input: usize, reactor: usize) {
        self.seen_input = input;
        self.seen_reactor = reactor;
    }
}

struct LockLoop {
    /// Wakes the reactor from worker threads; see [`Waker`].
    waker: Waker,
    surfaces: Vec<LockSurface>,
    fallback: Option<LockSurface>,
    root: Rect,
    settings: LockSettings,
    session: Rc<RefCell<Session>>,
    keys: Rc<RefCell<KeyBatch>>,
    clicks: Rc<RefCell<Vec<String>>>,
    control_signals: Rc<RefCell<Vec<ControlSignal>>>,
    pending_display_snapshot: Option<DisplaySnapshot>,
    state: LockState,
    power: PowerUi,
    power_tx: Sender<PowerEvent>,
    power_rx: Receiver<PowerEvent>,
    shown_power: Option<PowerView>,
    /// Power state the reducer was last seen in. The power view depends only on this state and
    /// the capabilities, so a reducer event that leaves it unchanged must not bump the revision.
    power_state_seen: PowerState,
    /// Inputs of the last successful paint; `shown` is reset to `None` to force a repaint.
    painted_key: Option<PaintKey>,
    settings_revision: u32,
    power_revision: u32,
    saver: Screensaver,
    frames: Option<Vec<RibbonFrames>>,
    /// Set when the wallpaper restore was refused; the next turn outside Ribbons retries.
    background_stale: bool,
    next_frame: Instant,
    frame_pacer: FramePacer,
    last_tick: Instant,
    /// Event-driven wake counters shared with the reactor callbacks.
    input_wakes: Rc<Cell<usize>>,
    input_activity: Rc<Cell<bool>>,
    reactor_wakes: Rc<Cell<usize>>,
    clock_due: Rc<Cell<bool>>,
    safety_due: Rc<Cell<bool>>,
    /// One-shot reactor deadline for the next screensaver phase change; set after the
    /// reactor exists. `None` means no phase change is pending.
    saver_deadline: Option<WakeDeadline>,
    /// Wakes the loop when a running password check reaches `crate::state::AUTH_STILL_CHECKING`, so Escape can cancel it.
    auth_deadline: Option<WakeDeadline>,
    /// `VisibilityNotify` verdicts `(window, obscured)` from the event callback, drained by the next tick.
    visibility_inbox: Rc<RefCell<Vec<(SurfaceHandle, bool)>>>,
    /// Latest verdict per lock window, pruned to the live window set; see `apply_visibility`.
    obscured_windows: Vec<(SurfaceHandle, bool)>,
    /// Every lock window is fully obscured. Ribbons frames stop while it is set; see `set_obscured`.
    obscured: bool,
    wakes: WakeBookkeeping,
    /// Last grab/stacking safety-net pass; see [`HOUSEKEEPING`].
    last_housekeeping: Instant,
    last_pointer: Option<PointerState>,
    /// A root size change read this turn. `tick` takes it and resolves it before the outcomes.
    pending_root_geometry: Option<(u32, u32)>,
    live_typography_dirty: bool,
    live_background_dirty: bool,
    caps_lock: bool,
    shown: Option<LockView>,
    /// Wanted visibility of the lock widgets; `ui_visibility_dirty` means the document
    /// does not yet match it and the next tick retries.
    ui_shown_wanted: bool,
    ui_visibility_dirty: bool,
    /// Set when waking a dead display; the next tick retries DPMS on.
    display_on_pending: bool,
    /// Monotonic time of the last DPMS-on attempt; `None` (never tried, or reset by input) is due at once.
    display_retry_last: Option<Instant>,
    /// Reactor slot that wakes the loop for the next DPMS-on attempt; see `settle_display`.
    display_retry_at: Option<WakeDeadline>,
    username: String,
    /// Verdicts tagged with the attempt id they answer (see `LockState::attempt_is_current`).
    outcome_tx: Sender<(u64, Outcome)>,
    outcome_rx: Receiver<(u64, Outcome)>,
    /// Bounds the PAM workers that may run at once; see `pam::WorkerSlots`.
    worker_slots: std::sync::Arc<pam::WorkerSlots>,
    unlocked: bool,
}

/// Arms a one-shot wake for the next wall-clock minute boundary. Each firing re-arms from a
/// fresh clock read, so the wake stays on the boundary. A repeating timer keeps its first
/// period and drifts off the minute, which shows the old minute for up to a minute and wakes
/// the loop on times that change nothing.
fn arm_minute_clock(handle: &ReactorHandle, flag: Rc<Cell<bool>>) -> calloop::Result<()> {
    let next = handle.clone();
    handle
        .register_timer(minute_timer_delay(), move || {
            flag.set(true);
            if let Err(error) = arm_minute_clock(&next, Rc::clone(&flag)) {
                flamewm_api::diag_eprintln!("flamewm-lock: re-arm minute clock: {error}");
            }
        })
        .map(|_| ())
}

/// Ribbons frame cadence. The lock loop attaches a reactor [`WakeDeadline`], so frames
/// share the idle/window wake source: no pacer thread and no socket byte per frame.
/// The socket clone stays only for cross-thread worker results; `WakeDeadline` is
/// process-local and cannot be moved to a worker.
struct FramePacer {
    waker: Waker,
    deadline: RefCell<Option<WakeDeadline>>,
    running: Cell<bool>,
    interval: Cell<Duration>,
    /// Test-only shim for `start()` callers without a reactor; never used in production.
    #[cfg(test)]
    legacy: TestFrameWaker,
}

#[cfg(test)]
struct TestFrameWaker {
    flag: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    started: Cell<bool>,
}

#[cfg(test)]
impl TestFrameWaker {
    fn new() -> Self {
        Self {
            flag: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            started: Cell::new(false),
        }
    }

    fn start(&self, waker: Waker) {
        if self.started.replace(true) {
            return;
        }
        let flag = std::sync::Arc::clone(&self.flag);
        let _ = thread::Builder::new()
            .name("flamewm-lock-frames-test".to_string())
            .spawn(move || {
                loop {
                    let (on, changed) = &*flag;
                    let mut guard = on.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    while !*guard {
                        guard = changed
                            .wait(guard)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                    drop(guard);
                    thread::sleep(FRAME_INTERVAL);
                    // A stop during the sleep parks again instead of waking once more.
                    if !*on.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
                        continue;
                    }
                    if !waker.wake() {
                        return;
                    }
                }
            });
    }

    fn set(&self, on: bool, waker: &Waker) {
        let (flag, changed) = &*self.flag;
        *flag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = on;
        changed.notify_all();
        if on {
            self.start(waker.clone());
        }
    }
}

/// Next frame deadline while the animation runs; `None` parks dispatch without frame wakes.
fn frame_deadline(running: bool, now: Instant, interval: Duration) -> Option<Instant> {
    running.then_some(now + interval)
}

impl FramePacer {
    fn start(writer: UnixStream) -> Result<Self, String> {
        writer
            .set_nonblocking(true)
            .map_err(|error| format!("frame pacer socket: {error}"))?;
        Ok(Self {
            waker: Waker::new(writer),
            deadline: RefCell::new(None),
            running: Cell::new(false),
            interval: Cell::new(FRAME_INTERVAL),
            #[cfg(test)]
            legacy: TestFrameWaker::new(),
        })
    }

    /// Uses the reactor's shared wake slot instead of a pacer thread.
    fn attach(&self, deadline: WakeDeadline) {
        *self.deadline.borrow_mut() = Some(deadline);
        self.rearm();
    }

    /// A clone of the loop's wake socket, for cross-thread worker results.
    fn waker(&self) -> Waker {
        self.waker.clone()
    }

    fn set_running(&self, on: bool) {
        self.running.set(on);
        if self.deadline.borrow().is_some() {
            self.rearm();
        }
        #[cfg(test)]
        {
            if self.deadline.borrow().is_none() {
                self.legacy.set(on, &self.waker);
            }
        }
    }

    fn rearm(&self) {
        let at = frame_deadline(self.running.get(), Instant::now(), self.interval.get());
        if let Some(deadline) = self.deadline.borrow().as_ref() {
            deadline.set(at);
        }
    }

    /// Re-arms after a painted frame, keeping the cadence anchored to the due time.
    fn arm_next(&self, at: Instant) {
        if self.running.get()
            && let Some(deadline) = self.deadline.borrow().as_ref()
        {
            deadline.set(Some(at));
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod wake_tests {
    use super::*;

    #[test]
    fn wake_counts_are_consumed_only_by_a_full_tick() {
        let mut book = WakeBookkeeping::default();
        assert!(!book.is_new(0, 0));
        assert!(book.is_new(1, 0), "input wakes are work");
        assert!(book.is_new(0, 3), "worker wakes are work");
        assert!(book.is_new(2, 4), "several wakes coalesce into one turn");
        book.commit(2, 4);
        assert!(!book.is_new(2, 4));
        assert!(book.is_new(2, 5));
    }

    #[test]
    fn timer_flags_are_set_once_per_due_tick() {
        let clock = Cell::new(false);
        let safety = Cell::new(false);
        clock.set(true);
        assert!(clock.replace(false));
        assert!(!clock.replace(false));
        safety.set(true);
        assert!(safety.replace(false));
        assert!(!safety.replace(false));
    }

    #[test]
    fn minute_clock_arms_a_one_shot_on_the_reactor() {
        let reactor = Reactor::new().expect("reactor");
        let flag = Rc::new(Cell::new(false));
        arm_minute_clock(&reactor.handle(), Rc::clone(&flag)).expect("arm minute clock");
        assert!(
            !flag.get(),
            "the minute flag is set by the timer, not at arm time"
        );
        let delay = minute_timer_delay();
        assert!(delay > Duration::ZERO && delay <= Duration::from_secs(60));
    }

    #[test]
    fn frame_deadline_only_exists_while_animating() {
        let now = Instant::now();
        assert_eq!(frame_deadline(false, now, FRAME_INTERVAL), None);
        assert_eq!(
            frame_deadline(true, now, FRAME_INTERVAL),
            Some(now + FRAME_INTERVAL)
        );
    }

    #[test]
    fn frame_cadence_uses_reactor_deadline_without_socket_bytes() {
        let mut reactor = Reactor::new().expect("reactor");
        let (mut reader, writer) = UnixStream::pair().expect("socket pair");
        reader.set_nonblocking(true).expect("nonblocking reader");
        let pacer = FramePacer::start(writer).expect("pacer");
        pacer.attach(reactor.owned_wake_deadline());
        let due = || pacer.deadline.borrow().as_ref().and_then(WakeDeadline::get);
        assert_eq!(due(), None, "idle animation must not arm a frame wake");

        pacer.set_running(true);
        let at = due().expect("running animation arms the deadline");
        let now = Instant::now();
        assert!(at >= now + FRAME_INTERVAL / 2 && at <= now + FRAME_INTERVAL);
        let mut byte = [0u8; 1];
        assert!(
            matches!(reader.read(&mut byte), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "frame cadence must not write a socket byte"
        );

        let next = at + FRAME_INTERVAL;
        pacer.arm_next(next);
        assert_eq!(due(), Some(next));
        pacer.set_running(false);
        assert_eq!(due(), None, "stopped animation clears the deadline");
        pacer.arm_next(next);
        assert_eq!(
            due(),
            None,
            "no-op frames cannot re-arm a stopped animation"
        );
    }
}
