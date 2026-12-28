use super::*;

/// Applies one delivered control signal in place. Both the signal FD and the mutation wake FD
/// call this, so a stale-pick retry is fenced against the newest already-delivered revision.
fn apply_control_signal(state: &std::rc::Rc<std::cell::RefCell<HostState>>, signal: ControlSignal) {
    match signal {
        ControlSignal::SettingsSnapshotChanged { snapshot } => {
            let open = state.borrow().surfaces.open.is_some();
            if apply_settings_signal(state, snapshot) && open {
                state.borrow_mut().system_reprojection_pending = true;
            }
        }
        ControlSignal::SystemSnapshotChanged { snapshot } => {
            let mut state = state.borrow_mut();
            // Compare before the cache overwrite: only an open popup that reads a
            // changed domain needs a reprojection and redraw.
            let reproject = state.surfaces.open.is_some_and(|kind| {
                system_reprojection_needed(kind, &state.snapshot.system, &snapshot)
            });
            if apply_system_snapshot(&mut state.snapshot, snapshot) && reproject {
                state.system_reprojection_pending = true;
            }
        }
        _ => {}
    }
}

/// Milliseconds from `now` to the next local midnight: the only instant the open calendar's
/// "today" marker changes. Built from the zoned calendar so DST and zone offsets are honoured;
/// a zone whose DST gap swallows midnight starts its day at the first valid local hour.
fn ms_until_next_local_midnight(now: chrono::DateTime<chrono::Local>) -> u64 {
    const FALLBACK_MS: u64 = 60 * 60 * 1000;
    // At most three candidate days, each scanned by hour: a date that
    // tzdata skips entirely (every hour `LocalResult::None`) advances to
    // the following day instead of exhausting on that date, and the
    // fixed bounds guarantee termination even if `LocalResult::None`
    // repeats. Exhaustion still returns the sane 1h fallback below, so
    // this function never returns 0 and never busy re-arms.
    let mut day = now.date_naive();
    for _ in 0..3 {
        let Some(next_day) = day.succ_opt() else {
            return FALLBACK_MS;
        };
        for hour in 0..24u32 {
            let Some(naive) = next_day.and_hms_opt(hour, 0, 0) else {
                continue;
            };
            // `signed_duration_since` is elapsed time, so 23h/25h DST days are
            // exact. A fall-back at midnight makes midnight ambiguous: once the
            // first occurrence has passed (the clock then shows the previous
            // evening again), the effective boundary is the second occurrence,
            // not the past first one clamped to a 1ms busy re-arm.
            let boundary = match naive.and_local_timezone(chrono::Local) {
                chrono::LocalResult::Ambiguous(first, second) => {
                    if first > now {
                        Some(first)
                    } else if second > now {
                        Some(second)
                    } else {
                        None
                    }
                }
                chrono::LocalResult::Single(boundary) if boundary > now => Some(boundary),
                chrono::LocalResult::Single(_) | chrono::LocalResult::None => None,
            };
            if let Some(boundary) = boundary {
                let delta_ms = boundary.signed_duration_since(now).num_milliseconds();
                // `max(1)`: a boundary under 1ms ahead truncates to 0ms
                // above; never hand the caller a zero delay.
                return u64::try_from(delta_ms).unwrap_or(0).max(1);
            }
        }
        day = next_day;
    }
    FALLBACK_MS
}

/// Delay between checks while the audio popup waits on its icon-theme build.
const AUDIO_ICON_RETRY: Duration = Duration::from_millis(50);

/// Arms one short wake while the open audio popup waits on its icon-theme build. The build runs on
/// a worker and posts nothing when it lands, and an idle popup parks the reactor, so without this
/// the app icons would appear only after the next audio change. The wake reprojects the popup; that
/// projection adopts the build, or re-arms this wake while the build is still running. At most one
/// wake is pending. A failed registration clears the flag, so the next tick arms again.
fn arm_audio_icon_retry(
    state: &std::rc::Rc<std::cell::RefCell<HostState>>,
    handle: &flamewm_reactor::ReactorHandle,
) {
    {
        let mut host = state.borrow_mut();
        if host.audio_icon_retry_armed
            || host.surfaces.open != Some(QuickControlKind::Audio)
            || !host.audio_icons.is_pending()
        {
            return;
        }
        host.audio_icon_retry_armed = true;
    }
    let timer_state = std::rc::Rc::clone(state);
    if let Err(error) = handle.register_timer(AUDIO_ICON_RETRY, move || {
        let mut host = timer_state.borrow_mut();
        host.audio_icon_retry_armed = false;
        if host.surfaces.open == Some(QuickControlKind::Audio) {
            host.system_reprojection_pending = true;
        }
    }) {
        state.borrow_mut().audio_icon_retry_armed = false;
        flamewm_api::diag_eprintln!("flamewm-quick-control: audio icon retry not armed: {error}");
    }
}

