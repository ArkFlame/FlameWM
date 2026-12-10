use super::notification_host::{
    bus_retry_delay, display_text, NotificationHost, BUS_RETRY_INTERVAL, NOTIFICATION_ARTIFACT,
    STARTUP_HEAP_TRIM_DELAY,
};
use super::*;

pub(super) fn execute() -> Result<(), String> {
    flamewm_profiler::init_process("flamewm-shell");
    flamewm_debug::init_process("flamewm-shell");
    // Parse the XDG application list on a worker: the first Start or launcher open then only
    // stats the application dirs instead of reading every `.desktop` file on the UI thread.
    flamewm_applications::warm_application_catalog_in_background();
    let total = flamewm_profiler::ProfilePoint::new("shell.startup.total");
    let total_guard = total.start();
    let root = flamewm_ui_x11::root_geometry().unwrap_or((0, 0));
    let (snapshot, signal_client, bus_offline) = match load_panels_bootstrap() {
        Ok((snapshot, signal_client)) => (snapshot, Some(signal_client), false),
        Err(error) => {
            // Logged once. The retry timer below attaches the bus if it appears later.
            eprintln!(
                "flamewm-shell: session control bus unavailable, running without it (retry backoff from {}s): {error}",
                BUS_RETRY_INTERVAL.as_secs()
            );
            (bus_offline::offline_snapshot(root), None, true)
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
            eprintln!("flamewm-shell: settings worker could not start; defaults stay in use");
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
    let loader_root = flamewm_api::paths::workspace_packaged_root();
    // Separate X connection observes freedesktop startup notifications from
    // Flame launchers *and* compliant external launchers (Dolphin/xdg-open).
    // Failure is nonfatal: a missing X observer must not stop the desktop.
    let badge = match launch_feedback::LaunchFeedback::connect(loader_root.clone()) {
        Ok(observer) => Some(Rc::new(RefCell::new(observer))),
        Err(error) => {
            eprintln!("flamewm-shell: launch feedback disabled: {error}");
            None
        }
    };
    let notifications = match NotificationHost::connect(
        &mut runtime,
        &snapshot,
        loader_root.clone(),
    ) {
        Ok(Some(host)) => Some(Rc::new(RefCell::new(host))),
        Ok(None) => None,
        Err(error) => {
            eprintln!(
                "flamewm-shell: native notifications disabled (blast radius: no notifications): {error}"
            );
            None
        }
    };

    // Polkit agent for this session. It registers only when POLKIT_AGENT_CAN_ANSWER is set, so a
    // registered agent always has a prompt card that takes input and answers the helper.
    // Without the system bus or logind the shell runs without one.
    let polkit = if POLKIT_AGENT_CAN_ANSWER {
        match PolkitAgent::connect_system(std::env::var("XDG_SESSION_ID").ok().as_deref(), "C") {
            Ok(agent) => Some(Rc::new(RefCell::new(agent))),
            Err(error) => {
                eprintln!("flamewm-shell: polkit agent disabled: {error}");
                None
            }
        }
    } else {
        eprintln!("flamewm-shell: polkit agent not registered: no prompt answer path yet");
        None
    };

    // Bluetooth pairing agent. It registers only when BLUETOOTH_AGENT_CAN_ANSWER is set, so a
    // registered agent always has a pairing card that answers through `decide`. Without the system
    // bus the shell runs without one.
    let bluetooth = if BLUETOOTH_AGENT_CAN_ANSWER {
        match BluetoothAgent::connect_system() {
            Ok(agent) => Some(Rc::new(RefCell::new(agent))),
            Err(error) => {
                eprintln!("flamewm-shell: bluetooth agent disabled: {error}");
                None
            }
        }
    } else {
        eprintln!("flamewm-shell: bluetooth agent not registered: no pairing card yet");
        None
    };

    let profile_interval = profile_interval_secs();
    let profile_due = Arc::new(AtomicBool::new(false));
    let profile_flag = Arc::clone(&profile_due);

    let dispatcher = flamewm_control_dbus::MutationDispatcher::start(BusKind::Session, 64).ok();
    let mut reactor = {
        let scope = flamewm_profiler::ProfilePoint::new("shell.startup.reactor_enter");
        let _s = scope.start();
        Reactor::new().map_err(|error| format!("create reactor: {error}"))?
    };
    drop(total_guard);
    let clock_due = Arc::new(AtomicBool::new(false));
    // One self-realigning wall-clock timer: fires only at minute boundaries, so the
    // displayed "%H:%M" changes on the tick it is due (no free-running second timer).
    let minute_due = Arc::clone(&clock_due);
    reactor
        .register_wall_clock(SystemWallClock, false, move || {
            minute_due.store(true, Ordering::Release);
        })
        .map_err(|error| format!("register clock timer: {error}"))?;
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
    if bus_offline {
        arm_bus_retry(&reactor.handle(), Rc::clone(&state))?;
    }
    let tray_host =
        flamewm_shell::tray_host::TrayHost::connect().map(|host| Rc::new(RefCell::new(host)));
    state.borrow_mut().tray.clone_from(&tray_host);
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
        let mutation_state = Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(watch_fd, calloop::Interest::READ, move |_, _| {
                flamewm_shell::control_actions::drain_results_with_settings(
                    Some(&wake_dispatcher),
                    |snapshot| {
                        mutation_state
                            .borrow_mut()
                            .apply_settings_snapshot(&snapshot);
                    },
                );
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| format!("register mutation result source: {error}"))?;
    }
    // J07 parent: start the helper asynchronously after panel show. The
    // parent never blocks on the helper; spawn failure is nonfatal.
    state.borrow_mut().start_helper_after_panel();
    if let Some(watch) = state.borrow_mut().start_job_view_provider() {
        let job_state = Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
                job_state.borrow_mut().job_view_ready();
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| format!("register KIO job progress source: {error}"))?;
    }
    if let Some(watch) = state.borrow_mut().start_launcher_entry_provider() {
        let launcher_state = Rc::clone(&state);
        reactor
            .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
                launcher_state.borrow_mut().launcher_entry_ready();
                flamewm_reactor::FdAction::Continue
            })
            .map_err(|error| format!("register Unity launcher progress source: {error}"))?;
    }
    if let Some(host) = tray_host.as_ref() {
        let watch = host.borrow().watch();
        let tray_state = Rc::clone(host);
        reactor
            .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
                match tray_state.borrow_mut().on_ready() {
                    Ok(()) => flamewm_reactor::FdAction::Continue,
                    Err(error) => {
                        eprintln!("flamewm-shell: tray D-Bus source failed: {error}");
                        flamewm_reactor::FdAction::Remove
                    }
                }
            })
            .map_err(|error| format!("register tray source: {error}"))?;
    }
    if let Some(host) = notifications.as_ref() {
        let watch = host.borrow().watch();
        let notification_state = Rc::clone(host);
        reactor
            .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
                match notification_state.borrow_mut().on_ready() {
                    Ok(()) => flamewm_reactor::FdAction::Continue,
                    Err(error) => {
                        eprintln!("flamewm-shell: notification D-Bus source failed: {error}");
                        flamewm_reactor::FdAction::Remove
                    }
                }
            })
            .map_err(|error| format!("register notification source: {error}"))?;
    }
    if let Some(agent) = polkit.as_ref() {
        {
            let mut shell = state.borrow_mut();
            shell.polkit_agent = Some(Rc::clone(agent));
            shell.polkit_reactor = Some(reactor.handle());
        }
        let polkit_dialog = Rc::clone(&state.borrow().polkit_dialog);
        let watch = agent.borrow().watch();
        let polkit_state = Rc::clone(agent);
        // A new prompt changes only the dialog model; the card opens on the next tick. Wake the
        // loop now so the card maps at once instead of at the next scheduled tick.
        let polkit_wake = reactor.wake_deadline();
        reactor
            .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
                let mut agent = polkit_state.borrow_mut();
                match agent.on_ready() {
                    Ok(_) => {
                        drain_polkit_prompts(&mut agent, &polkit_dialog);
                        polkit_wake.set(Some(std::time::Instant::now()));
                        flamewm_reactor::FdAction::Continue
                    }
                    Err(error) => {
                        eprintln!("flamewm-shell: polkit D-Bus source failed: {error}");
                        flamewm_reactor::FdAction::Remove
                    }
                }
            })
            .map_err(|error| format!("register polkit source: {error}"))?;
    }
    if let Some(agent) = bluetooth.as_ref() {
        state.borrow_mut().bluetooth_agent = Some(Rc::clone(agent));
        let watch = agent.borrow().watch();
        let bluetooth_state = Rc::clone(agent);
        // A new prompt changes only the card model; wake the loop so the card maps at once.
        let bluetooth_wake = reactor.wake_deadline();
        reactor
            .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
                match bluetooth_state.borrow_mut().on_ready() {
                    Ok(_) => {
                        bluetooth_wake.set(Some(std::time::Instant::now()));
                        flamewm_reactor::FdAction::Continue
                    }
                    Err(error) => {
                        eprintln!("flamewm-shell: bluetooth D-Bus source failed: {error}");
                        flamewm_reactor::FdAction::Remove
                    }
                }
            })
            .map_err(|error| format!("register bluetooth source: {error}"))?;
    }
    let event_state = Rc::clone(&state);
    let tray_events = tray_host.clone();
    let tick_state = Rc::clone(&state);
    // Signal subscription into the same Reactor: snapshot signals apply
    // their payload directly in `mark_signal` (zero fetch); legacy
    // revision-only signals are ignored for normal refresh. The tick
    // drains applied domains once per turn.
    // The client was subscribed before the bootstrap load (see `load_panels_bootstrap`).
    if let Some(signal_client) = signal_client {
        register_signal_source(&reactor.handle(), &state, signal_client)?;
    }
    if let Some(observer) = badge.as_ref() {
        let observer = Rc::clone(observer);
        let fd = observer.borrow().fd();
        reactor
            .register_raw_fd_with_action(fd, calloop::Interest::READ, move |_, _| {
                match observer.borrow_mut().on_ready() {
                    Ok(()) => flamewm_reactor::FdAction::Continue,
                    Err(error) => {
                        eprintln!("flamewm-shell: launch notification observer ended, launch badges stop until the next session: {error}");
                        flamewm_reactor::FdAction::Remove
                    }
                }
            })
            .map_err(|error| format!("register launch observer: {error}"))?;
    }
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
    // Toast named icons use their own loader; its completion fd now wakes the tick that
    // applies the raster, instead of re-arming a 15 ms timer for the visible toast.
    if let Some(host) = notifications.as_ref() {
        if let Some(toast_icon_fd) = host.borrow().icon_wake_fd() {
            let toast_state = Rc::clone(host);
            reactor
                .register_raw_fd_with_action(toast_icon_fd, calloop::Interest::READ, move |_, _| {
                    if toast_state.borrow().drain_icon_wake() {
                        flamewm_reactor::FdAction::Continue
                    } else {
                        flamewm_reactor::FdAction::Remove
                    }
                })
                .map_err(|error| format!("register toast icon result source: {error}"))?;
        }
    }
    if flamewm_profiler::enabled() {
        reactor
            .register_timer(Duration::from_secs(profile_interval), true, move || {
                profile_flag.store(true, Ordering::Release);
            })
            .map_err(|error| format!("register profile timer: {error}"))?;
    }
    let mut badge_tick = badge;
    let shared_wake = reactor.wake_deadline();
    // Tray-only slot: a silent dbusmenu item sends no D-Bus event, so the loop needs its own
    // one-shot wake at the layout deadline. A separate slot keeps it from clobbering shared_wake.
    let tray_wake = reactor.owned_wake_deadline();
    let tray_wake_host = tray_host.clone();
    let run_result = run_surface_runtime_with_reactor_access(
        &mut runtime,
        &mut reactor,
        {
            let notification_state = notifications.clone();
            move |event: SurfaceEvent, runtime| {
                if tray_events
                    .as_ref()
                    .is_some_and(|host| host.borrow_mut().handle_event(&event, runtime))
                {
                    return Ok(());
                }
                if notification_state
                    .as_ref()
                    .is_some_and(|host| host.borrow_mut().handle_event(&event, runtime))
                {
                    Ok(())
                } else {
                    event_state.borrow_mut().route_event(event, runtime)
                }
            }
        },
        {
            let tick_profile = Arc::clone(&profile_due);
            move |runtime| {
                if tick_profile.swap(false, Ordering::Acquire) {
                    let _ = flamewm_profiler::report_window();
                }
                let pointer = if tick_state.borrow().needs_output_pointer() {
                    badge_tick
                        .as_ref()
                        .and_then(|observer| observer.borrow().pointer_position())
                } else {
                    None
                };
                {
                    // One RefCell borrow across the whole shell turn instead of
                    // re-borrowing the loop state for every step.
                    let mut state = tick_state.borrow_mut();
                    state.set_output_pointer(pointer);
                    state.tick(runtime, &clock_due)?;
                    state.sync_polkit(runtime)?;
                    state.sync_bluetooth(runtime)?;
                    state.tick_tray(runtime);
                    // Re-arm from the post-tick state: a just-started request gets its wake now,
                    // an answered or expired one clears it, so nothing pending means no wake.
                    tray_wake.set(
                        tray_wake_host
                            .as_ref()
                            .and_then(|host| host.borrow().next_deadline()),
                    );
                }
                if let Some(host) = notifications.as_ref() {
                    let mut host = host.borrow_mut();
                    {
                        // The notification surfaces are not part of ShellSurfaces, so the
                        // centre picks up the shell's live settings here, once per revision.
                        let state = tick_state.borrow();
                        host.sync_settings(runtime, state.settings_cache.as_ref());
                    }
                    if let Err(error) = host.tick(runtime, Some(&shared_wake)) {
                        eprintln!("flamewm-shell: notification UI update failed: {error}");
                    }
                }
                let badge_result = badge_tick.as_ref().map(|observer| {
                    let state = tick_state.borrow();
                    observer.borrow_mut().tick(
                        runtime,
                        &state.shell.snapshot().displays,
                        state.settings_cache.as_ref(),
                        std::time::Instant::now(),
                    )
                });
                match badge_result {
                    Some(Ok(Some(next))) => {
                        shared_wake.set(Some(shared_wake.get().map_or(next, |old| old.min(next))));
                    }
                    Some(Err(error)) => {
                        // An unavailable XShape/input overlay may disable the badge,
                        // but must never terminate the shell or its taskbar.
                        eprintln!("flamewm-shell: launch feedback disabled: {error:?}");
                        badge_tick = None;
                    }
                    _ => {}
                }
                Ok(())
            }
        },
    )
    .map_err(|error| format!("surface runtime: {error:?}"));
    if let Some(agent) = polkit.as_ref() {
        if let Err(error) = agent.borrow().shutdown() {
            eprintln!("flamewm-shell: polkit unregister failed: {error}");
        }
    }
    if let Some(agent) = bluetooth.as_ref() {
        if let Err(error) = agent.borrow_mut().shutdown() {
            eprintln!("flamewm-shell: bluetooth unregister failed: {error}");
        }
    }
    run_result
}

