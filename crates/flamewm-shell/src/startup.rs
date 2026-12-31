use super::notification_host::{
    bus_retry_delay, NotificationHost, BUS_RETRY_INTERVAL, STARTUP_HEAP_TRIM_DELAY,
};
use super::*;
use std::cell::Cell;

/// Reconnect policy for the launch-feedback X observer. A lost or refused connection is retried
/// with doubling delays. The observer stops for the rest of the session only after
/// `BADGE_RETRY_LIMIT` failures in a row with no stable connection in between.
const BADGE_RETRY_BASE: Duration = Duration::from_millis(250);
const BADGE_RETRY_CAP: Duration = Duration::from_secs(30);
const BADGE_RETRY_LIMIT: u32 = 8;
/// Log prefix for the session-ending stop of the launch-feedback observer.
const BADGE_OBSERVER_ENDED: &str =
    "flamewm-shell: launch notification observer ended, launch badges stop until the next session";
/// A connection that stayed up this long starts a new failure count, so one rare drop does not
/// spend the retry budget of the next one.
const BADGE_STABLE_AFTER: Duration = Duration::from_secs(30);

type BadgeObserver = Rc<RefCell<launch_feedback::LaunchFeedback>>;
type BadgeLinkRef = Rc<RefCell<BadgeLink>>;

/// Per-turn bound on wake bytes drained when they outlive their results. The queue
/// capacity is far smaller, so this only caps pathological leftovers; the next turn
/// continues if the pipe is still readable.
const WAKE_DRAIN_SLACK: u32 = 256;

enum WakeByte {
    Byte,
    Empty,
    Closed,
}

/// Duplicate the wake pipe read end so the callback can drain debris without
/// owning (or closing) the descriptor the reactor registered. Identical semantics
/// live in flamewm-desktop/src/main.rs; the two crates cannot share a helper.
fn clone_wake_reader(fd: std::os::fd::RawFd) -> Option<std::fs::File> {
    use std::os::fd::AsFd;
    let borrowed = flamewm_reactor::BorrowedRawFd(fd);
    Some(std::fs::File::from(
        borrowed.as_fd().try_clone_to_owned().ok()?,
    ))
}

fn read_wake_byte(reader: Option<&std::fs::File>) -> WakeByte {
    use std::io::Read;
    let Some(file) = reader else {
        return WakeByte::Empty;
    };
    let mut handle = file;
    let mut byte = [0_u8; 1];
    loop {
        match handle.read(&mut byte) {
            Ok(0) => return WakeByte::Closed,
            Ok(_) => return WakeByte::Byte,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return WakeByte::Empty,
        }
    }
}

/// Owns the launch-feedback observer for the shell's lifetime.
///
/// `current` is the only owner of a live connection. The reactor fd source holds a `Weak` link
/// and no descriptor. When a connection is lost, it moves to `retired` before its source is
/// removed, and the next retry timer drops it. Dropping it inside the callback that was reading
/// it would close the fd while calloop still holds the registration.
struct BadgeLink {
    loader_root: PathBuf,
    current: Option<BadgeObserver>,
    retired: Option<BadgeObserver>,
    /// Consecutive failures without a stable connection in between.
    failures: u32,
    connected_at: Option<std::time::Instant>,
    /// Error of the initial connect, reported by the first retry.
    last_error: String,
    /// Permanent stop: no further connection attempts.
    stopped: bool,
    /// Overlay/XShape failure in the tick path: badges disabled for the session, no reconnect.
    disabled: bool,
}

impl BadgeLink {
    fn new(
        loader_root: PathBuf,
        first: Result<launch_feedback::LaunchFeedback, String>,
    ) -> BadgeLinkRef {
        // A Wayland session draws its launch feedback in the compositor (next to the pointer), so the
        // shell's X11 badge stays off there: no connection and no reconnects.
        let wayland = flamewm_session_core::is_wayland_session();
        let (current, connected_at, last_error) = match first {
            Ok(observer) => (
                Some(Rc::new(RefCell::new(observer))),
                Some(std::time::Instant::now()),
                String::new(),
            ),
            Err(_) if wayland => (None, None, String::new()),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: launch feedback unavailable: {error}");
                (None, None, error)
            }
        };
        Rc::new(RefCell::new(Self {
            loader_root,
            current,
            retired: None,
            failures: 0,
            connected_at,
            last_error,
            stopped: false,
            disabled: wayland,
        }))
    }

    /// Observer that tick and pointer queries may use: `None` while disconnected or disabled.
    fn live_observer(&self) -> Option<BadgeObserver> {
        if self.disabled {
            None
        } else {
            self.current.clone()
        }
    }
}

/// Delay before reconnect attempt `failures` (1-based), or `None` once the budget is spent.
fn badge_retry_delay(failures: u32) -> Option<Duration> {
    if failures == 0 || failures > BADGE_RETRY_LIMIT {
        return None;
    }
    let doubled = BADGE_RETRY_BASE.saturating_mul(1_u32 << (failures - 1));
    Some(doubled.min(BADGE_RETRY_CAP))
}

/// Failure count after one more failure. A connection that stayed up for `BADGE_STABLE_AFTER`
/// starts a new count, so the budget only ever covers a flapping server.
fn next_failure_count(failures: u32, lived_for: Option<Duration>) -> u32 {
    let base = if lived_for.is_some_and(|lived| lived >= BADGE_STABLE_AFTER) {
        0
    } else {
        failures
    };
    base.saturating_add(1)
}

/// Starts the link on the reactor: registers the live observer, or books the initial failure
/// and arms the first retry.
fn badge_attach(link: &BadgeLinkRef, handle: &flamewm_reactor::ReactorHandle) {
    let current = link.borrow().current.clone();
    if let Some(observer) = current {
        if let Err(error) = badge_watch(link, handle, &observer) {
            // Not registered, so dropping the observer closes nothing the reactor holds.
            link.borrow_mut().current = None;
            badge_failed(link, handle, None, &error);
        }
    } else {
        let error = link.borrow().last_error.clone();
        badge_failed(link, handle, None, &error);
    }
}

/// Registers the observer's fd. The source owns no descriptor; `current` keeps it open.
fn badge_watch(
    link: &BadgeLinkRef,
    handle: &flamewm_reactor::ReactorHandle,
    observer: &BadgeObserver,
) -> Result<(), String> {
    let fd = observer.borrow().fd();
    let weak = Rc::downgrade(link);
    let source_handle = handle.clone();
    handle
        .register_raw_fd_with_action(fd, flamewm_reactor::Interest::READ, move |_, _| match weak
            .upgrade()
        {
            Some(link) => badge_ready(&link, &source_handle),
            None => flamewm_reactor::FdAction::Remove,
        })
        .map(|_| ())
        .map_err(|error| format!("register launch observer: {error}"))
}

fn badge_ready(
    link: &BadgeLinkRef,
    handle: &flamewm_reactor::ReactorHandle,
) -> flamewm_reactor::FdAction {
    let current = link.borrow().current.clone();
    let Some(observer) = current else {
        return flamewm_reactor::FdAction::Remove;
    };
    let result = observer.borrow_mut().on_ready();
    match result {
        Ok(()) => flamewm_reactor::FdAction::Continue,
        Err(error) => {
            badge_lost(link, handle, observer, &error);
            // Returning Remove detaches the source; the observer is dropped later by a timer.
            flamewm_reactor::FdAction::Remove
        }
    }
}

/// Connection lost: retire the observer, then book the failure.
fn badge_lost(
    link: &BadgeLinkRef,
    handle: &flamewm_reactor::ReactorHandle,
    observer: BadgeObserver,
    error: &str,
) {
    let lived_for = {
        let mut l = link.borrow_mut();
        let lived = l.connected_at.take().map(|at| at.elapsed());
        l.current = None;
        l.retired = Some(observer);
        lived
    };
    badge_failed(link, handle, lived_for, error);
}

/// Books one failure and arms the next attempt, or stops for good once the budget is spent.
/// `lived_for` is how long a lost connection stayed up (`None` for a refused connect).
fn badge_failed(
    link: &BadgeLinkRef,
    handle: &flamewm_reactor::ReactorHandle,
    lived_for: Option<Duration>,
    error: &str,
) {
    let delay = {
        let mut l = link.borrow_mut();
        l.failures = next_failure_count(l.failures, lived_for);
        let delay = if l.disabled {
            None
        } else {
            badge_retry_delay(l.failures)
        };
        if let Some(delay) = delay {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: launch feedback reconnect {}/{BADGE_RETRY_LIMIT} in {}ms: {error}",
                l.failures,
                delay.as_millis()
            );
        } else {
            l.stopped = true;
            flamewm_api::diag_eprintln!("{BADGE_OBSERVER_ENDED}: {error}");
        }
        delay
    };
    badge_arm(link, handle, delay.unwrap_or(Duration::ZERO));
}

/// One-shot retry timer. It runs in its own dispatch, after any fd source that was reading the
/// retired observer has been removed.
fn badge_arm(link: &BadgeLinkRef, handle: &flamewm_reactor::ReactorHandle, delay: Duration) {
    let weak = Rc::downgrade(link);
    let timer_handle = handle.clone();
    let armed = handle.register_timer(delay, move || {
        if let Some(link) = weak.upgrade() {
            badge_retry(&link, &timer_handle);
        }
    });
    if let Err(error) = armed {
        // No timer means no retry. The retired observer is kept rather than dropped, because
        // its fd source may still be registered; this is the only path that keeps it.
        let mut l = link.borrow_mut();
        l.stopped = true;
        flamewm_api::diag_eprintln!("{BADGE_OBSERVER_ENDED}: arm retry: {error}");
    }
}

fn badge_retry(link: &BadgeLinkRef, handle: &flamewm_reactor::ReactorHandle) {
    let (dead, wanted, root) = {
        let mut l = link.borrow_mut();
        let dead = l.retired.take();
        let wanted = l.current.is_none() && !l.stopped && !l.disabled;
        (dead, wanted, l.loader_root.clone())
    };
    // Its fd source was removed before this timer ran, so closing the dead connection is safe.
    drop(dead);
    if !wanted {
        return;
    }
    let observer = match launch_feedback::LaunchFeedback::connect(root) {
        Ok(observer) => Rc::new(RefCell::new(observer)),
        Err(error) => {
            badge_failed(link, handle, None, &error);
            return;
        }
    };
    match badge_watch(link, handle, &observer) {
        Ok(()) => {
            let mut l = link.borrow_mut();
            l.current = Some(observer);
            l.connected_at = Some(std::time::Instant::now());
            flamewm_api::diag_eprintln!("flamewm-shell: launch feedback reconnected");
        }
        Err(error) => badge_failed(link, handle, None, &error),
    }
}

#[cfg(test)]
mod badge_link_tests {
    use super::*;

    #[test]
    fn retry_delays_double_cap_and_stop_after_the_limit() {
        assert_eq!(badge_retry_delay(1), Some(Duration::from_millis(250)));
        assert_eq!(badge_retry_delay(2), Some(Duration::from_millis(500)));
        assert_eq!(badge_retry_delay(4), Some(Duration::from_secs(2)));
        assert_eq!(badge_retry_delay(BADGE_RETRY_LIMIT), Some(BADGE_RETRY_CAP));
        assert_eq!(badge_retry_delay(0), None);
        assert_eq!(badge_retry_delay(BADGE_RETRY_LIMIT + 1), None);
    }

    #[test]
    fn total_retry_time_before_permanent_stop_is_bounded() {
        let total: Duration = (1..=BADGE_RETRY_LIMIT).filter_map(badge_retry_delay).sum();
        assert!(total <= Duration::from_secs(62), "total {total:?}");
    }

    #[test]
    fn stable_connection_starts_a_new_failure_count() {
        let stable = Some(BADGE_STABLE_AFTER);
        assert_eq!(next_failure_count(5, stable), 1);
        assert_eq!(next_failure_count(5, Some(Duration::from_secs(1))), 6);
        assert_eq!(next_failure_count(5, None), 6);
        assert_eq!(next_failure_count(0, None), 1);
    }

    #[test]
    fn flapping_server_exhausts_budget_then_stops_for_the_session() {
        let mut failures = 0;
        let mut delays = Vec::new();
        loop {
            failures = next_failure_count(failures, Some(Duration::from_secs(1)));
            match badge_retry_delay(failures) {
                Some(delay) => delays.push(delay),
                None => break,
            }
        }
        assert_eq!(delays.len(), BADGE_RETRY_LIMIT as usize);
        assert_eq!(failures, BADGE_RETRY_LIMIT + 1);
    }
}