/// Arms the open calendar's one-shot midnight wake. The popup's "today" marker only moves at
/// local midnight, so a long-open popup would otherwise keep yesterday's date until the next
/// action. At most one wake is pending: the reactor cannot cancel a timer from a handle, so a
/// close leaves its wake in place and the wake clears `calendar_day` when it fires. The next
/// open then arms afresh, and reopening before midnight reuses the pending wake instead of
/// stacking another one per open. A stale callback is fenced by the generation.
fn arm_calendar_midnight(
    state: &std::rc::Rc<std::cell::RefCell<HostState>>,
    handle: &flamewm_reactor::ReactorHandle,
) {
    use chrono::Datelike as _;
    let (generation, now) = {
        let mut host = state.borrow_mut();
        // An existing arm is left alone even across a wall-clock jump: its callback owns the
        // date-change reprojection and the re-arm, so replacing it here would silently move the
        // wake to the following midnight and leave the open popup stale all day. Checked before
        // the clock read: this runs on every frame while the calendar is open.
        if host.calendar_day.is_some() {
            return;
        }
        // One clock read backs both the recorded day and the delay: two reads could straddle
        // midnight and record yesterday with a full day's delay, with no later self-correction.
        let now = chrono::Local::now();
        host.calendar_day = Some((now.year(), now.month() as u8, now.day() as u8));
        host.calendar_midnight = host.calendar_midnight.wrapping_add(1);
        (host.calendar_midnight, now)
    };
    let delay = Duration::from_millis(ms_until_next_local_midnight(now).max(1));
    let timer_state = std::rc::Rc::clone(state);
    let timer_handle = handle.clone();
    let registered = handle.register_timer(delay, move || {
        {
            let mut host = timer_state.borrow_mut();
            if host.calendar_midnight != generation {
                return;
            }
            // This wake has fired, so none is pending. Taking the armed day here lets a
            // closed popup re-arm on its next open; a closed popup stops at this point.
            let armed_day = host.calendar_day.take();
            if host.surfaces.open != Some(QuickControlKind::Calendar) {
                return;
            }
            // Only a changed local date makes the projected "today" stale. A timer
            // firing before the date moves (a fall-back at midnight repeats the
            // previous evening after the first 00:00, and a sub-millisecond delay
            // can fire just early) must not reproject: re-arming below records the
            // still-current day and arms the real (second) midnight. That re-arm
            // is not this timer's original delay replayed: it re-reads the clock
            // and recomputes the delay to a strictly future boundary (the second
            // ambiguous occurrence, or the genuine midnight after an early fire),
            // clamped to at least 1ms, so repeated early fires advance toward
            // that boundary instead of spinning on a zero delay.
            let now = chrono::Local::now();
            let today = (now.year(), now.month() as u8, now.day() as u8);
            if armed_day != Some(today) {
                host.system_reprojection_pending = true;
            }
        }
        arm_calendar_midnight(&timer_state, &timer_handle);
    });
    if let Err(error) = registered {
        // Registration dropped the timer, so no midnight wake exists. Clear the recorded
        // day (bumping the generation fences nothing, as no callback survived) so a retry
        // can re-arm. The tick alone cannot be that retry: an idle settled popup parks the
        // reactor with no timeout, so no tick follows until an unrelated event. Schedule
        // the retry on the reactor itself; a repeated failure re-schedules one second out.
        flamewm_api::diag_eprintln!(
            "flamewm-quick-control: calendar midnight registration failed: {error}"
        );
        let retry_generation = {
            let mut host = state.borrow_mut();
            if host.calendar_midnight == generation {
                host.calendar_day = None;
                host.calendar_midnight = host.calendar_midnight.wrapping_add(1);
            }
            host.calendar_midnight
        };
        let retry_state = std::rc::Rc::clone(state);
        let retry_handle = handle.clone();
        if let Err(retry_error) = handle.register_timer(Duration::from_secs(1), move || {
            let retry = {
                let host = retry_state.borrow();
                host.surfaces.open == Some(QuickControlKind::Calendar)
                    && host.calendar_midnight == retry_generation
                    && host.calendar_day.is_none()
            };
            if retry {
                arm_calendar_midnight(&retry_state, &retry_handle);
            }
        }) {
            flamewm_api::diag_eprintln!(
                "flamewm-quick-control: calendar midnight retry registration failed: {retry_error}"
            );
        }
    }
}