/// Registration gate for the polkit agent. Keep false until the prompt UI (`polkit_dialog`) is wired
/// and a password step exists: `polkit-agent-helper-1` via cosmic-osd's socket/binary conversation
/// (`.vendor/cosmic-epoch/cosmic-osd/src/subscriptions/polkit_agent_helper.rs`) or libpolkit-agent
/// sessions as in `.vendor/vela-main/polkit/agent/backend.cpp`, with the `BeginAuthentication` reply
/// deferred to the outcome (`pkagent.c` `finish()` replies ok, or `Error.Cancelled`). A
/// registered agent that cannot answer makes pkexec wait out polkit's timeout.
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
            eprintln!("flamewm-shell: polkit prompt queue full; request refused");
            if let Err(error) = agent.finish(&cookie, AuthOutcome::Failed) {
                eprintln!("flamewm-shell: polkit reply failed: {error}");
            }
        }
    }
}

/// Parent helper program: re-exec this binary with the helper role flag so
/// no second binary or install path is required.
/// Subscribes before the bootstrap load. A signal emitted between a load and a later subscribe is
/// never delivered, so the shell would keep a stale power/system snapshot until the next change.
fn subscribe_then_load<S, T>(
    subscribe: impl FnOnce() -> Result<S, String>,
    load: impl FnOnce() -> Result<T, String>,
) -> Result<(S, T), String> {
    let subscription = subscribe()?;
    Ok((subscription, load()?))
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
        );
        assert_eq!(result, Err("no bus".to_owned()));
        assert!(!*loaded.borrow());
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