pub(super) fn execute() -> Result<(), String> {
    flamewm_profiler::init_process("flamewm-shell");
    flamewm_debug::init_process("flamewm-shell");
    // Parse the XDG application list on a worker: the first Start or launcher open then only
    // stats the application dirs instead of reading every `.desktop` file on the UI thread.
    flamewm_applications::warm_application_catalog_in_background();
    let total = flamewm_profiler::ProfilePoint::new("shell.startup.total");
    let total_guard = total.start();
    // process entry → first panel mapped (ends at the `panel_show` block below)
    let to_panel = flamewm_profiler::ProfilePoint::new("shell.startup.to_panel");
    let to_panel_guard = to_panel.start();
    let root = flamewm_ui_x11::root_geometry().unwrap_or((0, 0));
    let bootstrap_started = std::time::Instant::now();
    // `Some(timed_out)` when the bus is offline. A bootstrap that hit its call timeout is a slow
    // but live bus, so its first retry comes sooner (see `bus_retry_link_delay`).
    let (snapshot, signal_client, bus_offline, parked) = match load_panels_bootstrap() {
        Ok((snapshot, signal_client)) => (snapshot, Some(signal_client), None, None),
        Err(failure) => {
            // Logged once. The retry timer below attaches the bus if it appears later, adopting any
            // connection the bootstrap parked instead of dialing again.
            flamewm_api::diag_eprintln!(
                "flamewm-shell: session control bus unavailable, running without it (retry backoff from {}s): {}",
                BUS_RETRY_INTERVAL.as_secs(),
                failure.message
            );
            let timed_out = bootstrap_started.elapsed() >= BOOTSTRAP_CALL_TIMEOUT;
            (
                bus_offline::offline_snapshot(root),
                None,
                Some(timed_out),
                failure.parked,
            )
        }
    };
    // The panel's first frame needs the bootstrap, not the settings snapshot: fetch the live
    // snapshot on a worker and apply it through one reactor wake once the panel is up.
    let (startup_settings_tx, startup_settings_rx) =
        std::sync::mpsc::sync_channel::<SettingsSnapshot>(1);
    let (mut settings_ready, mut settings_done) = std::os::unix::net::UnixStream::pair()
        .map_err(|error| format!("create settings wake: {error}"))?;
    settings_ready
        .set_nonblocking(true)
        .map_err(|error| format!("settings wake nonblocking: {error}"))?;
    // A refused thread leaves the defaults painted; it must never abort the shell session.
    let settings_worker = std::thread::Builder::new()
        .name("flamewm-shell-settings".into())
        .spawn(move || {
            let _ = flamewm_session_core::diagnostics::guard("shell-settings", move || {
                if let Some(snapshot) = load_startup_settings() {
                    if startup_settings_tx.try_send(snapshot).is_ok() {
                        let _ = settings_done.write(&[1]);
                    }
                }
            });
        });
    if settings_worker.is_err() {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if WARNED.set(()).is_ok() {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: settings worker could not start; defaults stay in use"
            );
        }
    }
    flamewm_ui_x11::install_default_layout_measure();
    let mut runtime = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.runtime_create");
        let _s = scope.start();
        let mut runtime =
            SurfaceRuntime::new().map_err(|error| format!("create UI runtime: {error:?}"))?;
        // The shell owns the taskbar, Start and volume tray targets for wheel ticks.
        runtime.set_node_wheel_targets(true);
        runtime
    };
    let surfaces = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.surface_create");
        let _s = scope.start();
        ShellSurfaces::create(&mut runtime, &snapshot)?
    };
    let mut start_model = start::state(snapshot.applications.clone());
    start_model.show_all_by_default = settings_projection::start_show_all_by_default(None);
    start_model.set_favorites(settings_projection::start_favorites(None));
    {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.panel_project");
        let _s = scope.start();
        project_panel_critical(
            &mut runtime,
            &surfaces,
            &snapshot,
            &start_model,
            settings_projection::taskbar_items(None),
        )?;
    }
    {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.panel_show");
        let _s = scope.start();
        for panel in surfaces.panel_handles() {
            runtime
                .show(panel)
                .map_err(|e| format!("show panel: {e:?}"))?;
        }
    }
    drop(to_panel_guard);
    let loader_root = flamewm_api::paths::workspace_packaged_root();
    // Separate X connection observes freedesktop startup notifications from
    // Flame launchers *and* compliant external launchers (Dolphin/xdg-open).
    // Failure is nonfatal: a missing X observer must not stop the desktop. The link retries
    // with bounded backoff (see `BadgeLink`) once the reactor is available.
    let badge_first = if flamewm_session_core::is_wayland_session() {
        Err(String::new())
    } else {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.launch_feedback_connect");
        let _s = scope.start();
        launch_feedback::LaunchFeedback::connect(loader_root.clone())
    };
    let badge_link = BadgeLink::new(loader_root.clone(), badge_first);
    // The notification host is built on the first loop tick after its session-bus dial lands (see
    // `notification_dial` below): its surfaces need the runtime, which only the loop holds.
    let notifications: NotificationSlot = Rc::new(RefCell::new(None));

    // Polkit agent for this session. It registers only when POLKIT_AGENT_CAN_ANSWER is set, so a
    // registered agent always has a prompt card that takes input and answers the helper.
    // Without the system bus or logind the shell runs without one.
    let polkit = if POLKIT_AGENT_CAN_ANSWER {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.polkit_connect");
        let _s = scope.start();
        let session_id = std::env::var("XDG_SESSION_ID").ok();
        match PolkitAgent::connect_system(session_id.as_deref(), "C", OnRegisterFailure::Stay) {
            Ok(agent) => Some(Rc::new(RefCell::new(agent))),
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: polkit agent disabled: {error}");
                None
            }
        }
    } else {
        flamewm_api::diag_eprintln!(
            "flamewm-shell: polkit agent not registered: no prompt answer path yet"
        );
        None
    };

    let profile_interval = profile_interval_secs();
    let profile_due = Arc::new(AtomicBool::new(false));
    let profile_flag = Arc::clone(&profile_due);

    let dispatcher = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.dispatcher_start");
        let _s = scope.start();
        match flamewm_control_dbus::MutationDispatcher::start(BusKind::Session, 64) {
            Ok(dispatcher) => Some(dispatcher),
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: mutation dispatcher unavailable; control actions will be dropped: {}",
                    error.message
                );
                None
            }
        }
    };
    let mut reactor = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.reactor_enter");
        let _s = scope.start();
        Reactor::new().map_err(|error| format!("create reactor: {error}"))?
    };
    drop(total_guard);
    // The taskbar minute wake is a reactor timer chain that the tick arms only while the clock
    // is shown (app/timers.rs `minute_chain_arm`); the flag it sets is `clock_due`.
    let clock_due = Arc::new(AtomicBool::new(false));
    let minute_handle = reactor.handle();
    // Taken here: the run call below borrows the reactor mutably, and `loader_root` moves into
    // the shell loop.
    let shell_tick_handle = reactor.handle();
    let shell_tick_icon_root = loader_root.clone();
    // One-shot (`repeat=false` drops after firing): frees the post-startup heap once,
    // 10s in. Not re-armed per tick — the recurring trim is the gated clock path.
    reactor
        .register_timer(
            STARTUP_HEAP_TRIM_DELAY,
            false,
            flamewm_ui_x11::release_free_heap,
        )
        .map_err(|error| format!("register startup heap trim: {error}"))?;

    let state = Rc::new(RefCell::new(ShellLoop::new(
        flamewm_shell::ShellRuntime::new(snapshot),
        surfaces,
        start_model,
        dispatcher,
        loader_root,
        current_exe_program(),
    )?));
    // StatusNotifier host: shares this reactor's bus source, no thread or timer.
    let bus_retry_wake = register_bus_retry_wake(&mut reactor, &state, parked)?;
    if let Some(timed_out) = bus_offline {
        arm_bus_retry(
            &reactor.handle(),
            Rc::clone(&state),
            &bus_retry_wake,
            timed_out,
        )?;
    }
    // The notification and tray hosts dial the session bus on workers and attach when their dial
    // lands, so a hung bus daemon never holds the first frame. Until a dial lands its host is absent,
    // as it is when the bus is unavailable. The tray attaches inside its dial callback; the
    // notification host is built on the next loop tick, which has the runtime.
    let notification_dial: Rc<RefCell<Option<BusDialResult>>> = Rc::new(RefCell::new(None));
    {
        let dialed = Rc::clone(&notification_dial);
        if let Err(error) = start_bus_dial(&reactor.handle(), BusKind::Session, move |_, opened| {
            *dialed.borrow_mut() = Some(opened);
        }) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: native notifications disabled (blast radius: no notifications): {error}"
            );
        }
    }
    {
        let tray_state = Rc::clone(&state);
        if let Err(error) = start_bus_dial(
            &reactor.handle(),
            BusKind::Session,
            move |handle, opened| {
                attach_tray_host(&tray_state, handle, opened);
            },
        ) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: StatusNotifier tray disabled (no tray items): {error}"
            );
        }
    }
    // The worker's answer: drain the wake socket, then install the snapshot exactly like a live
    // SettingsSnapshotChanged signal. The stream is captured so the registered fd stays open.
    let settings_state = Rc::clone(&state);
    let settings_fd = settings_ready.as_raw_fd();
    reactor
        .register_raw_fd_with_action(settings_fd, calloop::Interest::READ, move |_, _| {
            let mut buffer = [0_u8; 8];
            let mut eof = false;
            loop {
                match settings_ready.read(&mut buffer) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) if n < buffer.len() => break,
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if let Ok(snapshot) = startup_settings_rx.try_recv() {
                settings_state
                    .borrow_mut()
                    .apply_settings_snapshot(&snapshot);
            }
            // The one-shot settings worker is finished: its closed write end reads EOF forever,
            // so the fd must be unregistered or the reactor would wake on it every loop.
            if eof {
                flamewm_reactor::FdAction::Remove
            } else {
                flamewm_reactor::FdAction::Continue
            }
        })
        .map_err(|error| format!("register settings source: {error}"))?;
    if let Some(dispatcher) = state.borrow().dispatcher.as_ref() {
        let watch_fd = dispatcher.wake_fd();
        let wake_dispatcher = Arc::clone(dispatcher);
        let wake_reader = clone_wake_reader(watch_fd);
        let mutation_state = Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(watch_fd, calloop::Interest::READ, move |_, _| {
                // Byte-per-result accounting: one wake byte per queued result is the
                // steady state, but a leftover byte (an interrupted drain, a shutdown
                // remnant) can outlive its result and keep this level-triggered fd
                // readable forever. Read one byte only after the result queue drained
                // empty, and drain again after every byte, so a result pushed in
                // between is still consumed here instead of losing its wake.
                let mut slack = WAKE_DRAIN_SLACK;
                loop {
                    flamewm_shell::control_actions::drain_results_with_shell_refresh(
                        Some(&wake_dispatcher),
                        |snapshot| {
                            mutation_state
                                .borrow_mut()
                                .apply_settings_snapshot(&snapshot);
                        },
                        |snapshot| {
                            mutation_state.borrow_mut().apply_shell_refresh(snapshot);
                        },
                    );
                    if slack == 0 {
                        break;
                    }
                    match read_wake_byte(wake_reader.as_ref()) {
                        WakeByte::Byte => slack -= 1,
                        WakeByte::Empty | WakeByte::Closed => break,
                    }
                }
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| format!("register mutation result source: {error}"))?;
    }
    // J07 parent: start the helper asynchronously after panel show. The
    // parent never blocks on the helper; spawn failure is nonfatal.
    {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.helper_start");
        let _s = scope.start();
        state.borrow_mut().start_helper_after_panel();
    }
    let job_view_watch = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.job_view_provider");
        let _s = scope.start();
        state.borrow_mut().start_job_view_provider()
    };
    if let Some(watch) = job_view_watch {
        let job_state = Rc::clone(&state);
        let live_state = Rc::clone(&state);
        reactor
            .register_bus_fd(
                watch.into(),
                move || live_state.try_borrow().ok()?.job_view_bus_state(),
                move |_, _| {
                    job_state.borrow_mut().job_view_ready();
                    flamewm_reactor::FdAction::Continue
                },
            )
            .map_err(|error| format!("register KIO job progress source: {error}"))?;
    }
    let launcher_entry_watch = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.launcher_entry_provider");
        let _s = scope.start();
        state.borrow_mut().start_launcher_entry_provider()
    };
    if let Some(watch) = launcher_entry_watch {
        let launcher_state = Rc::clone(&state);
        let live_state = Rc::clone(&state);
        reactor
            .register_bus_fd(
                watch.into(),
                move || live_state.try_borrow().ok()?.launcher_entry_bus_state(),
                move |_, _| {
                    launcher_state.borrow_mut().launcher_entry_ready();
                    flamewm_reactor::FdAction::Continue
                },
            )
            .map_err(|error| format!("register Unity launcher progress source: {error}"))?;
    }
    if let Some(agent) = polkit.as_ref() {
        {
            let mut shell = state.borrow_mut();
            shell.polkit_agent = Some(Rc::clone(agent));
            shell.polkit_reactor = Some(reactor.handle());
        }
        let polkit_dialog = Rc::clone(&state.borrow().polkit_dialog);
        let redial_dialog = Rc::clone(&polkit_dialog);
        // The fd callback only records the prompt in the dialog model. The shell tick runs
        // after it in the same turn and maps the card, so the callback publishes no wake:
        // a persistent `set(now)` would keep dispatch at a zero timeout.
        attach_host(
            &reactor.handle(),
            agent,
            "polkit",
            BusKind::System,
            |agent: &PolkitAgent| agent.watch(),
            move |agent: &mut PolkitAgent| {
                agent.on_ready().map_err(|error| error.to_string())?;
                drain_polkit_prompts(agent, &polkit_dialog);
                Ok(())
            },
            Some(Box::new(
                move |agent: &Rc<RefCell<PolkitAgent>>,
                      handle: &flamewm_reactor::ReactorHandle,
                      pump: flamewm_dbus_reactor::BusPump| {
                    reconnect_polkit(agent, &redial_dialog, handle, pump)
                },
            )),
        )?;
    }
    // Bluetooth pairing agent. It registers only when BLUETOOTH_AGENT_CAN_ANSWER is set, so a
    // registered agent always has a pairing card that answers through `decide`. The first connect
    // runs on a worker (see `dial_bluetooth_agent`), so a hung BlueZ never delays startup.
    if BLUETOOTH_AGENT_CAN_ANSWER {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.bluetooth_connect");
        let _s = scope.start();
        if let Err(error) = dial_bluetooth_agent(&state, &reactor.handle()) {
            flamewm_api::diag_eprintln!("flamewm-shell: bluetooth agent disabled: {error}");
        }
    } else {
        flamewm_api::diag_eprintln!(
            "flamewm-shell: bluetooth agent not registered: no pairing card yet"
        );
    }
    let event_state = Rc::clone(&state);
    let tick_state = Rc::clone(&state);
    // Signal subscription into the same Reactor: snapshot signals apply
    // their payload directly in `mark_signal` (zero fetch); legacy
    // revision-only signals are ignored for normal refresh. The tick
    // drains applied domains once per turn.
    // The client was subscribed before the bootstrap load (see `load_panels_bootstrap`).
    if let Some(signal_client) = signal_client {
        register_signal_source(&reactor.handle(), &state, signal_client, &bus_retry_wake)?;
    }
    badge_attach(&badge_link, &reactor.handle());
    // Volume OSD and weather: the tick publishes their deadlines to the reactor wake slot.
    state.borrow_mut().attach_wake(reactor.wake_deadline());
    // First profiler window. A disabled profiler reports nothing, so the shell must not
    // keep a five-second wake for it: gate the one-shot exactly like the repeating timer.
    if flamewm_profiler::enabled() {
        let tick_profile_flag = Arc::clone(&profile_due);
        reactor
            .register_timer(Duration::from_secs(5), false, move || {
                tick_profile_flag.store(true, Ordering::Release);
            })
            .map_err(|error| format!("register profile one-shot: {error}"))?;
    }
    // Weather and IP-lookup completions: one wake per finished worker; the tick applies the result.
    {
        let result_fd = state.borrow().result_wake.fd();
        let result_reader = state.borrow().result_wake.reader();
        reactor
            .register_raw_fd_with_action(result_fd, calloop::Interest::READ, move |_, _| {
                flamewm_shell::weather_host::ResultWake::drain(&result_reader);
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| format!("register result wake source: {error}"))?;
    }
    // Canonical IconService wake FD: registered before the run loop so
    // worker completions wake the reactor; the tick drains them. A failed
    // loader keeps running without icons instead of aborting the session.
    let icon_fd = state.borrow_mut().icon_wake_fd();
    if let Some(icon_fd) = icon_fd {
        let icon_state = Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(icon_fd, calloop::Interest::READ, move |_, _| {
                if icon_state.borrow_mut().drain_icons_pending() {
                    flamewm_reactor::FdAction::Continue
                } else {
                    // The icon worker is gone and its pipe now reads EOF forever; unregistering
                    // it keeps the shell idle instead of waking on a dead fd. Placeholders stay.
                    flamewm_reactor::FdAction::Remove
                }
            })
            .map_err(|error| format!("register icon result source: {error}"))?;
    }
    if flamewm_profiler::enabled() {
        reactor
            .register_timer(Duration::from_secs(profile_interval), true, move || {
                profile_flag.store(true, Ordering::Release);
            })
            .map_err(|error| format!("register profile timer: {error}"))?;
    }
    let badge_tick = Rc::clone(&badge_link);
    // The badge is the sole owner of this slot, so its deadline is replaced exactly
    // (including `None`). A shared min-merge could only move earlier and would leave the
    // last past instant behind forever, pinning dispatch at a zero timeout.
    let badge_wake = reactor.owned_wake_deadline();
    // Notifications own their deadline (toast expiry plus the bounded icon poll). The slot
    // is private so the host can clear it when neither is pending; min-merging into the
    // shared slot could never retract an expired deadline.
    let notification_wake = reactor.owned_wake_deadline();
    // Tray-only slot: a silent dbusmenu item sends no D-Bus event, so the loop needs its own
    // one-shot wake at the layout deadline. A separate slot keeps it from clobbering the
    // shell's shared wake.
    let tray_wake = reactor.owned_wake_deadline();
    // Polkit-only slot: a prompt must fail at its own deadline even when the system bus is quiet,
    // so the loop wakes there. The tick replaces it on every turn, `None` when nothing is pending.
    let polkit_wake = reactor.owned_wake_deadline();
    let tick_polkit = polkit.clone();
    let tick_polkit_dialog = Rc::clone(&state.borrow().polkit_dialog);
    let mut notification_dnd_projected = None;
    let mut volume_tooltip_projected = None;
    let mut battery_tooltip_projected = None;
    let mut bluetooth_tooltip_projected = None;
    let mut network_tooltip_projected: Option<(flamewm_api::system::NetworkKind, String)> = None;
    let run_result = run_surface_runtime_with_reactor_access(
        &mut runtime,
        &mut reactor,
        {
            let notification_state = Rc::clone(&notifications);
            move |event: SurfaceEvent, runtime| {
                let tray = event_state.borrow().tray.clone();
                if tray
                    .as_ref()
                    .is_some_and(|host| host.borrow_mut().handle_event(&event, runtime))
                {
                    return Ok(());
                }
                // The bell is consumed here, before the router, so the centre takes the clicked
                // output from the panel surface that received the press.
                let host = notification_state.borrow().clone();
                let consumed = match host.as_ref() {
                    Some(host) => {
                        let state = event_state.borrow();
                        let origin = state.surfaces.input_output(event.surface);
                        host.borrow_mut().handle_event(
                            &event,
                            runtime,
                            state.shell.snapshot(),
                            origin.as_ref(),
                        )
                    }
                    None => false,
                };
                if consumed {
                    if event.action.action == "notification.center.clear" {
                        let mut state = event_state.borrow_mut();
                        state.shell.dispatch("context.menu.close");
                        state.apply_controls(runtime)?;
                    }
                    Ok(())
                } else {
                    event_state.borrow_mut().route_event(event, runtime)
                }
            }
        },
        {
            let tick_profile = Arc::clone(&profile_due);
            let mut readiness_reported = false;
            let tick_notifications = Rc::clone(&notifications);
            let tick_dial = Rc::clone(&notification_dial);
            let tick_handle = shell_tick_handle;
            let tick_icon_root = shell_tick_icon_root;
            move |runtime| {
                // The notification bus dial has landed: build the host now, with the runtime its
                // surfaces need, and attach it. A failure degrades to no notifications, as a failed
                // startup connect did. The dial result is taken once, so this runs at most once.
                let opened = tick_dial.borrow_mut().take();
                if let Some(opened) = opened {
                    let created = {
                        let state = tick_state.borrow();
                        NotificationHost::connect_opened(
                            runtime,
                            state.shell.snapshot(),
                            tick_icon_root.clone(),
                            opened,
                        )
                    };
                    match created {
                        Ok(Some(host)) => {
                            let host = Rc::new(RefCell::new(host));
                            match attach_notification_host(&tick_handle, &host) {
                                Ok(()) => *tick_notifications.borrow_mut() = Some(host),
                                Err(error) => flamewm_api::diag_eprintln!(
                                    "flamewm-shell: native notifications disabled (blast radius: no notifications): {error}"
                                ),
                            }
                        }
                        Ok(None) => {}
                        Err(error) => flamewm_api::diag_eprintln!(
                            "flamewm-shell: native notifications disabled (blast radius: no notifications): {error}"
                        ),
                    }
                }
                if !readiness_reported {
                    readiness_reported = true;
                    if let Err(error) = flamewm_session_core::component_reload::report_ready() {
                        flamewm_api::diag_eprintln!("flamewm-shell: component readiness: {error}");
                    }
                }
                if tick_profile.swap(false, Ordering::Acquire) {
                    let _ = flamewm_profiler::report_window();
                }
                // Expire prompts that reached their deadline before the card is synced, so the
                // dismissed prompt closes in this same turn. Replies and events go out now.
                if let Some(agent) = tick_polkit.as_ref() {
                    let mut agent = agent.borrow_mut();
                    if let Err(error) = agent.expire_due(std::time::Instant::now()) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: polkit expiry reply failed: {error}"
                        );
                    }
                    drain_polkit_prompts(&mut agent, &tick_polkit_dialog);
                    polkit_wake.set(agent.next_deadline());
                }
                let observer = badge_tick.borrow().live_observer();
                let pointer = if tick_state.borrow().needs_output_pointer() {
                    observer
                        .as_ref()
                        .and_then(|observer| observer.borrow().pointer_position())
                } else {
                    None
                };
                // A failed shell tick aborts the loop (the runner propagates the
                // tick error), so there is no next turn to re-feed the launch
                // badge. Defer the error past the badge feed/tick below: the
                // tick may already have flipped a level (e.g. game mode) whose
                // edge that feed must see in this same turn.
                let mut tick_error = None;
                {
                    // One RefCell borrow across the whole shell turn instead of
                    // re-borrowing the loop state for every step.
                    let mut state = tick_state.borrow_mut();
                    state.set_output_pointer(pointer);
                    match state.tick(runtime, &clock_due, &minute_handle) {
                        Ok(()) => {
                            // Sync failures defer like tick failures so a level
                            // flipped by the successful tick still reaches the
                            // badge feed below in this same turn.
                            let sync_result =
                                state.sync_polkit(runtime).and_then(|()| {
                                    state.sync_bluetooth(runtime)
                                });
                            match sync_result {
                                Ok(()) => {
                                    state.tick_tray(runtime);
                                    // Settle requests whose timeout passed (the wake armed for them), so
                                    // the re-arm below does not see a deadline that is already due.
                                    if let Some(host) = state.tray.clone() {
                                        host.borrow_mut().expire_timeouts();
                                    }
                                    // Re-arm from the post-tick state: a just-started request gets its wake now,
                                    // an answered or expired one clears it, so nothing pending means no wake.
                                    tray_wake.set(
                                        state
                                            .tray
                                            .as_ref()
                                            .and_then(|host| host.borrow().next_deadline()),
                                    );
                                }
                                Err(error) => tick_error = Some(error),
                            }
                        }
                        Err(error) => tick_error = Some(error),
                    }
                }
                let (volume_percent, volume_muted) = {
                    let state = tick_state.borrow();
                    let audio = &state.shell.snapshot().system.audio;
                    (audio.volume_percent, audio.muted)
                };
                let volume_state = (volume_percent, volume_muted);
                if volume_tooltip_projected != Some(volume_state) {
                    let mut projected = true;
                    let tooltip = if volume_muted {
                        "Muted".to_owned()
                    } else {
                        format!("Volume {volume_percent}%")
                    };
                    for panel in tick_state.borrow().surfaces.panel_handles() {
                        if let Err(error) = runtime.with_document(panel, |document| {
                            document.attribute("tray-volume", "title", &tooltip)
                        }) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: volume tooltip projection failed: {error:?}"
                            );
                            projected = false;
                        }
                    }
                    if projected {
                        volume_tooltip_projected = Some(volume_state);
                    }
                }
                let battery_state = {
                    let state = tick_state.borrow();
                    let power = &state.shell.snapshot().system.power;
                    (power.percent.min(100), power.state)
                };
                if battery_tooltip_projected != Some(battery_state) {
                    let mut projected = true;
                    let tooltip = match battery_state.1 {
                        flamewm_api::system::PowerState::Charging => {
                            format!("Battery: {}% (charging)", battery_state.0)
                        }
                        flamewm_api::system::PowerState::Discharging => {
                            format!("Battery: {}%", battery_state.0)
                        }
                        other => format!(
                            "Battery: {}% ({})",
                            battery_state.0,
                            crate::taskbar::status::battery::state_text(other).to_lowercase()
                        ),
                    };
                    for panel in tick_state.borrow().surfaces.panel_handles() {
                        if let Err(error) = runtime.with_document(panel, |document| {
                            document.attribute("tray-battery", "title", &tooltip)
                        }) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: battery tooltip projection failed: {error:?}"
                            );
                            projected = false;
                        }
                    }
                    if projected {
                        battery_tooltip_projected = Some(battery_state);
                    }
                }
                let bluetooth_state = {
                    let state = tick_state.borrow();
                    let bluetooth = &state.shell.snapshot().system.bluetooth;
                    (
                        bluetooth.powered,
                        bluetooth
                            .devices
                            .iter()
                            .filter(|device| device.connected)
                            .count(),
                    )
                };
                if bluetooth_tooltip_projected != Some(bluetooth_state) {
                    let mut projected = true;
                    let tooltip = format!(
                        "Bluetooth: {}, {} connected",
                        if bluetooth_state.0 { "on" } else { "off" },
                        bluetooth_state.1
                    );
                    for panel in tick_state.borrow().surfaces.panel_handles() {
                        if let Err(error) = runtime.with_document(panel, |document| {
                            document.attribute("tray-bluetooth", "title", &tooltip)
                        }) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: Bluetooth tooltip projection failed: {error:?}"
                            );
                            projected = false;
                        }
                    }
                    if projected {
                        bluetooth_tooltip_projected = Some(bluetooth_state);
                    }
                }
                let network_update = {
                    let state = tick_state.borrow();
                    let network = &state.shell.snapshot().system.network;
                    let label = if network.kind == flamewm_api::system::NetworkKind::Wireless {
                        network.label.as_str()
                    } else {
                        ""
                    };
                    let changed = network_tooltip_projected
                        .as_ref()
                        .is_none_or(|(kind, projected_label)| {
                            *kind != network.kind || projected_label.as_str() != label
                        });
                    if changed {
                        let tooltip = match network.kind {
                            flamewm_api::system::NetworkKind::Wireless => {
                                format!("Wi-Fi: {}", network.label)
                            }
                            flamewm_api::system::NetworkKind::Wired => "Ethernet".to_owned(),
                            _ => "Not connected".to_owned(),
                        };
                        Some(((network.kind, label.to_owned()), tooltip))
                    } else {
                        None
                    }
                };
                if let Some((network_state, tooltip)) = network_update {
                    let mut projected = true;
                    for panel in tick_state.borrow().surfaces.panel_handles() {
                        if let Err(error) = runtime.with_document(panel, |document| {
                            document.attribute("tray-network", "title", &tooltip)
                        }) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: network tooltip projection failed: {error:?}"
                            );
                            projected = false;
                        }
                    }
                    if projected {
                        network_tooltip_projected = Some(network_state);
                    }
                }
                let notification_host = tick_notifications.borrow().clone();
                if let Some(host) = notification_host.as_ref() {
                    let mut host = host.borrow_mut();
                    {
                        // The notification surfaces are not part of ShellSurfaces, so the
                        // centre picks up the shell's live settings here, once per revision.
                        let state = tick_state.borrow();
                        host.sync_placement(runtime, state.shell.snapshot());
                        host.sync_settings(runtime, state.settings_cache.as_ref());
                        host.set_game_mode(runtime, state.game_mode.active());
                        // A locked session counts like a fullscreen focus: new normal popups go to
                        // history only, so nothing is queued for the lock screen or an unlock burst.
                        host.set_auto_dnd(
                            state.notification_auto_dnd_enabled(),
                            state.game_mode.fullscreen_focused() || state.shell.session_locked(),
                        );
                        host.set_session_locked(runtime, state.shell.session_locked());
                    }
                    if let Err(error) = host.tick(runtime, Some(&notification_wake)) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: notification UI update failed: {error}"
                        );
                    }
                    tick_state
                        .borrow_mut()
                        .set_notifications_present(runtime, host.has_notifications());
                    let dnd = host.dnd_enabled();
                    if notification_dnd_projected != Some(dnd) {
                        let tooltip = if dnd {
                            "Notifications — Do Not Disturb on"
                        } else {
                            "Notifications — Do Not Disturb off"
                        };
                        let mut projected = true;
                        for panel in tick_state.borrow().surfaces.panel_handles() {
                            if let Err(error) = runtime.with_document(panel, |document| {
                                document.attribute("tray-notifications", "title", tooltip)
                            }) {
                                flamewm_api::diag_eprintln!(
                                    "flamewm-shell: notification tooltip projection failed: {error:?}"
                                );
                                projected = false;
                            }
                        }
                        if projected {
                            notification_dnd_projected = Some(dnd);
                        }
                    }
                }
                let badge_result = observer.as_ref().map(|observer| {
                    let state = tick_state.borrow();
                    observer
                        .borrow_mut()
                        .observe_focused_fullscreen(state.game_mode.active());
                    observer.borrow_mut().tick(
                        runtime,
                        &state.shell.snapshot().displays,
                        state.settings_cache.as_ref(),
                        std::time::Instant::now(),
                    )
                });
                let badge_next = match badge_result {
                    Some(Ok(Some(next))) => Some(next),
                    Some(Err(error)) => {
                        // An unavailable XShape/input overlay may disable the badge,
                        // but must never terminate the shell or its taskbar. Disabled is
                        // final: the fd keeps draining, no reconnect follows.
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: launch feedback disabled: {error:?}"
                        );
                        badge_tick.borrow_mut().disabled = true;
                        None
                    }
                    _ => None,
                };
                // Replace, never min-merge: this slot has one owner. An overdue instant is
                // pushed one frame out so a badge that cannot advance cannot spin the loop.
                badge_wake.set(badge_next.map(|at| {
                    let now = std::time::Instant::now();
                    if at > now {
                        at
                    } else {
                        now + std::time::Duration::from_millis(16)
                    }
                }));
                // The sections above only read plain snapshot values (volume,
                // battery, network, game mode, displays, settings), so they are
                // safe on a partially ticked state, and their tooltip/badge
                // failures are logged above. Returning the tick error aborts
                // the loop, so the skipped tick_tray re-arm and any badge wake
                // published above are never consumed by a later wait.
                // Partial-tick audit (E390): a tick that fails halfway leaves
                // the snapshot a plain older-or-newer value, never a torn
                // invariant, and every read above tolerates either: `snapshot()`
                // returns the always-initialized snapshot field, the audio,
                // power, and Bluetooth reads copy or count plain fields, the
                // network read matches on the kind enum with a wildcard arm,
                // `settings_cache` reaches consumers only as `Option<&..>`
                // (`sync_settings` returns on `None`), and `game_mode.active()`
                // is a plain flag. No read unwraps an `Option` that only a
                // successful tick would set, and none indexes a collection.
                if let Some(error) = tick_error {
                    return Err(error);
                }
                Ok(())
            }
        },
    )
    .map_err(|error| format!("surface runtime: {error:?}"));
    if let Some(agent) = polkit.as_ref() {
        if let Err(error) = agent.borrow().shutdown() {
            flamewm_api::diag_eprintln!("flamewm-shell: polkit unregister failed: {error}");
        }
    }
    // The agent joins the shell when its worker connect lands, so read the shell's slot here.
    let bluetooth = state.borrow().bluetooth_agent.clone();
    if let Some(agent) = bluetooth.as_ref() {
        if let Err(error) = agent.borrow_mut().shutdown() {
            flamewm_api::diag_eprintln!("flamewm-shell: bluetooth unregister failed: {error}");
        }
    }
    run_result
}