/// Owner-query bound for one redial. The redial runs on the reactor thread, so it stays short.
const SIGNAL_REDIAL_OWNER_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// Backoff before redial `attempt`: 500 ms, doubling, capped at 30 s.
fn signal_redial_delay(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis(500)
        .saturating_mul(1_u32 << attempt.min(6))
        .min(std::time::Duration::from_secs(30))
}

/// Completion wake for snapshot reloads. A reload runs on a worker over its own connection, so a bus
/// that is down or slow never stalls the reactor; the wake fd applies the finished one on this thread.
struct SnapshotReload {
    wake: crate::weather_host::ResultWake,
    /// The reload in flight, if any. A request made while one runs is dropped, because that reload
    /// reads the same bus state.
    pending: std::cell::RefCell<Option<std::sync::mpsc::Receiver<Result<SnapshotFetch, String>>>>,
}

/// Starts a snapshot reload on a worker after the signal bus was re-dialled. The result reaches the
/// snapshot through [`apply_snapshot_reload`] when the wake fd fires.
fn reload_snapshot_after_redial(reload: &SnapshotReload) {
    if reload.pending.borrow().is_some() {
        return;
    }
    let result = crate::weather_host::spawn_worker(
        "flamewm-quick-control-reload",
        reload.wake.waker(),
        || -> Result<SnapshotFetch, String> {
            let client = ControlClient::connect(BusKind::Session)
                .map_err(|error| format!("snapshot reload skipped: {}", error.message))?;
            SnapshotFetch::fetch(&client).map_err(|error| format!("{error:?}"))
        },
    );
    *reload.pending.borrow_mut() = Some(result);
}

/// Applies a finished reload on the reactor thread. A failed load keeps the old snapshot; the next
/// signal or redial refreshes it.
fn apply_snapshot_reload(
    state: &std::rc::Rc<std::cell::RefCell<HostState>>,
    outcome: Result<SnapshotFetch, String>,
) {
    match outcome {
        Ok(fetch) => {
            let fresh = QuickControlSnapshot::from_fetch(fetch);
            let mut host = state.borrow_mut();
            host.snapshot = fresh;
            // The open popup projects the snapshot only when flagged, so the reload must flag it.
            if host.surfaces.open.is_some() {
                host.system_reprojection_pending = true;
            }
        }
        Err(message) => {
            flamewm_api::diag_eprintln!("flamewm-quick-control: snapshot reload failed: {message}");
        }
    }
}

/// Arms one redial of the control signal connection after the backoff for `attempt`. A failed redial
/// arms the next attempt. A success clears `armed`, so a later disconnect starts a fresh chain.
fn arm_signal_redial(
    handle: &flamewm_reactor::ReactorHandle,
    client: &'static ControlSignalClient,
    reload: std::rc::Rc<SnapshotReload>,
    armed: std::rc::Rc<std::cell::Cell<bool>>,
    attempt: u32,
) {
    let retry_handle = handle.clone();
    let retry_armed = std::rc::Rc::clone(&armed);
    let armed_timer = handle.register_timer(signal_redial_delay(attempt), move || {
        match client.reconnect(SIGNAL_REDIAL_OWNER_TIMEOUT) {
            Ok(()) => {
                retry_armed.set(false);
                // Changes made while the bus was down were never signalled to this host: reload the
                // snapshot from the service now, as startup does, so the panel is not left stale.
                reload_snapshot_after_redial(&reload);
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: control signal bus reconnected"
                );
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: control signal redial failed: {error}"
                );
                arm_signal_redial(
                    &retry_handle,
                    client,
                    std::rc::Rc::clone(&reload),
                    std::rc::Rc::clone(&retry_armed),
                    attempt.saturating_add(1),
                );
            }
        }
    });
    if let Err(error) = armed_timer {
        flamewm_api::diag_eprintln!(
            "flamewm-quick-control: control signal redial not armed: {error}"
        );
        armed.set(false);
    }
}