fn load_shell_snapshot(client: &ControlClient) -> Result<ShellSnapshot, String> {
    let scope = flamewm_profiler::ProfilePoint::new("shell.startup.bootstrap_call");
    let _s = scope.start();
    ShellSnapshot::load(client)
}

/// Startup bootstrap: control signal subscription, then only the panel snapshot. Settings are
/// fetched afterwards on a worker, so the first panel frame never waits for them.
fn load_panels_bootstrap() -> Result<(ShellSnapshot, ControlSignalClient), String> {
    subscribe_then_load(
        || {
            ControlSignalClient::connect(BusKind::Session)
                .map_err(|error| format!("subscribe control signals: {error}"))
        },
        || {
            let client = connect_control()?;
            load_shell_snapshot(&client)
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
fn load_bootstrap_and_settings() -> Result<(ShellSnapshot, Option<SettingsSnapshot>), String> {
    let client = connect_control()?;
    let snapshot = load_shell_snapshot(&client)?;
    Ok((snapshot, fetch_settings(&client)))
}

fn fetch_settings(client: &ControlClient) -> Option<SettingsSnapshot> {
    match client.call(&flamewm_control_core::ControlRequest::GetSettings) {
        Ok(flamewm_control_core::ControlResponse::Settings(snapshot)) => Some(snapshot),
        Ok(response) => {
            eprintln!("flamewm-shell: GetSettings returned {response:?} (nonfatal)");
            None
        }
        Err(error) => {
            eprintln!(
                "flamewm-shell: GetSettings failed (nonfatal): {}",
                error.message
            );
            None
        }
    }
}

/// Arms the degraded-start bus attach retry chain at its base delay. A repeating timer would keep
/// a wake forever after the bus came back (its callback only checked a flag and returned); this
/// one-shot chain stops the moment an attach succeeds, so the recovered shell parks at zero timer
/// wakeups and any later chain starts back at [`BUS_RETRY_INTERVAL`].
fn arm_bus_retry(
    reactor: &flamewm_reactor::ReactorHandle,
    state: Rc<RefCell<ShellLoop>>,
) -> Result<(), String> {
    arm_bus_retry_attempt(reactor, state, 0)
}

/// One link of the retry chain. `attempt` counts consecutive failures so far and sets this link's
/// delay through [`bus_retry_delay`]; a success ends the chain instead of re-arming it.
fn arm_bus_retry_attempt(
    reactor: &flamewm_reactor::ReactorHandle,
    state: Rc<RefCell<ShellLoop>>,
    attempt: u32,
) -> Result<(), String> {
    let retry_reactor = reactor.clone();
    let retry_state = Rc::clone(&state);
    reactor
        .register_timer(bus_retry_delay(attempt), move || {
            // Only the cheap subscribe and worker spawn happen here; both blocking bootstrap
            // calls run on a worker and land through the wake FD. A failed spawn re-arms the
            // chain; a failed load re-arms it from the wake callback.
            if attach_control_bus_async(&retry_state, &retry_reactor, attempt).is_err() {
                // Inserting a fresh one-shot from inside this callback is supported; the source
                // that just fired drops itself after the callback returns. The next attempt waits
                // longer, bounded by `bus_retry_delay`.
                let _ = arm_bus_retry_attempt(
                    &retry_reactor,
                    Rc::clone(&retry_state),
                    attempt.saturating_add(1),
                );
            }
        })
        .map(|_| ())
        .map_err(|error| format!("register control bus retry: {error}"))
}

/// A bootstrap settings snapshot cannot roll back a revision already applied from a signal.
fn bootstrap_settings_stale(
    current: Option<&SettingsSnapshot>,
    incoming: &SettingsSnapshot,
) -> bool {
    current.is_some_and(|cached| incoming.revision < cached.revision)
}

/// Late attach for a shell that started without the bus. Only the cheap signal subscribe and
/// worker spawn run on the reactor thread: the two blocking bootstrap calls run on a worker and
/// are applied through the wake FD. The signal source is registered *after* the bootstrap, so
/// signals queued during the load are delivered last and their newer revisions win.
fn attach_control_bus_async(
    state: &Rc<RefCell<ShellLoop>>,
    reactor: &flamewm_reactor::ReactorHandle,
    attempt: u32,
) -> Result<(), String> {
    let signal_client = ControlSignalClient::connect(BusKind::Session)
        .map_err(|error| format!("subscribe control signals: {error}"))?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<
        Result<(ShellSnapshot, Option<SettingsSnapshot>), String>,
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
                Ok(Ok((snapshot, settings))) => {
                    applied.set(true);
                    let current = wake_state.borrow().settings_cache.clone();
                    let settings = settings
                        .filter(|incoming| !bootstrap_settings_stale(current.as_ref(), incoming));
                    wake_state
                        .borrow_mut()
                        .apply_bus_bootstrap(snapshot, settings);
                    if let Some(client) = client_slot.borrow_mut().take() {
                        if let Err(error) =
                            register_signal_source(&wake_reactor, &wake_state, client)
                        {
                            eprintln!("flamewm-shell: recovery signal source failed: {error}");
                        }
                    }
                    eprintln!("flamewm-shell: session control bus attached");
                }
                Ok(Err(error)) => {
                    applied.set(true);
                    eprintln!("flamewm-shell: session control bus attach failed: {error}");
                    let _ = arm_bus_retry_attempt(
                        &wake_reactor,
                        Rc::clone(&wake_state),
                        attempt.saturating_add(1),
                    );
                }
                Err(_) => return flamewm_reactor::FdAction::Continue,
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
) -> Result<(), String> {
    // Leak the client for process lifetime: its pump fd must stay open for the reactor
    // registration, and the reactor never owns the descriptor.
    let client: &'static ControlSignalClient = Box::leak(Box::new(client));
    let watch = client.watch();
    let signal_state = Rc::clone(state);
    let retry_reactor = reactor.clone();
    let retry_state = Rc::clone(state);
    reactor
        .register_raw_fd_with_action(watch.fd, signal_interest(watch.events), move |_, _| {
            match client.on_ready(|signal: ControlSignal| {
                signal_state.borrow_mut().note_signal(&signal);
            }) {
                Ok(_) => flamewm_reactor::FdAction::Continue,
                Err(error) => {
                    eprintln!("flamewm-shell: control signal source failed: {error}");
                    // The fd is level-triggered: a dead bus would keep it readable and spin the
                    // loop. Drop the source and re-attach through the bounded bus retry chain,
                    // which opens a fresh client and re-registers this source on success.
                    if let Err(error) = arm_bus_retry(&retry_reactor, Rc::clone(&retry_state)) {
                        eprintln!("flamewm-shell: control bus re-attach not armed: {error}");
                    }
                    flamewm_reactor::FdAction::Remove
                }
            }
        })
        .map(|_| ())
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
    runtime
        .with_document(surfaces.start, |document| {
            async_projection::project_start_rail(
                document,
                start_model,
                start::StartCategory::All,
                "",
                &snapshot.session,
                false,
                false,
                None,
                0,
            )
        })
        .map_err(|error| format!("project start: {error:?}"))?;
    runtime
        .with_document(surfaces.start_flyout, |document| {
            async_projection::project_start_flyout(
                document,
                start_model,
                start::StartCategory::All,
                "",
                &snapshot.session,
                None,
                0,
                false,
            )
        })
        .map_err(|error| format!("project start flyout: {error:?}"))?;
    Ok(())
}

fn signal_interest(events: FdEvents) -> calloop::Interest {
    match (
        events.contains(FdEvents::READABLE),
        events.contains(FdEvents::WRITABLE),
    ) {
        (true, true) => calloop::Interest::BOTH,
        (false, true) => calloop::Interest::WRITE,
        _ => calloop::Interest::READ,
    }
}

fn profile_interval_secs() -> u64 {
    flamewm_profiler::profile_interval_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_reactor::WallClockSource;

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
}