/// Registration gate for the polkit agent. True: the prompt card (`polkit_dialog`) takes the
/// password, and `polkit_answer` checks it through `polkit-agent-helper-1` before any success reply.
/// A registered agent that cannot answer makes pkexec wait out polkit's timeout, so keep this false
/// while either side is missing.
const POLKIT_AGENT_CAN_ANSWER: bool = true;

/// Feeds agent events to the dialog. A prompt the queue cannot hold is refused at once, so polkit
/// does not wait out its own timeout.
fn drain_polkit_prompts(
    agent: &mut PolkitAgent,
    dialog: &RefCell<flamewm_shell::polkit_dialog::PolkitDialog>,
) {
    for event in agent.take_events() {
        let cookie = match &event {
            PolkitEvent::Show(request) => Some(request.cookie.clone()),
            PolkitEvent::Dismiss(_) => None,
        };
        if dialog.borrow_mut().apply(event) {
            continue;
        }
        if let Some(cookie) = cookie {
            flamewm_api::diag_eprintln!("flamewm-shell: polkit prompt queue full; request refused");
            if let Err(error) = agent.finish(&cookie, AuthOutcome::Failed) {
                flamewm_api::diag_eprintln!("flamewm-shell: polkit reply failed: {error}");
            }
        }
    }
}