/// Run the quick-control host loop.
///
/// Connects its own control client, creates the three helper-owned popup
/// surfaces, then enters one reactor: X11 surface FD + nonblocking parent
/// command FD + timers/wake -> one event loop. Reuses flamewm-reactor.
/// The tick drains commands: OPEN closes the current helper popup,
/// projects, fits, shows/grabs; CLOSE closes; SHUTDOWN stops cleanly.
/// The surface event callback calls `route_helper_event`.
pub fn run_quick_control_host(packaged_root: std::path::PathBuf) -> Result<(), HostError> {
    let _ = PACKAGED_ROOT.set(packaged_root);
    flamewm_profiler::init_process("flamewm-quick-control");
    flamewm_debug::init_process("flamewm-quick-control");
    // Subscribe before the initial load: a change between a load and a later AddMatch is never
    // delivered, so the host would keep a stale (e.g. unavailable) power-profile snapshot.
    // Only the two members `apply_control_signal` acts on; the bus daemon drops the rest.
    let signal_client = ControlSignalClient::connect_session_scoped_signals(&[
        (
            flamewm_control_core::IFACE_SETTINGS,
            "SettingsSnapshotChanged",
        ),
        (flamewm_control_core::IFACE_SYSTEM, "SystemSnapshotChanged"),
    ])
    .map_err(|error| HostError::Control(format!("subscribe control signals: {error}")))?;
    let client = ControlClient::connect(BusKind::Session).map_err(|error| {
        HostError::Control(format!("connect control session: {}", error.message))
    })?;
    let mut snapshot = QuickControlSnapshot::load(&client)?;
    snapshot.refresh_settings(&client);
    drop(client);
    let mut cursor_theme = crate::cursor_theme::CursorThemeSync::default();
    apply_settings_presentation(&snapshot.settings, &mut cursor_theme);
    flamewm_ui_x11::install_default_layout_measure();
    let mut runtime = SurfaceRuntime::new()
        .map_err(|error| HostError::Ui(format!("create UI runtime: {error:?}")))?;
    let surfaces = HelperSurfaces::new();
    let dispatcher = match flamewm_control_dbus::MutationDispatcher::start(BusKind::Session, 64) {
        Ok(dispatcher) => Some(dispatcher),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-quick-control: mutation dispatcher unavailable; audio/network actions will be dropped: {}",
                error.message
            );
            None
        }
    };
    let state = std::rc::Rc::new(std::cell::RefCell::new(HostState {
        surfaces,
        snapshot,
        dispatcher,
        system_reprojection_pending: false,
        focus_pending_flag: false,
        queue: VecDeque::new(),
        shutdown: false,
        cursor_theme,
        audio_icons: crate::projection::AudioIcons::default(),
        audio_icon_retry_armed: false,
        latest_sequence: 0,
        active_sequence: None,
        calendar_day: None,
        calendar_midnight: 0,
    }));

    // Nonblocking parent command FD: duplicate the stdin description so
    // the original fd 0 stays owned by stdio, then mark the duplicate
    // nonblocking. Reads below never block; no new thread, no async.
    let stdin_dup = stdin_nonblocking_dup()?;
    let stdin_fd = {
        use std::os::unix::io::AsRawFd;
        stdin_dup.as_raw_fd()
    };
    let input: Arc<Mutex<ParentInput>> = Arc::new(Mutex::new(ParentInput::default()));
    let mut reactor = flamewm_reactor::Reactor::new()
        .map_err(|error| HostError::Control(format!("create reactor: {error}")))?;
    // One live control-signal client for the helper lifetime. Its pump owns
    // the watch FD; the existing reactor only borrows that descriptor.
    let signal_client: &'static ControlSignalClient = Box::leak(Box::new(signal_client));
    // Snapshot reloads after a redial run on a worker; this wake applies each finished one here.
    let reload = std::rc::Rc::new(SnapshotReload {
        wake: crate::weather_host::ResultWake::new()
            .map_err(|error| HostError::Control(format!("create snapshot reload wake: {error}")))?,
        pending: std::cell::RefCell::new(None),
    });
    {
        let reload_reader = reload.wake.reader();
        let reload_pending = std::rc::Rc::clone(&reload);
        let reload_state = std::rc::Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(reload.wake.fd(), calloop::Interest::READ, move |_, _| {
                crate::weather_host::ResultWake::drain(&reload_reader);
                let finished = match reload_pending.pending.borrow().as_ref() {
                    Some(result) => result.try_recv(),
                    None => return flamewm_reactor::FdAction::Continue,
                };
                let outcome = match finished {
                    Ok(outcome) => outcome,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        return flamewm_reactor::FdAction::Continue;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        Err("reload worker ended without a result".to_owned())
                    }
                };
                *reload_pending.pending.borrow_mut() = None;
                apply_snapshot_reload(&reload_state, outcome);
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| {
                HostError::Control(format!("register snapshot reload wake: {error}"))
            })?;
    }
    {
        let signal_state = std::rc::Rc::clone(&state);
        let redial_reload = std::rc::Rc::clone(&reload);
        let redial_handle = reactor.handle();
        // Set while a redial timer is pending, so a burst of dead-connection callbacks arms one timer.
        let redial_armed = std::rc::Rc::new(std::cell::Cell::new(false));
        // Interest follows the live connection: write interest only while output is queued.
        reactor
            .register_bus_fd(
                signal_client.watch().into(),
                move || Some(signal_client.watch().into()),
                move |_, _| {
                    let ready = signal_client
                        .on_ready(|signal| apply_control_signal(&signal_state, signal));
                    if ready.is_err() || !signal_client.is_connected() {
                        // The bus closed the connection. Its fd is quiet from now on and nothing else
                        // wakes this source, so the redial runs on a timer with backoff. The live fd is
                        // re-read after every turn, so the fresh connection's descriptor takes over.
                        if !redial_armed.replace(true) {
                            arm_signal_redial(
                                &redial_handle,
                                signal_client,
                                std::rc::Rc::clone(&redial_reload),
                                std::rc::Rc::clone(&redial_armed),
                                0,
                            );
                        }
                    }
                    flamewm_reactor::FdAction::Continue
                },
            )
            .map_err(|error| HostError::Control(format!("register control signal fd: {error}")))?;
    }
    // the callback reopens its own nonblocking handle per readiness.
    // Keep-alive holder for the dup description; the callback registers
    // the raw fd without ownership transfer.
    let stdin_holder: Arc<Mutex<Option<std::fs::File>>> = Arc::new(Mutex::new(Some(stdin_dup)));
    {
        let input = Arc::clone(&input);
        let stdin_holder = Arc::clone(&stdin_holder);
        reactor
            .register_raw_fd_with_action(stdin_fd, calloop::Interest::READ, move |_, _| {
                // Reuse the held nonblocking description for the read.
                // A poisoned holder still owns the parent FD: recover it so the pipe keeps draining.
                let mut holder = stdin_holder
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(file) = holder.as_mut() {
                    drain_parent_fd(file, &input);
                }
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| HostError::Control(format!("register stdin fd: {error}")))?;
    }
    // Mutation result wake FD on the same reactor; the tick drains payloads.
    if let Some(dispatcher) = state.borrow().dispatcher.as_ref() {
        let watch_fd = dispatcher.wake_fd();
        let wake = Arc::clone(dispatcher);
        let outcome_state = std::rc::Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(watch_fd, calloop::Interest::READ, move |_, _| {
                crate::control_actions::drain_results(Some(&wake));
                // Replies drain before signals; deliver queued settings signals before fencing
                // the retry. The pump is nonblocking and the signal FD uses the same path.
                let _ =
                    signal_client.on_ready(|signal| apply_control_signal(&outcome_state, signal));
                for outcome in crate::control_actions::take_weather_pick_outcomes() {
                    finish_weather_pick(&mut outcome_state.borrow_mut(), outcome);
                }
                // Popup network actions: a failure becomes the visible status line; a success clears it.
                let action_outcomes = crate::control_actions::take_network_action_outcomes();
                if !action_outcomes.is_empty() {
                    // The newest failure in the batch stands; a success after it must not clear it.
                    let mut state = outcome_state.borrow_mut();
                    state.snapshot.network_action_error = action_outcomes
                        .into_iter()
                        .filter_map(|outcome| outcome.result.err())
                        .next_back();
                    state.system_reprojection_pending = true;
                }
                let outcomes = crate::control_actions::take_network_secret_outcomes();
                if !outcomes.is_empty() {
                    let mut state = outcome_state.borrow_mut();
                    for outcome in outcomes {
                        if state.snapshot.network_secret_submit_id != Some(outcome.id)
                            || state.snapshot.network_secret_request != Some(outcome.identity)
                        {
                            continue;
                        }
                        state.snapshot.network_secret_submit_id = None;
                        #[allow(clippy::single_match_else)]
                        match outcome.result {
                            Ok(()) => {
                                // Keep a cached pending snapshot from re-adapting this request
                                // after a successful submit until the backend clears it.
                                state.surfaces.password_dismissed = Some(outcome.identity);
                                clear_network_secret(&mut state.snapshot);
                            }
                            Err(()) => {
                                if state
                                    .snapshot
                                    .system
                                    .network
                                    .pending_secret
                                    .as_ref()
                                    .is_some_and(|p| p.request_id == outcome.identity.0)
                                {
                                    state.snapshot.network_secret_error = true;
                                } else {
                                    clear_network_secret(&mut state.snapshot);
                                    state.snapshot.network_action_error = Some(
                                        "Could not submit the password. Try connecting again."
                                            .to_owned(),
                                    );
                                }
                                state.system_reprojection_pending = true;
                            }
                        }
                    }
                }
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| HostError::Control(format!("register mutation fd: {error}")))?;
    }
    // The profiler's periodic window flush is the only timer this loop owns; it must not
    // wake an idle popup host when profiling is off.
    if flamewm_profiler::enabled() {
        reactor
            .register_timer(
                Duration::from_secs(flamewm_profiler::profile_interval_secs()),
                true,
                || {
                    let _ = flamewm_profiler::report_window();
                },
            )
            .map_err(|error| HostError::Control(format!("register profile timer: {error}")))?;
    }
    // Keep the nonblocking stdin description alive until the loop returns.
    let _stdin_file = stdin_holder;

    let event_state = std::rc::Rc::clone(&state);
    let tick_state = std::rc::Rc::clone(&state);
    let tick_input = Arc::clone(&input);
    // Location search completions wake this loop; the tick applies the result.
    let search_wake = crate::weather_host::ResultWake::new()
        .map_err(|error| HostError::Control(format!("search wake pair: {error}")))?;
    state.borrow_mut().snapshot.weather_search.wake = search_wake.waker();
    let search_reader = search_wake.reader();
    reactor
        .register_raw_fd_with_action(search_wake.fd(), calloop::Interest::READ, move |_, _| {
            crate::weather_host::ResultWake::drain(&search_reader);
            flamewm_reactor::FdAction::Continue
        })
        .map_err(|error| HostError::Control(format!("register search result source: {error}")))?;
    // Surfaces are created lazily on OPEN, so zero surfaces is the normal idle
    // state: keep running until shutdown was requested and surfaces are torn down.
    let keep_state = std::rc::Rc::clone(&state);
    // Cloned before the loop borrows the reactor: the tick arms the calendar midnight wake.
    let calendar_wake = reactor.handle();
    let run_result = flamewm_ui_x11::run_surface_runtime_until(
        &mut runtime,
        &mut reactor,
        move |event, runtime| {
            let mut guard = event_state.borrow_mut();
            // Disjoint field borrows through one &mut HostState: route gets
            // &mut surfaces and &mut snapshot in place, no snapshot clone.
            let state = &mut *guard;
            let calendar_before = state.snapshot.calendar.clone();
            let open_before = state.surfaces.open;
            let r2_probe = host_debug_enabled()
                && event.action.phase != ActionPhase::Motion
                && event.action.action != "scroll";
            if r2_probe {
                R2_INGRESS.with(|c| c.set(Some(std::time::Instant::now())));
                flamewm_api::diag_eprintln!(
                    "r2 route t_us={} action={} phase={:?} inside={} x={:.1} y={:.1} surface={:?} audio_open={} audio_tab={:?}",
                    r2_now_us(),
                    event.action.action,
                    event.action.phase,
                    event.action.inside,
                    event.action.x,
                    event.action.y,
                    event.surface,
                    state.surfaces.open == Some(QuickControlKind::Audio),
                    state.snapshot.audio_tab,
                );
            }
            let keep = route_helper_event(
                &event,
                runtime,
                &mut state.surfaces,
                &mut state.snapshot,
                state.dispatcher.as_ref(),
                &mut state.system_reprojection_pending,
                &mut state.focus_pending_flag,
            );
            // Escape or an outside release may have closed the popup inside the route. Tell the
            // parent which lease ended, so its lease and open flags end with the popup.
            if let Some(result) = self_close_result(
                open_before,
                state.surfaces.open,
                &mut state.active_sequence,
            ) {
                send_open_result(Some(result));
            }
            if r2_probe && state.system_reprojection_pending {
                flamewm_api::diag_eprintln!(
                    "r2 flag t_us={} audio_tab={:?}", r2_now_us(), state.snapshot.audio_tab
                );
            }
            if state.snapshot.calendar != calendar_before {
                // Data-only reprojection of the open calendar; no reopen or resize.
                state.system_reprojection_pending = true;
            }
            battery_menu_edge(
                open_before,
                state.surfaces.open,
                &state.snapshot,
                state.dispatcher.as_ref(),
            );
            if !keep {
                state.shutdown = true;
            }
            Ok(())
        },
        move |runtime| {
            // Move newly arrived parent commands into the tick queue.
            {
                // A poisoned queue is still well formed: recover it so commands and EOF keep flowing.
                let mut guard = tick_input
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut state = tick_state.borrow_mut();
                // Move through the same coalescer as ingress so a replaceable
                // feed split across the two queues still collapses; ordered
                // actions keep their exact arrival order.
                while let Some(command) = guard.queue.pop_front() {
                    enqueue_command(&mut state.queue, command);
                }
                if guard.eof {
                    state.shutdown = true;
                }
            }
            tick_host(runtime, &tick_state)?;
            if tick_state.borrow().shutdown {
                // Close and destroy every helper-owned surface. A teardown
                // error is returned so the owner exits nonzero instead of
                // continuing into the known-crashing runtime destructor.
                let mut state = tick_state.borrow_mut();
                let open_before = state.surfaces.open;
                let result = state.surfaces.shutdown(runtime);
                battery_menu_edge(open_before, None, &state.snapshot, state.dispatcher.as_ref());
                result?;
            }
            // The open calendar shows "today", which only moves at local midnight: keep one
            // one-shot wake armed while it is open. A wake left pending by a close fires once at
            // midnight and clears itself; no other popup has a date consumer, so none arms one.
            if tick_state.borrow().surfaces.open == Some(QuickControlKind::Calendar) {
                arm_calendar_midnight(&tick_state, &calendar_wake);
            }
            // Same reactor handle as the calendar wake: it is only a handle to the reactor's timers.
            arm_audio_icon_retry(&tick_state, &calendar_wake);
            Ok(())
        },
        move |runtime| !keep_state.borrow().shutdown || runtime.has_surfaces(),
    )
    .map_err(|error| HostError::Ui(format!("surface runtime: {error:?}")));
    // Final profiler window on clean exit: flush the cadence bucket even
    // when the loop ran fewer than one interval.
    let _ = flamewm_profiler::report_window();
    let shutdown = match run_result {
        Ok(()) => QuickControlShutdown::Completed,
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-quick-control: shutdown failed: {error}");
            QuickControlShutdown::Failed
        }
    };
    // Do not return into SurfaceRuntime/SurfaceController::drop here:
    // its native display teardown runs after the helper's owned surfaces
    // are gone, where unavailable cache-drain support leaves the process
    // vulnerable to the known native teardown crash.
    // This branch is reached only by the dedicated helper process, never by
    // the shell/WM parent.
    std::process::exit(quick_control_exit_code(shutdown));
}

#[cfg(test)]
mod signal_redial_tests {
    use super::signal_redial_delay;
    use std::time::Duration;

    #[test]
    fn redial_backoff_doubles_from_500_ms_and_caps_at_30_s() {
        assert_eq!(signal_redial_delay(0), Duration::from_millis(500));
        assert_eq!(signal_redial_delay(1), Duration::from_secs(1));
        assert_eq!(signal_redial_delay(2), Duration::from_secs(2));
        assert_eq!(signal_redial_delay(6), Duration::from_secs(30));
        assert_eq!(signal_redial_delay(u32::MAX), Duration::from_secs(30));
    }
}