/// Parent helper program: re-exec this binary with the helper role flag so
/// no second binary or install path is required.
/// Subscribes before the bootstrap load. A signal emitted between a load and a later subscribe is
/// never delivered, so the shell would keep a stale power/system snapshot until the next change.
/// Subscribes, then loads. A failed load does not drop the subscription: `park` receives it with the
/// load's error, so the caller can keep the open connection for a later attach.
fn subscribe_then_load<S, T, E>(
    subscribe: impl FnOnce() -> Result<S, E>,
    load: impl FnOnce() -> Result<T, E>,
    park: impl FnOnce(S, E) -> E,
) -> Result<(S, T), E> {
    let subscription = subscribe()?;
    match load() {
        Ok(loaded) => Ok((subscription, loaded)),
        Err(error) => Err(park(subscription, error)),
    }
}

#[cfg(test)]
mod bootstrap_order_tests {
    use super::subscribe_then_load;
    use std::cell::RefCell;

    #[test]
    fn subscribes_before_loading() {
        let log = RefCell::new(Vec::new());
        let result = subscribe_then_load(
            || {
                log.borrow_mut().push("subscribe");
                Ok::<_, String>(7)
            },
            || {
                log.borrow_mut().push("load");
                Ok::<_, String>("snapshot")
            },
            |_, error| error,
        );
        assert_eq!(result, Ok((7, "snapshot")));
        assert_eq!(*log.borrow(), ["subscribe", "load"]);
    }

    #[test]
    fn failed_subscribe_skips_load() {
        let loaded = RefCell::new(false);
        let result: Result<(u8, u8), String> = subscribe_then_load(
            || Err("no bus".to_owned()),
            || {
                *loaded.borrow_mut() = true;
                Ok(1)
            },
            |_, error| error,
        );
        assert_eq!(result, Err("no bus".to_owned()));
        assert!(!*loaded.borrow());
    }

    #[test]
    fn failed_load_hands_the_subscription_to_park_instead_of_dropping_it() {
        // `park` is the only way the subscription leaves the helper on a failed load, so a
        // connection that is open at the bound is kept for the late attach.
        let parked = RefCell::new(None);
        let result: Result<(u8, u8), String> = subscribe_then_load(
            || Ok(5_u8),
            || Err("load timed out".to_owned()),
            |subscription, error| {
                *parked.borrow_mut() = Some(subscription);
                error
            },
        );
        assert_eq!(result, Err("load timed out".to_owned()));
        assert_eq!(*parked.borrow(), Some(5));
    }

    #[test]
    fn park_is_not_called_when_the_load_succeeds() {
        let parked = RefCell::new(false);
        let result: Result<(u8, u8), String> = subscribe_then_load(
            || Ok(5_u8),
            || Ok(6_u8),
            |_, error| {
                *parked.borrow_mut() = true;
                error
            },
        );
        assert_eq!(result, Ok((5, 6)));
        assert!(!*parked.borrow());
    }

    #[test]
    fn recovery_bootstrap_cannot_roll_back_a_delivered_settings_signal() {
        // The worker's two blocking calls finish after signals queued during the load; a slow
        // or missing service must not replace a newer snapshot already applied on the reactor.
        let delivered = flamewm_api::settings::SettingsSnapshot::new(9);
        assert!(super::bootstrap_settings_stale(
            Some(&delivered),
            &flamewm_api::settings::SettingsSnapshot::new(8)
        ));
        assert!(!super::bootstrap_settings_stale(
            Some(&delivered),
            &flamewm_api::settings::SettingsSnapshot::new(9)
        ));
        assert!(!super::bootstrap_settings_stale(
            None,
            &flamewm_api::settings::SettingsSnapshot::new(1)
        ));
    }
}

fn connect_control() -> Result<ControlClient, String> {
    let scope = flamewm_profiler::ProfilePoint::new("shell.startup.control_connect");
    let _s = scope.start();
    ControlClient::connect(BusKind::Session)
        .map_err(|error| format!("connect control session: {}", error.message))
}

/// Worker-side fetch: the bootstrap wire payload has no `Rc`, so it can cross the thread boundary.
/// The shell thread converts it with `ShellSnapshot::from_bootstrap` when the wake fires.
fn load_shell_bootstrap(
    client: &ControlClient,
) -> Result<flamewm_api::shell_bootstrap::ShellBootstrapSnapshot, String> {
    let scope = flamewm_profiler::ProfilePoint::new("shell.startup.bootstrap_call");
    let _s = scope.start();
    ShellSnapshot::fetch_bootstrap(client, Duration::from_secs(10))
}

/// Bound on the first-frame bootstrap call (was the 10 s default). Panel geometry and struts come from this
/// snapshot, so the first frame cannot be painted from defaults; a hung bus costs this long, then the offline
/// snapshot takes over and the existing bus retry chain reattaches.
const BOOTSTRAP_CALL_TIMEOUT: Duration = Duration::from_millis(1500);

/// A signal connection the startup path holds when the bus does not finish inside the first-frame
/// bound. The bus retry chain adopts it, so a late connection attaches instead of being dropped.
enum ParkedSignals {
    /// Still dialing. Taken with `PendingConnect::take` once the worker has finished.
    Dialing(flamewm_dbus_reactor::PendingConnect),
    /// Open and subscribed to every control-interface signal; only the snapshot load was pending.
    Attached(ControlSignalClient),
}

/// A first-frame bootstrap that did not finish inside `BOOTSTRAP_CALL_TIMEOUT`. `parked` carries the
/// signal connection that is still usable, when there is one.
struct BootstrapFailure {
    message: String,
    parked: Option<ParkedSignals>,
}

impl BootstrapFailure {
    fn new(message: String) -> Self {
        Self {
            message,
            parked: None,
        }
    }
}

/// Signal rules the late attach subscribes to. Exactly the members the signal source closure in
/// `register_signal_source`, `note_signal` and `mark_signal` act on; every other arm is a no-op. A new
/// arm there needs its pair here.
const CONTROL_SIGNAL_RULES: &[(&str, &str)] = &[
    (
        flamewm_control_core::IFACE_SETTINGS,
        "SettingsSnapshotChanged",
    ),
    (
        flamewm_control_core::IFACE_WINDOWS,
        "WindowsSnapshotChanged",
    ),
    (
        flamewm_control_core::IFACE_WORKSPACES,
        "WorkspacesSnapshotChanged",
    ),
    (flamewm_control_core::IFACE_PANELS, "PanelsSnapshotChanged"),
    (
        flamewm_control_core::IFACE_DISPLAYS,
        "DisplaysSnapshotChanged",
    ),
    (flamewm_control_core::IFACE_SYSTEM, "SystemSnapshotChanged"),
    (flamewm_control_core::IFACE_SYSTEM, "SystemChanged"),
    (
        flamewm_control_core::IFACE_RESOURCE_SCHEDULER,
        "StatusChanged",
    ),
    (flamewm_control_core::IFACE_ROOT, "SessionLocked"),
    (flamewm_control_core::IFACE_ROOT, "SessionUnlocked"),
    (flamewm_control_core::IFACE_ROOT, "SessionResumed"),
    (flamewm_control_core::IFACE_ROOT, "StartMenuToggleRequested"),
    (flamewm_control_core::IFACE_ROOT, "LauncherToggleRequested"),
    (
        flamewm_control_core::IFACE_ROOT,
        "TransientDismissRequested",
    ),
    (
        flamewm_control_core::IFACE_ROOT,
        "ClipboardHistoryRequested",
    ),
    (flamewm_control_core::IFACE_ROOT, "WindowSwitcherChanged"),
    (flamewm_control_core::IFACE_ROOT, "WindowPreview"),
];

/// Starts one session-bus connection on a worker. The reactor thread never runs the blocking open:
/// it waits on the result with a bound, or takes it later.
fn start_session_dial() -> Result<flamewm_dbus_reactor::PendingConnect, String> {
    flamewm_dbus_reactor::PendingConnect::start(BusKind::Session, || {})
        .map_err(|error| format!("start session bus connect: {error}"))
}

/// Time left until `deadline`, zero once it has passed.
fn budget_until(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// Startup bootstrap: control signal subscription, then only the panel snapshot. Settings are
/// fetched afterwards on a worker, so the first panel frame never waits for them.
///
/// Both connections dial at once and one deadline bounds the whole first frame: the dials, the
/// subscription and the snapshot call. The signal connection is the one the retry chain needs, so
/// when it is still open or dialing at the bound it is returned in the failure, never dropped. The
/// control connection serves only the snapshot call; it is dropped with the failure.
#[allow(clippy::result_large_err)]
fn load_panels_bootstrap() -> Result<(ShellSnapshot, ControlSignalClient), BootstrapFailure> {
    let deadline = Instant::now() + BOOTSTRAP_CALL_TIMEOUT;
    let signal_dial = start_session_dial().map_err(BootstrapFailure::new)?;
    let control_dial = start_session_dial().map_err(BootstrapFailure::new)?;
    subscribe_then_load(
        move || {
            let scope = flamewm_profiler::ProfilePoint::new("shell.startup.control_subscribe");
            let _s = scope.start();
            match signal_dial.wait_for(budget_until(deadline)) {
                Some(Ok(pump)) => ControlSignalClient::attach_scoped_signals(
                    pump,
                    CONTROL_SIGNAL_RULES,
                    budget_until(deadline),
                )
                .map_err(|error| {
                    BootstrapFailure::new(format!("subscribe control signals: {error}"))
                }),
                Some(Err(error)) => Err(BootstrapFailure::new(format!(
                    "subscribe control signals: {error}"
                ))),
                None => Err(BootstrapFailure {
                    message: "subscribe control signals: connect still pending".to_owned(),
                    parked: Some(ParkedSignals::Dialing(signal_dial)),
                }),
            }
        },
        move || {
            let pump = match control_dial.wait_for(budget_until(deadline)) {
                Some(Ok(pump)) => pump,
                Some(Err(error)) => {
                    return Err(BootstrapFailure::new(format!(
                        "connect control session: {error}"
                    )));
                }
                None => {
                    return Err(BootstrapFailure::new(
                        "connect control session: still pending".to_owned(),
                    ));
                }
            };
            let client = ControlClient::from_pump(pump);
            let scope = flamewm_profiler::ProfilePoint::new("shell.startup.bootstrap_call");
            let _s = scope.start();
            ShellSnapshot::load_within(&client, budget_until(deadline))
                .map_err(BootstrapFailure::new)
        },
        |signal_client, mut failure| {
            failure.parked = Some(ParkedSignals::Attached(signal_client));
            failure
        },
    )
    .map(|(signal_client, snapshot)| (snapshot, signal_client))
}

/// The live snapshot installed after the first frame. A failed fetch is nonfatal: the defaults
/// already projected stay in effect.
fn load_startup_settings() -> Option<SettingsSnapshot> {
    let client = connect_control().ok()?;
    fetch_settings(&client)
}

/// Control bootstrap and startup settings. Settings are not part of the bootstrap aggregate; a
/// failed settings fetch is nonfatal and leaves defaults in effect.
fn load_bootstrap_and_settings() -> Result<
    (
        flamewm_api::shell_bootstrap::ShellBootstrapSnapshot,
        Option<SettingsSnapshot>,
    ),
    String,
> {
    let client = connect_control()?;
    let snapshot = load_shell_bootstrap(&client)?;
    Ok((snapshot, fetch_settings(&client)))
}

fn fetch_settings(client: &ControlClient) -> Option<SettingsSnapshot> {
    match client.call(&flamewm_control_core::ControlRequest::GetSettings) {
        Ok(flamewm_control_core::ControlResponse::Settings(snapshot)) => Some(snapshot),
        Ok(response) => {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: GetSettings returned {response:?} (nonfatal)"
            );
            None
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: GetSettings failed (nonfatal): {}",
                error.message
            );
            None
        }
    }
}

/// First retry after a bootstrap that timed out on a slow but live bus. Short, and one-shot.
const BUS_RETRY_FAST_DELAY: Duration = Duration::from_millis(500);

/// Delay of one link of the bus retry chain. A `fast` link is the one-shot probe after a timed-out
/// bootstrap; every other link keeps the normal doubling schedule from [`bus_retry_delay`].
fn bus_retry_link_delay(attempt: u32, fast: bool) -> Duration {
    if fast {
        BUS_RETRY_FAST_DELAY
    } else {
        bus_retry_delay(attempt)
    }
}

/// Attempt after a failed link: a fast probe restarts the normal schedule at its base (0), every
/// other link saturates at `u32::MAX` instead of wrapping, and `bus_retry_delay` caps the delay.
fn bus_retry_next_attempt(attempt: u32, fast: bool) -> u32 {
    if fast {
        0
    } else {
        attempt.saturating_add(1)
    }
}

#[cfg(test)]
mod bus_retry_link_tests {
    use super::{bus_retry_link_delay, BUS_RETRY_FAST_DELAY};
    use std::time::Duration;

    #[test]
    fn fast_probe_is_half_a_second_and_the_chain_keeps_its_schedule() {
        assert_eq!(bus_retry_link_delay(0, true), Duration::from_millis(500));
        assert_eq!(bus_retry_link_delay(7, true), BUS_RETRY_FAST_DELAY);
        assert_eq!(bus_retry_link_delay(0, false), Duration::from_secs(30));
        assert_eq!(bus_retry_link_delay(1, false), Duration::from_secs(60));
    }
}

/// Arms the degraded-start bus attach retry chain at its base delay. A repeating timer would keep
/// a wake forever after the bus came back (its callback only checked a flag and returned); this
/// one-shot chain stops the moment an attach succeeds, so the recovered shell parks at zero timer
/// wakeups and any later chain starts back at [`BUS_RETRY_INTERVAL`]. `timed_out` (the bootstrap
/// hit its call timeout) arms a fast one-shot first; its failure then continues at the normal base.
fn arm_bus_retry(
    reactor: &flamewm_reactor::ReactorHandle,
    state: Rc<RefCell<ShellLoop>>,
    wake_writer: &Rc<BusRetryWakeWriter>,
    timed_out: bool,
) -> Result<(), String> {
    arm_bus_retry_attempt(reactor, state, 0, timed_out, wake_writer)
}

/// Write end of the persistent bus-retry wake pipe. The read end is registered once at startup
/// and never removed, so a fallback thread can always wake the reactor even when no timer or
/// signal source survives. `next_attempt` carries the fallback link's successor across that
/// wake: the fallback thread itself only writes one byte, so the attempt it slept out must be
/// recorded before it sleeps for the pipe callback to resume the backoff schedule instead of
/// restarting it at the base delay on every cycle. Only the reactor thread sets or reads it
/// (`spawn_bus_retry_fallback` runs before the thread is spawned), so a plain `Cell` suffices.
struct BusRetryWakeWriter {
    stream: RefCell<std::os::unix::net::UnixStream>,
    next_attempt: Cell<u32>,
    /// The signal connection the first frame parked (see `ParkedSignals`). Only the reactor thread
    /// takes or refills it, in `take_late_signal_client`.
    parked: RefCell<Option<ParkedSignals>>,
}

/// Registers the fallback wake source. Its callback is the only re-arm trigger left after a
/// one-shot registration failure terminates the timer chain: no signal source exists while the
/// bus is down, and the minute/profile wakes are not guaranteed. An idle pipe never wakes.
fn register_bus_retry_wake(
    reactor: &mut flamewm_reactor::Reactor,
    state: &Rc<RefCell<ShellLoop>>,
    parked: Option<ParkedSignals>,
) -> Result<Rc<BusRetryWakeWriter>, String> {
    let (mut ready, done) = std::os::unix::net::UnixStream::pair()
        .map_err(|error| format!("create bus retry wake: {error}"))?;
    let ready_fd = {
        use std::os::unix::io::AsRawFd;
        ready.as_raw_fd()
    };
    ready
        .set_nonblocking(true)
        .map_err(|error| format!("bus retry wake nonblocking: {error}"))?;
    let writer = Rc::new(BusRetryWakeWriter {
        stream: RefCell::new(done),
        next_attempt: Cell::new(0),
        parked: RefCell::new(parked),
    });
    let wake_state = Rc::clone(state);
    let wake_reactor = reactor.handle();
    let wake_writer = Rc::clone(&writer);
    reactor
        .register_raw_fd_with_action(ready_fd, calloop::Interest::READ, move |_, _| {
            let mut buffer = [0_u8; 8];
            let mut eof = false;
            let mut saw_data = false;
            loop {
                match ready.read(&mut buffer) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) if n < buffer.len() => {
                        saw_data = true;
                        break;
                    }
                    Ok(_) => saw_data = true,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            // A delivered wake byte re-arms once even when the write end is already gone; a
            // bare EOF carries no wake, so re-arming it would only spin: the reactor source is
            // level-triggered, so a closed write end stays readable on every loop turn.
            if saw_data || !eof {
                let attempt = wake_writer.next_attempt.get();
                if eof {
                    // Returning Remove below drops this source (and its read end) right after
                    // the callback, so a fallback thread spawned here would later write into a
                    // closed pipe and die silently. Arm only the independent timer instead.
                    if let Err(error) = arm_bus_retry_attempt(
                        &wake_reactor,
                        Rc::clone(&wake_state),
                        attempt,
                        false,
                        &wake_writer,
                    ) {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: control bus retry not armed: {error}"
                        );
                    }
                } else {
                    arm_or_spawn_bus_retry_fallback(
                        &wake_reactor,
                        Rc::clone(&wake_state),
                        &wake_writer,
                        attempt,
                    );
                }
            }
            if eof {
                flamewm_reactor::FdAction::Remove
            } else {
                flamewm_reactor::FdAction::Continue
            }
        })
        .map(|_| writer)
        .map_err(|error| format!("register bus retry wake: {error}"))
}

/// Arms one retry link, or spawns the sleeping fallback thread when timer registration fails.
/// Without the fallback that failure was terminal: the chain only logged, and no wake source
/// remained to ever re-arm it before a restart.
fn arm_or_spawn_bus_retry_fallback(
    reactor: &flamewm_reactor::ReactorHandle,
    state: Rc<RefCell<ShellLoop>>,
    wake_writer: &Rc<BusRetryWakeWriter>,
    attempt: u32,
) {
    if let Err(error) = arm_bus_retry_attempt(reactor, state, attempt, false, wake_writer) {
        flamewm_api::diag_eprintln!("flamewm-shell: control bus retry not armed: {error}");
        spawn_bus_retry_fallback(wake_writer, attempt);
    }
}

/// Sleeps out this link's backoff off-reactor, then writes the persistent wake pipe once. The
/// wake callback re-arms the one-shot chain (or spawns the next fallback), so at most one
/// fallback thread exists per dead chain and none survives a successful re-arm. Before the
/// thread sleeps, the successor attempt is recorded in the wake writer so the callback resumes
/// at it; when timer registration keeps failing, successive fallback sleeps keep doubling
/// toward the cap instead of repeating the base delay every cycle.
fn spawn_bus_retry_fallback(wake_writer: &BusRetryWakeWriter, attempt: u32) {
    let mut writer = match wake_writer.stream.borrow().try_clone() {
        Ok(writer) => writer,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: control bus retry fallback failed: {error}"
            );
            return;
        }
    };
    wake_writer
        .next_attempt
        .set(bus_retry_next_attempt(attempt, false));
    if let Err(error) = std::thread::Builder::new()
        .name("flamewm-shell-bus-retry".into())
        .spawn(move || {
            std::thread::sleep(bus_retry_link_delay(attempt, false));
            let _ = writer.write_all(&[1]);
        })
    {
        flamewm_api::diag_eprintln!("flamewm-shell: control bus retry fallback failed: {error}");
    }
}

/// One link of the retry chain. `attempt` counts consecutive failures so far and sets this link's
/// delay through [`bus_retry_link_delay`]; a success ends the chain instead of re-arming it. A
/// `fast` link is the one-shot probe for a slow bus; when it fails, the chain restarts at 0.
fn arm_bus_retry_attempt(
    reactor: &flamewm_reactor::ReactorHandle,
    state: Rc<RefCell<ShellLoop>>,
    attempt: u32,
    fast: bool,
    wake_writer: &Rc<BusRetryWakeWriter>,
) -> Result<(), String> {
    let retry_reactor = reactor.clone();
    let retry_state = Rc::clone(&state);
    let retry_wake = Rc::clone(wake_writer);
    reactor
        .register_timer(bus_retry_link_delay(attempt, fast), move || {
            // Only the cheap subscribe and worker spawn happen here; both blocking bootstrap
            // calls run on a worker and land through the wake FD. A failed spawn re-arms the
            // chain; a failed load re-arms it from the wake callback.
            if attach_control_bus_async(&retry_state, &retry_reactor, attempt, fast, &retry_wake)
                .is_err()
            {
                // Inserting a fresh one-shot from inside this callback is supported; the source
                // that just fired drops itself after the callback returns. The next attempt waits
                // longer, bounded by `bus_retry_delay`.
                let next = bus_retry_next_attempt(attempt, fast);
                arm_or_spawn_bus_retry_fallback(
                    &retry_reactor,
                    Rc::clone(&retry_state),
                    &retry_wake,
                    next,
                );
            }
        })
        .map(|_| ())
        .map_err(|error| format!("register control bus retry: {error}"))
}

/// Installs a fresh host on a connection a worker thread already opened. Runs on the reactor thread
/// and must not dial: the open happened off the reactor. The implementation swaps the new host into
/// the cell; a host that must release its old connection first does so inside this call.
type HostReconnectFn<H> = dyn Fn(
    &Rc<RefCell<H>>,
    &flamewm_reactor::ReactorHandle,
    flamewm_dbus_reactor::BusPump,
) -> Result<(), String>;
type HostReconnect<H> = Rc<HostReconnectFn<H>>;

/// Reconnect state for one D-Bus host source (tray, notifications, polkit, bluetooth). When the
/// connection fails, its fd source is removed and a one-shot timer on the bus retry backoff opens a
/// new connection to `bus` on a worker thread. The host is then installed in place and its new fd
/// registered. A host without `reconnect` keeps the old behaviour: the source is removed and the
/// host stays down for the session.
struct HostLink<H> {
    host: Rc<RefCell<H>>,
    label: &'static str,
    bus: BusKind,
    watch: fn(&H) -> flamewm_dbus_reactor::BusWatch,
    #[allow(clippy::type_complexity)]
    ready: Rc<dyn Fn(&mut H) -> Result<(), String>>,
    reconnect: Option<HostReconnect<H>>,
}

type HostLinkRef<H> = Rc<RefCell<HostLink<H>>>;

/// Registers a host's bus fd on the reactor. Returns the registration error so startup still
/// fails on a host it cannot watch at all.
fn attach_host<H: 'static>(
    handle: &flamewm_reactor::ReactorHandle,
    host: &Rc<RefCell<H>>,
    label: &'static str,
    bus: BusKind,
    watch: fn(&H) -> flamewm_dbus_reactor::BusWatch,
    ready: impl Fn(&mut H) -> Result<(), String> + 'static,
    reconnect: Option<Box<HostReconnectFn<H>>>,
) -> Result<(), String> {
    let link: HostLinkRef<H> = Rc::new(RefCell::new(HostLink {
        host: Rc::clone(host),
        label,
        bus,
        watch,
        ready: Rc::new(ready),
        reconnect: reconnect.map(Rc::from),
    }));
    host_link_watch(&link, handle)
}

fn host_link_watch<H: 'static>(
    link: &HostLinkRef<H>,
    handle: &flamewm_reactor::ReactorHandle,
) -> Result<(), String> {
    let (label, initial) = {
        let l = link.borrow();
        let host = l.host.borrow();
        let watch = (l.watch)(&host);
        (l.label, flamewm_reactor::BusFdState::from(watch))
    };
    let owner = Rc::clone(link);
    let live_weak = Rc::downgrade(link);
    let source_handle = handle.clone();
    handle
        .register_bus_fd(
            initial,
            move || {
                let link = live_weak.upgrade()?;
                let l = link.try_borrow().ok()?;
                let host = l.host.try_borrow().ok()?;
                let watch = (l.watch)(&host);
                Some(flamewm_reactor::BusFdState::from(watch))
            },
            move |_, _| host_link_ready(&owner, &source_handle),
        )
        .map_err(|error| format!("register {label} source: {error}"))
}

fn host_link_ready<H: 'static>(
    link: &HostLinkRef<H>,
    handle: &flamewm_reactor::ReactorHandle,
) -> flamewm_reactor::FdAction {
    let (host, ready) = {
        let l = link.borrow();
        (Rc::clone(&l.host), Rc::clone(&l.ready))
    };
    let result = ready(&mut *host.borrow_mut());
    match result {
        Ok(()) => flamewm_reactor::FdAction::Continue,
        Err(error) => {
            let label = link.borrow().label;
            flamewm_api::diag_eprintln!("flamewm-shell: {label} D-Bus source failed: {error}");
            // Returning Remove detaches the fd; the connection itself is replaced by the timer.
            host_link_lost(link, handle);
            flamewm_reactor::FdAction::Remove
        }
    }
}

/// The connection failed: arm the first reconnect at the base of the bus retry backoff.
fn host_link_lost<H: 'static>(link: &HostLinkRef<H>, handle: &flamewm_reactor::ReactorHandle) {
    if link.borrow().reconnect.is_some() {
        host_link_arm(link, handle, 0);
    }
}

/// One reconnect link: a one-shot timer at the bus retry delay for `attempt`.
fn host_link_arm<H: 'static>(
    link: &HostLinkRef<H>,
    handle: &flamewm_reactor::ReactorHandle,
    attempt: u32,
) {
    let owner = Rc::clone(link);
    let timer_handle = handle.clone();
    let armed = handle.register_timer(bus_retry_link_delay(attempt, false), move || {
        host_link_retry(&owner, &timer_handle, attempt);
    });
    if let Err(error) = armed {
        let label = link.borrow().label;
        flamewm_api::diag_eprintln!("flamewm-shell: {label} reconnect not armed: {error}");
    }
}

/// Timer body: starts the redial on a worker thread, so a hung bus stalls that thread and not the
/// reactor. A failure to start re-arms the chain one step further along the bus retry schedule.
fn host_link_retry<H: 'static>(
    link: &HostLinkRef<H>,
    handle: &flamewm_reactor::ReactorHandle,
    attempt: u32,
) {
    let (label, bus) = {
        let l = link.borrow();
        (l.label, l.bus)
    };
    if let Err(error) = host_link_start_dial(link, handle, attempt, bus) {
        flamewm_api::diag_eprintln!("flamewm-shell: {label} reconnect failed: {error}");
        host_link_arm(link, handle, bus_retry_next_attempt(attempt, false));
    }
}

/// Outcome of one worker dial: the opened connection, or why it failed.
type BusDialResult = flamewm_api::FlameResult<flamewm_dbus_reactor::BusPump>;

/// The notification host once the tick has built it. Empty until the notification dial lands, and
/// stays empty when the bus is unavailable or the name request cannot be queued. Shared by the
/// loop's event and tick closures.
type NotificationSlot = Rc<RefCell<Option<Rc<RefCell<NotificationHost>>>>>;

/// Attaches a built notification host: its bus watch and reconnect, the toast icon wake fd, and the
/// image-decode wake. Runs on the tick that built the host, which has the reactor handle.
fn attach_notification_host(
    handle: &flamewm_reactor::ReactorHandle,
    host: &Rc<RefCell<NotificationHost>>,
) -> Result<(), String> {
    // Redials the bus in place. The runtime and snapshot are not needed: only the provider
    // is replaced, the surfaces and the icon loader stay.
    attach_host(
        handle,
        host,
        "notification",
        BusKind::Session,
        |host: &NotificationHost| host.watch(),
        |host: &mut NotificationHost| host.on_ready(),
        Some(Box::new(reconnect_notifications)),
    )?;
    // Toast named icons use their own loader; its completion fd wakes the tick that applies the
    // raster, instead of re-arming a 15 ms timer for the visible toast.
    if let Some(toast_icon_fd) = host.borrow().icon_wake_fd() {
        let toast_state = Rc::clone(host);
        handle
            .register_raw_fd_with_action(toast_icon_fd, calloop::Interest::READ, move |_, _| {
                if toast_state.borrow().drain_icon_wake() {
                    flamewm_reactor::FdAction::Continue
                } else {
                    flamewm_reactor::FdAction::Remove
                }
            })
            .map_err(|error| format!("register toast icon result source: {error}"))?;
    }
    // Notification image decodes: each finished job writes one wake byte, so the reactor applies
    // the raster at once instead of waiting for the 16-100 ms ramp. The 2 s give-up is unchanged.
    register_notification_image_source(handle, host)
}

/// Builds the tray host from its session dial and attaches it. Runs on the reactor thread when the
/// dial lands. A failed dial or a refused watcher name leaves the tray absent, as before.
fn attach_tray_host(
    state: &Rc<RefCell<ShellLoop>>,
    handle: &flamewm_reactor::ReactorHandle,
    opened: BusDialResult,
) {
    let Some(host) = flamewm_shell::tray_host::TrayHost::from_opened(opened) else {
        return;
    };
    let host = Rc::new(RefCell::new(host));
    let attached = attach_host(
        handle,
        &host,
        "tray",
        BusKind::Session,
        |tray: &flamewm_shell::tray_host::TrayHost| tray.watch(),
        |tray: &mut flamewm_shell::tray_host::TrayHost| tray.on_ready(),
        Some(Box::new(reconnect_tray)),
    );
    match attached {
        Ok(()) => state.borrow_mut().tray = Some(host),
        Err(error) => flamewm_api::diag_eprintln!(
            "flamewm-shell: StatusNotifier tray disabled (no tray items): {error}"
        ),
    }
}

/// Starts one dial on a worker thread. The worker writes one byte to a pipe when its result is
/// queued, and the reactor callback for that read end takes the result and runs `on_opened` on the
/// reactor thread. The callback owns the read end and the pending connect, so the pipe's descriptor
/// stays open for exactly as long as the registration, and returning `Remove` releases both.
fn start_bus_dial(
    handle: &flamewm_reactor::ReactorHandle,
    bus: BusKind,
    on_opened: impl FnOnce(&flamewm_reactor::ReactorHandle, BusDialResult) + 'static,
) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    let (mut wake_reader, mut wake_writer) = std::os::unix::net::UnixStream::pair()
        .map_err(|error| format!("create reconnect wake: {error}"))?;
    wake_reader
        .set_nonblocking(true)
        .map_err(|error| format!("reconnect wake nonblocking: {error}"))?;
    let pending = flamewm_dbus_reactor::PendingConnect::start(bus, move || {
        // A full pipe already holds a wake, so a failed write needs no handling.
        let _ = wake_writer.write(&[1]);
    })
    .map_err(|error| error.message)?;
    let loop_handle = handle.clone();
    let mut on_opened = Some(on_opened);
    handle
        .register_raw_fd_with_action(
            wake_reader.as_raw_fd(),
            calloop::Interest::READ,
            move |_, _| {
                let mut buffer = [0_u8; 8];
                let _ = wake_reader.read(&mut buffer);
                match pending.take() {
                    None => flamewm_reactor::FdAction::Continue,
                    Some(opened) => {
                        if let Some(on_opened) = on_opened.take() {
                            on_opened(&loop_handle, opened);
                        }
                        flamewm_reactor::FdAction::Remove
                    }
                }
            },
        )
        .map(|_| ())
        .map_err(|error| format!("register reconnect wake: {error}"))
}

/// Starts one reconnect dial for a host link; see `start_bus_dial`.
fn host_link_start_dial<H: 'static>(
    link: &HostLinkRef<H>,
    handle: &flamewm_reactor::ReactorHandle,
    attempt: u32,
    bus: BusKind,
) -> Result<(), String> {
    let link = Rc::clone(link);
    start_bus_dial(handle, bus, move |loop_handle, opened| {
        host_link_dialed(&link, loop_handle, attempt, opened);
    })
}

/// Installs a connection a worker opened, on the reactor thread. Success registers the host's fd
/// again. A failed open or install re-arms the chain one step further along the retry schedule.
fn host_link_dialed<H: 'static>(
    link: &HostLinkRef<H>,
    handle: &flamewm_reactor::ReactorHandle,
    attempt: u32,
    opened: flamewm_api::FlameResult<flamewm_dbus_reactor::BusPump>,
) {
    let (host, label, reconnect) = {
        let l = link.borrow();
        (Rc::clone(&l.host), l.label, l.reconnect.clone())
    };
    let Some(reconnect) = reconnect else {
        return;
    };
    // The old fd source was removed before the dial started, so no descriptor is still polled. The
    // reconnect holds its host borrow only for the call, so the watch below can borrow it again.
    let outcome = opened
        .map_err(|error| error.message)
        .and_then(|pump| reconnect(&host, handle, pump))
        .and_then(|()| host_link_watch(link, handle));
    match outcome {
        Ok(()) => flamewm_api::diag_eprintln!("flamewm-shell: {label} D-Bus source reconnected"),
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-shell: {label} reconnect failed: {error}");
            host_link_arm(link, handle, bus_retry_next_attempt(attempt, false));
        }
    }
}

/// Installs the tray watcher on a connection a worker opened. The old host drops at the swap.
/// The old connection can still hold the watcher name here (the link may have failed without
/// dropping it), so its names are released first. Otherwise the fresh claim finds the name taken
/// by this process and joins the unpolled old watcher as a host, and no item would ever arrive.
fn reconnect_tray(
    host: &Rc<RefCell<flamewm_shell::tray_host::TrayHost>>,
    _handle: &flamewm_reactor::ReactorHandle,
    pump: flamewm_dbus_reactor::BusPump,
) -> Result<(), String> {
    if let Err(error) = host.borrow().release_names() {
        flamewm_api::diag_eprintln!("flamewm-shell: tray names release before reconnect: {error}");
    }
    let fresh = flamewm_shell::tray_host::TrayHost::from_pump(pump)
        .map_err(|error| format!("StatusNotifier watcher unavailable: {error}"))?;
    *host.borrow_mut() = fresh;
    Ok(())
}

/// Starts the polkit agent's registration on a connection a worker opened. The shell shares the
/// cell, so it sees the new agent once the swap is made. The session was resolved at startup and is
/// reused, so the reactor makes no logind lookup. The registration reply arrives through `on_ready`;
/// a refusal or a missed deadline returns an error there, so the redial chain tries again.
///
/// The old connection's pending prompts can no longer be answered. They are dismissed after the
/// swap: each dismiss stops that prompt's running helper and drops its model, so its typed text is
/// wiped and the card closes on the next shell tick instead of holding an orphaned prompt.
fn reconnect_polkit(
    agent: &Rc<RefCell<PolkitAgent>>,
    dialog: &Rc<RefCell<flamewm_shell::polkit_dialog::PolkitDialog>>,
    _handle: &flamewm_reactor::ReactorHandle,
    pump: flamewm_dbus_reactor::BusPump,
) -> Result<(), String> {
    let session_id = agent.borrow().session_id().to_owned();
    let fresh = PolkitAgent::begin_on(pump, &session_id, "C", OnRegisterFailure::Redial)
        .map_err(|error| error.to_string())?;
    let orphaned = agent.borrow().pending_cookies();
    *agent.borrow_mut() = fresh;
    let mut dialog = dialog.borrow_mut();
    for cookie in orphaned {
        dialog.apply(PolkitEvent::Dismiss(cookie));
    }
    Ok(())
}

/// First pairing-agent connect, started on a worker so a hung `BlueZ` never delays the desktop. When
/// the connection lands, the reactor starts the registration (no wait on `BlueZ`) and attaches the
/// agent. A failed registration leaves the agent off for the session, as the startup connect did
/// before: `Stay` logs it and never redials.
fn dial_bluetooth_agent(
    state: &Rc<RefCell<ShellLoop>>,
    handle: &flamewm_reactor::ReactorHandle,
) -> Result<(), String> {
    let state = Rc::clone(state);
    start_bus_dial(handle, BusKind::System, move |reactor, opened| {
        let begun = opened.and_then(|pump| BluetoothAgent::begin(pump, OnRegisterFailure::Stay));
        match begun {
            Ok(agent) => {
                let agent = Rc::new(RefCell::new(agent));
                if let Err(error) = attach_bluetooth_agent(&state, reactor, &agent) {
                    flamewm_api::diag_eprintln!("flamewm-shell: bluetooth agent disabled: {error}");
                }
            }
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: bluetooth agent disabled: {error}");
            }
        }
    })
}

/// Registers the agent's bus fd on the reactor, then makes it the shell's agent.
fn attach_bluetooth_agent(
    state: &Rc<RefCell<ShellLoop>>,
    handle: &flamewm_reactor::ReactorHandle,
    agent: &Rc<RefCell<BluetoothAgent>>,
) -> Result<(), String> {
    // As with polkit: the callback updates the card model, and the tick that follows in
    // this same turn maps it. Publishing `now` would leave a permanent zero-timeout wake.
    attach_host(
        handle,
        agent,
        "bluetooth",
        BusKind::System,
        |agent: &BluetoothAgent| agent.watch(),
        |agent: &mut BluetoothAgent| {
            agent
                .on_ready()
                .map(|_| ())
                .map_err(|error| error.to_string())
        },
        Some(Box::new(reconnect_bluetooth)),
    )?;
    state.borrow_mut().bluetooth_agent = Some(Rc::clone(agent));
    Ok(())
}

/// Starts the bluetooth pairing agent's registration on a connection a worker opened. The fresh
/// agent is attached by the caller, and its registration result arrives through `on_ready`. A
/// failed registration returns an error there, so the redial chain tries again.
fn reconnect_bluetooth(
    agent: &Rc<RefCell<BluetoothAgent>>,
    _handle: &flamewm_reactor::ReactorHandle,
    pump: flamewm_dbus_reactor::BusPump,
) -> Result<(), String> {
    let fresh = BluetoothAgent::begin(pump, OnRegisterFailure::Redial)
        .map_err(|error| error.to_string())?;
    *agent.borrow_mut() = fresh;
    Ok(())
}

/// Registers the notification host's image decode wake, so a finished decode wakes the loop that
/// applies it. The callback owns the wake's read end, so its descriptor stays open while the
/// registration exists. A bus reconnect registers the fresh provider's pipe. The old pipe's
/// registration then reads EOF once its worker has exited, and removes itself.
fn register_notification_image_source(
    handle: &flamewm_reactor::ReactorHandle,
    host: &Rc<RefCell<NotificationHost>>,
) -> Result<(), String> {
    let wake = host.borrow_mut().take_image_wake();
    let Some(mut wake) = wake else {
        return Ok(());
    };
    let image_state = Rc::clone(host);
    handle
        .register_raw_fd_with_action(wake.fd(), calloop::Interest::READ, move |_, _| {
            // The shell tick runs after every fd callback in this same reactor turn, so it drains
            // the applied result without publishing an extra wake. A persistent `set(now)` here
            // would keep dispatch at a zero timeout.
            let alive = wake.drain();
            image_state.borrow_mut().apply_finished_images();
            if alive {
                flamewm_reactor::FdAction::Continue
            } else {
                // The wake pipe failed or reads EOF forever: unregister it so a dead fd cannot
                // spin the loop, and the closure drops the read end. The ramped poll still applies
                // pending decodes.
                flamewm_reactor::FdAction::Remove
            }
        })
        .map(|_| ())
        .map_err(|error| format!("register notification image source: {error}"))
}

/// Installs the notification provider on a connection a worker opened, then points the image wake
/// at the fresh provider's pipe. A failed image registration is logged only: decodes then wait on
/// the ramped poll fallback.
fn reconnect_notifications(
    host: &Rc<RefCell<NotificationHost>>,
    handle: &flamewm_reactor::ReactorHandle,
    pump: flamewm_dbus_reactor::BusPump,
) -> Result<(), String> {
    host.borrow_mut().reconnect_bus(pump)?;
    if let Err(error) = register_notification_image_source(handle, host) {
        flamewm_api::diag_eprintln!("flamewm-shell: {error} (nonfatal, decodes poll)");
    }
    Ok(())
}

/// A bootstrap settings snapshot cannot roll back a revision already applied from a signal.
fn bootstrap_settings_stale(
    current: Option<&SettingsSnapshot>,
    incoming: &SettingsSnapshot,
) -> bool {
    current.is_some_and(|cached| incoming.revision < cached.revision)
}

/// The signal connection for a late attach. It never dials on the reactor thread: a parked connection
/// is adopted, and when none is held a dial starts on a worker. An attempt that finds the dial
/// unfinished, or failed, reports an error, and the bus retry chain re-arms with its backoff.
fn take_late_signal_client(
    wake_writer: &BusRetryWakeWriter,
) -> Result<ControlSignalClient, String> {
    // Bound first: a `borrow_mut` in the match scrutinee would live through the arms, and the
    // `None` arm borrows the same cell again.
    let parked = wake_writer.parked.borrow_mut().take();
    let dial = match parked {
        Some(ParkedSignals::Attached(client)) => return Ok(client),
        Some(ParkedSignals::Dialing(dial)) => dial,
        None => {
            let dial = start_session_dial()?;
            *wake_writer.parked.borrow_mut() = Some(ParkedSignals::Dialing(dial));
            return Err("control bus connect started".to_owned());
        }
    };
    match dial.take() {
        Some(Ok(pump)) => ControlSignalClient::attach_scoped_signals(
            pump,
            CONTROL_SIGNAL_RULES,
            BOOTSTRAP_CALL_TIMEOUT,
        )
        .map_err(|error| format!("subscribe control signals: {error}")),
        Some(Err(error)) => Err(format!("connect control signal session: {error}")),
        None => {
            *wake_writer.parked.borrow_mut() = Some(ParkedSignals::Dialing(dial));
            Err("control bus connect still pending".to_owned())
        }
    }
}

/// Late attach for a shell that started without the bus. Only the cheap signal subscribe and
/// worker spawn run on the reactor thread: the two blocking bootstrap calls run on a worker and
/// are applied through the wake FD. The signal source is registered *after* the bootstrap, so
/// signals queued during the load are delivered last and their newer revisions win.
fn attach_control_bus_async(
    state: &Rc<RefCell<ShellLoop>>,
    reactor: &flamewm_reactor::ReactorHandle,
    attempt: u32,
    fast: bool,
    wake_writer: &Rc<BusRetryWakeWriter>,
) -> Result<(), String> {
    let signal_client = take_late_signal_client(wake_writer)?;
    // Carries the Rc-free wire bootstrap: `ShellSnapshot` holds an `Rc` and is not `Send`.
    let (tx, rx) = std::sync::mpsc::sync_channel::<
        Result<
            (
                flamewm_api::shell_bootstrap::ShellBootstrapSnapshot,
                Option<SettingsSnapshot>,
            ),
            String,
        >,
    >(1);
    let (mut ready, mut done) = std::os::unix::net::UnixStream::pair()
        .map_err(|error| format!("create bus recovery wake: {error}"))?;
    let ready_fd = {
        use std::os::unix::io::AsRawFd;
        ready.as_raw_fd()
    };
    ready
        .set_nonblocking(true)
        .map_err(|error| format!("bus recovery wake nonblocking: {error}"))?;
    std::thread::Builder::new()
        .name("flamewm-shell-bus-recovery".into())
        .spawn(move || {
            let result = load_bootstrap_and_settings();
            let _ = tx.try_send(result);
            let _ = done.write(&[1]);
        })
        .map_err(|error| format!("spawn bus recovery worker: {error}"))?;
    let wake_state = Rc::clone(state);
    let wake_reactor = reactor.clone();
    let wake_retry = Rc::clone(wake_writer);
    let client_slot = Rc::new(RefCell::new(Some(signal_client)));
    let applied = std::cell::Cell::new(false);
    reactor
        .register_raw_fd_with_action(ready_fd, calloop::Interest::READ, move |_, _| {
            let mut buffer = [0_u8; 8];
            let _ = ready.read(&mut buffer);
            if applied.get() {
                return flamewm_reactor::FdAction::Remove;
            }
            match rx.try_recv() {
                Ok(Ok((bootstrap, settings))) => {
                    applied.set(true);
                    let snapshot = ShellSnapshot::from_bootstrap(bootstrap);
                    let current = wake_state.borrow().settings_cache.clone();
                    let settings = settings
                        .filter(|incoming| !bootstrap_settings_stale(current.as_ref(), incoming));
                    wake_state
                        .borrow_mut()
                        .apply_bus_bootstrap(snapshot, settings);
                    if let Some(client) = client_slot.borrow_mut().take() {
                        // The old source is gone; until the new one reports, the window scan
                        // decides instead of a stale fullscreen verdict keeping game mode on.
                        wake_state
                            .borrow_mut()
                            .game_mode
                            .set_scheduler_verdict(None);
                        if let Err(error) =
                            register_signal_source(&wake_reactor, &wake_state, client, &wake_retry)
                        {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: recovery signal source failed: {error}"
                            );
                            // The bootstrap landed but no signal source survives this wake, so
                            // ending the chain here would stop recovery until restart. Re-arm:
                            // the next attach retries the registration on the live bus.
                            arm_or_spawn_bus_retry_fallback(
                                &wake_reactor,
                                Rc::clone(&wake_state),
                                &wake_retry,
                                bus_retry_next_attempt(attempt, fast),
                            );
                        }
                    }
                    flamewm_api::diag_eprintln!("flamewm-shell: session control bus attached");
                }
                Ok(Err(error)) => {
                    applied.set(true);
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: session control bus attach failed: {error}"
                    );
                    arm_or_spawn_bus_retry_fallback(
                        &wake_reactor,
                        Rc::clone(&wake_state),
                        &wake_retry,
                        bus_retry_next_attempt(attempt, fast),
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    return flamewm_reactor::FdAction::Continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // The worker died before sending a result (panic). Its wake end then reads EOF
                    // forever, so keeping this source would spin the loop. Retire it and re-arm.
                    applied.set(true);
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: session control bus recovery worker ended without a result"
                    );
                    arm_or_spawn_bus_retry_fallback(
                        &wake_reactor,
                        Rc::clone(&wake_state),
                        &wake_retry,
                        bus_retry_next_attempt(attempt, fast),
                    );
                }
            }
            flamewm_reactor::FdAction::Remove
        })
        .map(|_| ())
        .map_err(|error| format!("register bus recovery wake: {error}"))?;
    Ok(())
}

fn register_signal_source(
    reactor: &flamewm_reactor::ReactorHandle,
    state: &Rc<RefCell<ShellLoop>>,
    client: ControlSignalClient,
    wake_writer: &Rc<BusRetryWakeWriter>,
) -> Result<(), String> {
    // The source's closure owns the client through `slot`. The reactor never owns the fd, so the
    // client must outlive the registration. On failure the client stays in the slot through the
    // callback, so it is not dropped while the source is still registered. calloop removes the
    // source after the `FdAction::Remove` returned below and deregisters the fd; the reactor then
    // drops its retired bus entry (and with it the client) at the start of its next dispatch. A
    // bus re-attach therefore no longer leaks one connection per failure. If the loop instead
    // exits with the source still registered, the reactor teardown drops everything, so the client
    // is bounded by loop exit.
    let initial = flamewm_reactor::BusFdState::from(client.watch());
    let slot: Rc<RefCell<Option<ControlSignalClient>>> = Rc::new(RefCell::new(Some(client)));
    let live_slot = Rc::clone(&slot);
    let signal_state = Rc::clone(state);
    let retry_reactor = reactor.clone();
    let retry_state = Rc::clone(state);
    let retry_wake = Rc::clone(wake_writer);
    reactor
        .register_bus_fd(
            initial,
            move || {
                live_slot
                    .try_borrow()
                    .ok()?
                    .as_ref()
                    .map(|client| flamewm_reactor::BusFdState::from(client.watch()))
            },
            move |_, _| {
                let outcome = {
                    let guard = slot.borrow();
                    let Some(client) = guard.as_ref() else {
                        // The source is already gone; do not keep a stale verdict.
                        signal_state
                            .borrow_mut()
                            .game_mode
                            .set_scheduler_verdict(None);
                        return flamewm_reactor::FdAction::Remove;
                    };
                    let result = client.on_ready(|signal: ControlSignal| {
                        let mut state = signal_state.borrow_mut();
                        if let ControlSignal::ResourceStatusChanged { fullscreen_active } = &signal
                        {
                            // Cached for the next game-mode tick; `None` reverts it to the window scan.
                            state.game_mode.set_scheduler_verdict(*fullscreen_active);
                        }
                        // Session lifecycle edges (lock, unlock, resume) can change what the
                        // kwallet/keyring/kde/breeze/gtk3 probes resolve to; drop the cached
                        // answers once per edge, never on unrelated signals.
                        if matches!(
                            signal,
                            ControlSignal::SessionLocked
                                | ControlSignal::SessionUnlocked
                                | ControlSignal::SessionResumed
                        ) {
                            flamewm_session_core::invalidate_session_probes();
                        }
                        state.note_signal(&signal);
                    });
                    // The control service (re)appeared on the bus: state it published while nobody
                    // owned the name is refetched once, the same path as a rejected mutation.
                    if result.is_ok() && client.take_owner_acquired() {
                        signal_state.borrow().request_shell_refresh();
                    }
                    result
                };
                match outcome {
                    Ok(_) => flamewm_reactor::FdAction::Continue,
                    Err(error) => {
                        // The source is being retired; a stale verdict would keep game mode
                        // suspended until a fresh source reports, so fall back to the scan now.
                        signal_state
                            .borrow_mut()
                            .game_mode
                            .set_scheduler_verdict(None);
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: control signal source failed: {error}"
                        );
                        // The fd is level-triggered: a dead bus would keep it readable and spin the
                        // loop. Drop the source and re-attach through the bounded bus retry chain,
                        // which opens a fresh client and re-registers this source on success.
                        // A dropped control source is a live bus that failed: no fast probe.
                        arm_or_spawn_bus_retry_fallback(
                            &retry_reactor,
                            Rc::clone(&retry_state),
                            &retry_wake,
                            0,
                        );
                        // The retired client stays in `slot`, owned by this closure: it drops
                        // exactly once when calloop removes this source after the `Remove` below
                        // is processed, with no separate cleanup timer left to fire (or, if the
                        // loop exits first, to be dropped with the reactor).
                        flamewm_reactor::FdAction::Remove
                    }
                }
            },
        )
        .map_err(|error| format!("register control signal source: {error}"))
}

fn current_exe_program() -> String {
    std::env::current_exe().map_or_else(
        |_| "flamewm-shell".to_owned(),
        |path| path.to_string_lossy().into_owned(),
    )
}

fn project_panel_critical(
    runtime: &mut SurfaceRuntime,
    surfaces: &ShellSurfaces,
    snapshot: &ShellSnapshot,
    start_model: &flamewm_shell_core::StartModel,
    items: projection::TaskbarItems,
) -> Result<(), String> {
    projection::for_each_panel_record(snapshot, surfaces.panel_outputs(), |handle, view| {
        runtime.with_document(handle, |document| {
            async_projection::project_panel_async(
                document,
                view.with_items(items),
                None,
                &mut Default::default(),
            )
        })
    })
    .map_err(|error| format!("project panel: {error:?}"))?;
    // Critical pre-open projection has no opener output and no icon loader;
    // thread the primary panel's scale (records are primary-first) so the
    // recorded edge matches the surface it will open on. No panel record
    // keeps the 100% edge, exactly as before.
    let icon_device_px = surfaces
        .panel_outputs()
        .first()
        .and_then(|(_, output)| surfaces.placement_for_output(output))
        .map_or(async_projection::START_ICON_PX, |placement| {
            async_projection::start_icon_device_px(crate::runtime::panel_ui_scale(
                crate::runtime::x_px_scale_percent(placement.output.shell_scale_percent),
            ))
        });
    runtime
        .with_document(surfaces.start, |document| {
            async_projection::project_start_rail_at(
                document,
                start_model,
                start::StartCategory::All,
                "",
                &snapshot.session,
                false,
                false,
                None,
                0,
                icon_device_px,
            )
        })
        .map_err(|error| format!("project start: {error:?}"))?;
    runtime
        .with_document(surfaces.start_flyout, |document| {
            async_projection::project_start_flyout_at(
                document,
                start_model,
                start::StartCategory::All,
                "",
                &snapshot.session,
                None,
                0,
                false,
                icon_device_px,
            )
        })
        .map_err(|error| format!("project start flyout: {error:?}"))?;
    Ok(())
}

fn profile_interval_secs() -> u64 {
    flamewm_profiler::profile_interval_secs()
}

#[cfg(test)]
mod tests {
    use super::notification_host::{display_text, NOTIFICATION_ARTIFACT};
    use super::*;
    use flamewm_reactor::{SystemWallClock, WallClockSource};

    #[test]
    fn wall_clock_is_utc_epoch_millis() {
        let now = SystemWallClock.now_epoch_ms();
        let utc = chrono::Utc::now().timestamp_millis() as u64;
        assert!(
            now.abs_diff(utc) < 1_000,
            "wall clock {now} vs chrono UTC {utc}"
        );
    }

    #[test]
    fn notification_text_is_truncated_on_character_boundaries() {
        assert_eq!(display_text("short", 5), "short");
        assert_eq!(display_text("🙂🙂🙂", 2), "🙂🙂…");
    }

    #[test]
    fn notification_template_has_runtime_text_nodes() {
        let mut document = decode_document(NOTIFICATION_ARTIFACT).expect("notification template");
        for id in [
            "notification-app",
            "notification-summary",
            "notification-body",
        ] {
            document
                .text(id, "test".to_owned())
                .unwrap_or_else(|error| panic!("{id}: {error}"));
        }
    }

    #[test]
    fn notification_template_accepts_the_complete_theme_projection() {
        let document = decode_document(NOTIFICATION_ARTIFACT).expect("notification template");
        let mut runtime = UiTemplate::new(document).into_runtime_document();
        let mut settings = SettingsSnapshot::new(1);
        settings.values.insert(
            "appearance".to_owned(),
            flamewm_api::settings::SettingValue::Text("light".to_owned()),
        );
        {
            let mut document = flamewm_ui_x11::UiDocumentView::from_runtime(&mut runtime, None);
            settings_projection::project(
                &mut document,
                &settings,
                settings_projection::SurfaceKind::NotificationToast,
            )
            .expect("notification theme projection");
        }
        let palette = flamewm_ui_core::glass::palette_from_settings(&settings);
        for (id, expected) in [
            ("notification-app", palette.muted.0),
            ("notification-body", palette.text.0),
        ] {
            let node = runtime.node_by_id(id).expect("notification text node");
            let color =
                runtime.resolve_color(runtime.runtime_style(node, Default::default()).color);
            let rgb = (u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b);
            assert_eq!(rgb, expected, "{id} follows the light palette");
        }
    }

    /// The reactor callback is the only owner of a host link once `attach_host` returns. A link held
    /// weakly dropped every bus source on its first message, so the tray never answered.
    #[test]
    fn attached_host_stays_registered_after_attach_returns() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let host = Rc::new(RefCell::new((reader, 0_u32)));
        let mut reactor = flamewm_reactor::Reactor::new().expect("reactor");
        let handle = reactor.handle();
        attach_host(
            &handle,
            &host,
            "test",
            BusKind::Session,
            |host: &(std::os::unix::net::UnixStream, u32)| flamewm_dbus_reactor::BusWatch {
                fd: host.0.as_raw_fd(),
                events: flamewm_api::ports::FdEvents::READABLE,
                generation: 1,
            },
            |host: &mut (std::os::unix::net::UnixStream, u32)| {
                host.0
                    .read_exact(&mut [0])
                    .map_err(|error| error.to_string())?;
                host.1 += 1;
                Ok(())
            },
            None,
        )
        .expect("attach");
        for _ in 0..2 {
            writer.write_all(&[1]).expect("write");
            reactor
                .dispatch(Some(std::time::Duration::from_secs(1)))
                .expect("dispatch");
        }
        assert_eq!(host.borrow().1, 2);
    }
}
