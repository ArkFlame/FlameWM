use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use calloop::{Interest, RegistrationToken};
use x11rb::connection::Connection as _;

use crate::{X11Desktop, log_committed_startup_shortcuts};
use flamewm_api::ports::FdEvents;
use flamewm_api::settings::{AppearanceMode, SettingValue, SettingsSnapshot};
use flamewm_api::system::{AudioSnapshot, SystemAction};
use flamewm_applications::ApplicationCatalog;
use flamewm_control_dbus::ControlServer;
use flamewm_control_wire::ControlSignal;
use flamewm_integrations_linux::{
    LinuxIntegrationRuntime, LinuxIntegrationSource, audio_helper::AudioHelper,
};
use flamewm_platform::host::PlatformHost;
use flamewm_reactor::{FdAction, FdReadiness, Reactor};

use flamewm_api::resource_policy::SessionId;

use crate::atoms::AnyError;
use crate::idle;
use crate::resource_emit::ResourceEmitter;
use crate::wm::{WmChangeSet, WmConfig, run_with_hook};

/// Snapshots the audio helper may queue between reactor wakes. Each one is complete, so the oldest
/// is dropped when the queue is full; the newest state is the one the shell must show.
const AUDIO_QUEUE_CAP: usize = 32;

struct WmBuilderFields {
    discover_counter: &'static flamewm_profiler::CounterPoint,
}

fn wm_builder_fields() -> &'static WmBuilderFields {
    use std::sync::OnceLock;
    static FIELDS: OnceLock<WmBuilderFields> = OnceLock::new();
    FIELDS.get_or_init(|| WmBuilderFields {
        discover_counter: Box::leak(Box::new(flamewm_profiler::CounterPoint::new(
            "wm.catalog.discover.count",
        ))),
    })
}

/// Discover-once composition root: single `ApplicationCatalog::discover`
/// per WM process, counted under `wm.catalog.discover.count`. The returned
/// `Arc` is injected into the launch adapter, `DecorationManager`, and the
/// host snapshot; launch/repaint paths never rediscover.
fn discover_catalog_once() -> Result<std::sync::Arc<ApplicationCatalog>, AnyError> {
    wm_builder_fields().discover_counter.increment();
    Ok(ApplicationCatalog::discover()?)
}

/// Callback invoked with the current settings snapshot at each settings sync
/// point (after host start and after every control-channel dispatch). Runs on
/// the WM thread; it must not block.
pub type SettingsObserver = Box<dyn FnMut(&SettingsSnapshot)>;

/// Shared, optional observer handle threaded through the reactor callbacks.
type SharedSettingsObserver = Rc<RefCell<Option<SettingsObserver>>>;

/// Revision of each integration snapshot last handed to the host. `None` means never published, so
/// the first turn always publishes; an equal revision means `snapshot()` would return the same content.
#[derive(Clone, Copy, Default)]
struct PublishedIntegrationRevisions {
    network: Option<u64>,
    power: Option<u64>,
    power_profiles: Option<u64>,
    bluetooth: Option<u64>,
    media: Option<u64>,
    /// Panels revision and live Dock reserve the window manager's output work areas were last computed at.
    panels: Option<(
        u64,
        Option<(flamewm_window_core::dock_reserve::ReserveEdge, i32)>,
    )>,
    /// Lid state the output work areas were last computed at: the outer `Option` is "never
    /// computed", the inner one is "lid unknown". A closed lid withholds the built-in panel.
    // Outer `None`: nothing published yet; inner `None`: lid state unknown.
    #[allow(clippy::option_option)]
    lid_closed: Option<Option<bool>>,
}

/// Wake source for a settings owner (for example the `XSettings` manager). `fd`
/// is watched for read readiness on the reactor; `on_readable` drains the
/// owner's pending events and must not publish. An `Err` or error/hangup
/// readiness removes the registration, so a broken descriptor cannot spin the
/// level-triggered loop.
pub struct SettingsWake {
    pub fd: RawFd,
    pub on_readable: Box<dyn FnMut() -> Result<(), String>>,
}

/// Run the window manager with no settings observer.
pub fn run(config: WmConfig) -> Result<(), AnyError> {
    run_session(config, None, None)
}

/// Run the window manager, notifying `observer` at every settings sync point.
/// When `wake` is given, its descriptor is registered with the reactor so the
/// settings owner is drained on readiness without any timer or poll.
/// Behaviour is otherwise identical to [`run`].
pub fn run_with_settings_observer(
    config: WmConfig,
    observer: impl FnMut(&SettingsSnapshot) + 'static,
    wake: Option<SettingsWake>,
) -> Result<(), AnyError> {
    run_session(config, Some(Box::new(observer)), wake)
}

/// Decide the reactor action for one settings-owner wake. The drain always runs first, because a
/// hangup arrives with the manager's last events still unread. Error or hangup readiness then
/// removes the source. A failed drain removes it too. Only a clean drain on a live connection
/// keeps it registered.
fn settings_wake_step(
    readiness: FdReadiness,
    drain: impl FnOnce() -> Result<(), String>,
) -> FdAction {
    let drained = drain();
    if readiness.error || readiness.hangup {
        eprintln!("flamewm: XSettings manager connection closed; no longer watching it");
        return FdAction::Remove;
    }
    match drained {
        Ok(()) => FdAction::Continue,
        Err(error) => {
            eprintln!("flamewm: XSettings manager wake failed; no longer watching it: {error}");
            FdAction::Remove
        }
    }
}

fn register_settings_wake(
    reactor: &Rc<RefCell<Reactor>>,
    wake: SettingsWake,
) -> Result<RegistrationToken, AnyError> {
    let SettingsWake {
        fd,
        mut on_readable,
    } = wake;
    reactor
        .borrow_mut()
        .register_raw_fd_with_action(fd, Interest::READ, move |_, readiness| {
            settings_wake_step(readiness, &mut on_readable)
        })
        .map_err(Into::into)
}

fn run_session(
    config: WmConfig,
    settings_observer: Option<SettingsObserver>,
    settings_wake: Option<SettingsWake>,
) -> Result<(), AnyError> {
    // One malloc arena and the mmap threshold, pinned before the WM starts its workers.
    flamewm_render_x11::return_large_frees_to_system();
    // This process adopts windows, so its own launches may be judged by the adopted-window count.
    flamewm_applications::launch_watch::observe_windows();
    flamewm_profiler::init_process("flamewm-wm");
    flamewm_debug::init_process("wm");
    let (settings_path, settings_source) = settings_path();
    let config = config.with_persisted_workspaces(&settings_path);
    eprintln!(
        "flamewm-wm: settings path={} source={settings_source}",
        settings_path.display()
    );
    // The session bus is optional at start: windows and keys do not depend on it. A missing bus
    // is retried lazily with capped backoff from the hook (see `refresh_control`).
    // One resource stream per WM process; the pid is the session epoch for the consumer.
    let resource_prefs = persisted_settings()
        .unwrap_or_default()
        .resource_scheduler_prefs();
    let resource_emitter = Rc::new(RefCell::new(ResourceEmitter::new(
        SessionId(format!("x11-{}", std::process::id())),
        &resource_prefs,
    )));
    let resource_status = resource_emitter.borrow().status_publisher();
    // The first `refresh_control` (the first turn) starts the open on a worker thread, so a hung bus
    // never delays startup or the reactor.
    let control_retry = BusRetry::new();
    let control: ControlSlot = Rc::new(RefCell::new(None));
    let reactor =
        Rc::new(RefCell::new(Reactor::new().map_err(|error| {
            crate::startup_failure::startup_stage("reactor", error)
        })?));
    // Runner status changes wake this reactor, so the verdict reaches the bus without a control call.
    let _status_wake = resource_status
        .as_ref()
        .map(|publisher| register_status_wake(&reactor, &control, publisher))
        .transpose()?;
    // Non-fatal: a failed connect leaves the integrations disabled (`None`); a failed start
    // keeps the runtime with only the failing integration degraded. The WM runs either way,
    // and every hook site below treats `None` as "no integration data".
    let integrations: Rc<RefCell<Option<LinuxIntegrationRuntime>>> =
        Rc::new(RefCell::new(connect_integrations()));
    let provider_error = Rc::new(RefCell::new(None));
    let register =
        |source| register_provider_or_degrade(&reactor, &integrations, &provider_error, source);
    let mut network_registration = register(LinuxIntegrationSource::NetworkManager);
    let mut mpris_registration = register(LinuxIntegrationSource::Mpris);
    let mut power_registration = register(LinuxIntegrationSource::Power);
    let mut power_profiles_registration = register(LinuxIntegrationSource::PowerProfiles);
    let mut bluetooth_registration = register(LinuxIntegrationSource::Bluetooth);
    // Kernel uevents, event-driven: a `power_supply` uevent (battery or AC change) reads sysfs
    // immediately, and an `rfkill` uevent (a radio switch changed) re-reads the Bluetooth block.
    // With this source live the 60 s battery fallback poll is disarmed, so an idle session has no
    // battery wakeups; without netlink the poll stays as the only source.
    let uevent_socket = flamewm_integrations_linux::device_watch::open_kernel_uevents();
    let _power_uevent_registration = match uevent_socket {
        Ok(uevents) => {
            let integrations_for_uevent = Rc::clone(&integrations);
            match reactor.borrow_mut().register_fd_with_source_action(
                uevents,
                Interest::READ,
                move |_, source, _readiness| {
                    // A netlink uevent socket never reports a hangup. Its readiness reports an
                    // error only after a receive-queue overrun, and the drain's recv clears that
                    // error. So the source stays armed whatever the readiness says: removing it
                    // would silently end event-driven battery and radio updates for the session.
                    let events =
                        flamewm_integrations_linux::device_watch::drain_kernel_events(source);
                    if (events.power_supply || events.rfkill)
                        && let Some(runtime) = integrations_for_uevent.borrow_mut().as_mut()
                    {
                        if events.power_supply {
                            runtime.refresh_power_sysfs_uevent(Instant::now());
                        }
                        if events.rfkill {
                            runtime.refresh_bluetooth_rfkill();
                        }
                    }
                    FdAction::Continue
                },
            ) {
                Ok(token) => {
                    if let Some(runtime) = integrations.borrow_mut().as_mut() {
                        runtime.set_power_event_driven(true);
                    }
                    Some(token)
                }
                Err(_) => None,
            }
        }
        Err(_) => None,
    };
    crate::startup_failure::mark_startup_stage("integrations");
    // Snapshots from the helper, drained on each reactor wake.
    let audio_queue = Arc::new(Mutex::new(VecDeque::<AudioSnapshot>::new()));
    let audio_queue_for_helper = Arc::clone(&audio_queue);
    let (audio_reader, mut audio_writer) = UnixStream::pair()
        .map_err(|error| crate::startup_failure::startup_stage("audio-wake", error))
        .and_then(|(reader, writer)| {
            reader.set_nonblocking(true)?;
            writer.set_nonblocking(true)?;
            Ok((reader, writer))
        })
        .inspect_err(|_| stop_integrations(&integrations))?;
    let pulse = Rc::new(
        AudioHelper::connect(move |snapshot| {
            {
                let mut queue = audio_queue_for_helper
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if queue.len() >= AUDIO_QUEUE_CAP {
                    queue.pop_front();
                }
                queue.push_back(snapshot);
            }
            // A full wake socket already holds a pending wake, so a failed write loses nothing.
            let _ = audio_writer.write(&[1]);
        })
        .inspect_err(|_| stop_integrations(&integrations))?,
    );
    // Best effort: the one eager spawn. It starts the helper so the first volume key steps from a
    // real snapshot. The helper exits after its idle period; the last snapshot stays until next use.
    let _ = pulse.request_snapshot();
    let audio_updates = Rc::new(RefCell::new(Vec::<AudioSnapshot>::new()));
    let audio_updates_for_callback = Rc::clone(&audio_updates);
    let _audio_registration = match reactor.borrow_mut().register_fd_with_source_action(
        audio_reader,
        Interest::READ,
        move |_, source, _| {
            let mut wake_buffer = [0_u8; 128];
            loop {
                match source.read(&mut wake_buffer) {
                    Ok(0) => return FdAction::Remove,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    // A signal during the read is not a closed source; removing it would strand
                    // every later audio snapshot (the producer only queues while a wake can follow).
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return FdAction::Remove,
                }
            }
            let mut updates = audio_updates_for_callback.borrow_mut();
            let mut queue = audio_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            updates.extend(queue.drain(..));
            FdAction::Continue
        },
    ) {
        Ok(token) => token,
        Err(error) => {
            drop(pulse);
            stop_integrations(&integrations);
            return Err(error.into());
        }
    };
    let host = Rc::new(RefCell::new(None::<PlatformHost<X11Desktop>>));
    let settings_observer: SharedSettingsObserver = Rc::new(RefCell::new(settings_observer));
    let resource_emitter_for_settings = Rc::clone(&resource_emitter);
    let mut external_settings_observer = settings_observer.borrow_mut().take();
    *settings_observer.borrow_mut() = Some(Box::new(move |snapshot| {
        resource_emitter_for_settings
            .borrow_mut()
            .update_settings(snapshot);
        if let Some(observer) = external_settings_observer.as_mut() {
            observer(snapshot);
        }
    }));
    let control_now_ms = Rc::new(Cell::new(0_u64));
    let initial_control = control.borrow().clone();
    let control_registration = match initial_control {
        Some(server) => match register_control(
            &reactor,
            &server,
            &control,
            &host,
            &control_now_ms,
            &settings_observer,
        ) {
            Ok(registration) => Some(registration),
            Err(error) => {
                drop(pulse);
                stop_integrations(&integrations);
                return Err(error);
            }
        },
        None => None,
    };
    let mut control_link = ControlLink {
        slot: Rc::clone(&control),
        registration: control_registration,
        retry: control_retry,
        pending: None,
        status: resource_status,
    };
    // Profiler report timer on the reactor; interval from
    // `FLAMEWM_PROFILE_INTERVAL` (floored at 10s, default 60s), never
    // hardcoded here. No timer thread. Not registered when profiling is off.
    let _profiler_registration = if flamewm_profiler::enabled() {
        Some(
            reactor
                .borrow_mut()
                .register_timer(profile_report_interval(), true, || {
                    let report = flamewm_profiler::report_window();
                    if !report.is_empty() {
                        eprintln!("{report}");
                    }
                })
                .map_err(|error| {
                    stop_integrations(&integrations);
                    AnyError::from(io::Error::other(error.to_string()))
                })?,
        )
    } else {
        None
    };
    let _startup_guard = flamewm_profiler::start("wm.startup.catalog");
    // Non-fatal: a failed discovery leaves an empty catalog and one classified degrade line; the WM
    // keeps managing windows without application launch data.
    let catalog = match discover_catalog_once() {
        Ok(catalog) => catalog,
        Err(error) => {
            eprintln!(
                "{}",
                crate::startup_failure::catalog_degraded_line(&error.to_string())
            );
            std::sync::Arc::new(ApplicationCatalog::default())
        }
    };
    drop(_startup_guard);
    crate::startup_failure::mark_startup_stage("catalog");
    // One worker is sufficient for this single WM; the shared index is built
    // before the event loop and all cold reads/decodes remain off-loop.
    let icon_base = flamewm_integrations_linux::IconResolver::from_environment(
        crate::wm::flamewm_workspace_root(),
        0,
    );
    let icon_index = std::sync::Arc::clone(icon_base.shared_index());
    let icon_base = std::sync::Arc::new(icon_base);
    let icon_service = Rc::new(RefCell::new(
        flamewm_integrations_linux::icon_service::IconService::with_index(
            1,
            128,
            move || icon_base.fork_worker(),
            icon_index,
        ),
    ));
    let Some(icon_fd) = icon_service.borrow().wake_fd() else {
        return Err(crate::startup_failure::startup_stage(
            "icons",
            io::Error::other("IconService wake FD unavailable"),
        ));
    };
    let icon_service_for_wake = Rc::clone(&icon_service);
    let _icon_registration = reactor.borrow_mut().register_raw_fd_with_action(
        icon_fd,
        Interest::READ,
        move |_, _| {
            icon_service_for_wake.borrow_mut().wake_drain();
            FdAction::Continue
        },
    )?;
    // Titlebar backdrop canvas readiness: a worker writes one byte per stored canvas, and the
    // reactor turn ends so the WM repaints the chrome that painted flat while it built.
    let (backdrop_reader, backdrop_writer) = UnixStream::pair()
        .map_err(|error| crate::startup_failure::startup_stage("backdrop-wake", error))?;
    backdrop_reader.set_nonblocking(true)?;
    backdrop_writer.set_nonblocking(true)?;
    crate::frame::titlebar_backdrop::set_canvas_wake(backdrop_writer);
    let _backdrop_wake_registration = reactor.borrow_mut().register_fd_with_source_action(
        backdrop_reader,
        Interest::READ,
        move |_, source, _| {
            let mut wake_buffer = [0_u8; 64];
            loop {
                match source.read(&mut wake_buffer) {
                    Ok(0) => return FdAction::Remove,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    // A signal during the read is not a closed source; removing it would strand
                    // every later audio snapshot (the producer only queues while a wake can follow).
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return FdAction::Remove,
                }
            }
            FdAction::Continue
        },
    )?;
    let _heap_trim_registration = reactor
        .borrow_mut()
        .register_timer(
            STARTUP_HEAP_TRIM_DELAY,
            false,
            flamewm_render_x11::release_free_heap,
        )
        .map_err(|error| AnyError::from(io::Error::other(error.to_string())))?;
    // Settings owner wake: SelectionClear on the manager connection is observed
    // without waiting for the next publish. A failed registration leaves the WM
    // running without live XSettings wake, like a refused claim.
    let _settings_wake_registration = settings_wake.and_then(|wake| {
        register_settings_wake(&reactor, wake)
            .inspect_err(|error| eprintln!("flamewm: XSettings wake not registered: {error}"))
            .ok()
    });
    let catalog_for_hook = std::sync::Arc::clone(&catalog);
    let started = Instant::now();
    let mut host_started = false;
    let integrations_for_hook = Rc::clone(&integrations);
    let provider_error_for_hook = Rc::clone(&provider_error);
    let pulse_for_hook = Rc::clone(&pulse);
    let audio_updates_for_hook = Rc::clone(&audio_updates);
    let reactor_for_hook = Rc::clone(&reactor);
    let battery_menu_open_for_hook = Rc::new(Cell::new(false));
    let battery_menu_open_for_clone = Rc::clone(&battery_menu_open_for_hook);
    let power_cpu_due_for_hook = Rc::new(Cell::new(None::<Instant>));
    // Backlight freshness deadline: the panel is re-read only once it has passed (None reads now).
    let brightness_read_due_for_hook = Rc::new(Cell::new(None::<Instant>));
    // Queued SetBrightness replies and their deadline are drained from the reactor, never on the turn.
    let brightness_wake = brightness_wake::BrightnessWake::new(
        reactor.borrow().handle(),
        Rc::clone(&integrations),
        Rc::clone(&brightness_read_due_for_hook),
    );
    // Lock-before-suspend: no bus connection unless the Settings switch or the env flag enables it. The
    // switch is then live: `publish_settings_snapshot` starts or stops the watcher on each change.
    crate::sleep_lock::install(
        &reactor.borrow().handle(),
        persisted_settings().is_some_and(|settings| settings.effective().lock_on_sleep),
    );
    // Session-bus inhibitions (video, calls) that hold the idle lock and display-off back.
    let _inhibit_service = crate::inhibit_service::start(&reactor.borrow().handle());
    let published_revisions_for_hook = Rc::new(Cell::new(PublishedIntegrationRevisions::default()));
    let host_for_hook = Rc::clone(&host);
    let control_for_hook = Rc::clone(&control);
    let control_now_ms_for_hook = Rc::clone(&control_now_ms);
    let settings_observer_for_hook = Rc::clone(&settings_observer);
    let idle_lock_for_hook = Rc::new(RefCell::new(idle::IdleLock::new()));
    let resource_emitter_for_hook = Rc::clone(&resource_emitter);
    // A RandR change seen during a desktop hold is owed until the hold ends; it is not dropped.
    let topology_resync_owed_for_hook = Rc::new(Cell::new(false));
    // Failed refreshes retried so far, and the owned wake that makes the loop return when a retry is due.
    // An owned slot, not the shared one: the CPU sampler and other owners keep their own deadlines.
    let topology_resync_attempts_for_hook = Rc::new(Cell::new(0_u8));
    let topology_resync_wake_for_hook = reactor.borrow_mut().owned_wake_deadline();
    // Send pacing for the window list and system state: a change inside the shared interval is held.
    let pacing_for_hook = Rc::new(SnapshotPacing::default());

    let result = run_with_hook(
        config,
        &catalog,
        &reactor,
        Rc::clone(&icon_service),
        move |wm, conn, screen, mut changes| {
            wm.apply_decoration_tokens(crate::chrome::live_chrome_tokens())?;
            wm.apply_transition_settings(crate::animation::live_settings())?;
            let root = conn.setup().roots[screen].root;
            // Brightness keys over an external output step that output (DDC or gamma gain) here, before
            // the gamma upload below, so the new level lands this turn. The panel keeps the backlight
            // path in `flush_wm_changes`.
            if !changes.media_brightness_keys.is_empty() {
                if let Some(connector) = wm
                    .pointer_output_connector()
                    .filter(|connector| !flamewm_api::output_brightness::is_panel_connector(connector))
                {
                    for key in changes.media_brightness_keys.iter() {
                        let up = key == flamewm_platform::system::MediaBrightnessKey::Up;
                        crate::output_brightness::step(&connector, up);
                    }
                    changes.media_brightness_keys = Default::default();
                }
            }
            idle_lock_for_hook
                .borrow_mut()
                .turn(&reactor_for_hook, conn.as_ref(), root);
            // Idle dim: re-arms only when its live timeout or the inhibition changed. Runs before the
            // gamma upload below, so a dim or restore lands this turn.
            if let Err(error) = crate::idle_dim::turn(conn.as_ref()) {
                eprintln!("flamewm: idle dim update failed: {error}");
            }
            // MIT-SCREEN-SAVER suspend follows the inhibitions: free unless the held state changed.
            crate::inhibit::apply_suspend(conn.as_ref());
            // Display-off timeouts and pointer acceleration: free unless their live value changed.
            if let Err(error) = crate::display_off::apply(conn.as_ref()) {
                eprintln!("flamewm: idle display-off update failed: {error}");
            }
            if let Err(error) = crate::pointer_input::turn(conn.as_ref()) {
                eprintln!("flamewm: pointer acceleration update failed: {error}");
            }
            // Blue light filter: a no-op unless the committed intensity differs from the last
            // upload, so this costs one thread-local read per turn.
            if let Err(error) =
                crate::blue_light::apply(conn.as_ref(), root, crate::blue_light::config())
            {
                eprintln!("flamewm: blue light filter update failed: {error}");
            }
            // Output scale: a no-op unless the committed scales changed. Runs before the
            // magnifier, whose matrix is composed with it.
            if let Err(error) = crate::output_scale::apply(conn.as_ref(), root) {
                eprintln!("flamewm: output scale update failed: {error}");
            }
            // Magnifier output: a no-op unless the runtime level differs from the last send.
            if let Err(error) =
                crate::zoom_transform::apply(conn.as_ref(), root, crate::zoom::level())
            {
                eprintln!("flamewm: zoom output update failed: {error}");
            }
            refresh_control(
                &reactor_for_hook,
                &mut control_link,
                &host_for_hook,
                &control_now_ms_for_hook,
                &settings_observer_for_hook,
            )?;
            let mut host_guard = host_for_hook.borrow_mut();
            // Scoped per-turn span: the whole-process `wm.loop` guard above has
            // been removed so loop-turn CPU is attributed per turn, not once
            // across the full process lifetime.
            let _turn_guard = flamewm_profiler::start("wm.loop");
            // Root context reads are reused only within this turn (see ports::root_context).
            crate::ports::begin_root_turn();
            if host_guard.is_none() {
                let mut new_host = PlatformHost::new(
                    X11Desktop::from_connection(
                        conn.clone(),
                        screen,
                        std::sync::Arc::clone(&catalog_for_hook),
                        wm.unresponsive_clients(),
                    )?,
                    settings_path.clone(),
                );
                let _ = new_host.replace_applications(catalog_for_hook.all());
                let integrations = Rc::clone(&integrations_for_hook);
                let battery_open = Rc::clone(&battery_menu_open_for_clone);
                let pulse = Rc::clone(&pulse_for_hook);
                new_host.set_system_action_handler(Box::new(move |action, snapshot| {
                    match action {
                        SystemAction::BatteryMenuOpened => battery_open.set(true),
                        SystemAction::BatteryMenuClosed => battery_open.set(false),
                        _ => {}
                    }
                    match action {
                        SystemAction::SetVolume(action) => pulse.set_volume(action),
                        SystemAction::SetMute(action) => pulse.set_mute(action),
                        SystemAction::SetDefaultOutput(action) => pulse.set_default_output(action),
                        SystemAction::SetDefaultInput(action) => pulse.set_default_input(action),
                        SystemAction::SetWifiEnabled(_)
                        | SystemAction::SetBluetoothPowered { .. }
                        | SystemAction::SetBluetoothDiscovering { .. }
                        | SystemAction::SetAirplaneMode(_)
                        | SystemAction::ConnectKnown { .. }
                        | SystemAction::ConnectWifi { .. }
                        | SystemAction::JoinHiddenWifi { .. }
                        | SystemAction::SubmitNetworkSecret { .. }
                        | SystemAction::CancelNetworkSecret { .. }
                        | SystemAction::Disconnect
                        | SystemAction::Scan
                        | SystemAction::Play { .. }
                        | SystemAction::Pause { .. }
                        | SystemAction::PlayPause { .. }
                        | SystemAction::Next { .. }
                        | SystemAction::Previous { .. }
                        | SystemAction::SetBrightness(_)
                        | SystemAction::SetOutputBrightness(_)
                        | SystemAction::SetPowerProfile(_)
                        | SystemAction::BluetoothDevice(_)
                        | SystemAction::VpnConnection(_)
                        | SystemAction::ForgetWifiProfile { .. }
                        | SystemAction::SetWifiProfileAutoconnect { .. }
                        | SystemAction::BatteryMenuOpened
                        | SystemAction::BatteryMenuClosed => {
                            match integrations.borrow_mut().as_mut() {
                                Some(runtime) => runtime.perform_action(
                                    action,
                                    &snapshot.network,
                                    &snapshot.media,
                                ),
                                None => Ok(()),
                            }
                        }
                    }
                }));
                *host_guard = Some(new_host);
            }
            let host = host_guard.as_mut().expect("host initialized");
            if !host_started {
                let _host_guard = flamewm_profiler::start("wm.startup.host");
                host.start()?;
                match host.commit_startup_shortcuts() {
                    Ok(()) => {
                        // Cloning the whole binding map is diagnostics-only: skip it unless key diag is on.
                        if crate::wm::key_diag_enabled() {
                            let snapshot = host.shortcut_snapshot();
                            log_committed_startup_shortcuts(host.engine(), &snapshot.bindings);
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "{}",
                            crate::startup_failure::shortcut_grab_notice(&error.to_string())
                        );
                    }
                }
                publish_settings_snapshot(&settings_observer_for_hook, &host.settings_snapshot());
                host_started = true;
            }
            // ProviderDirty audio domain: drain only snapshots the audio fd delivered. A drain of
            // several changes publishes the final state once; each signal carries the whole snapshot.
            {
                let mut audio_updates = audio_updates_for_hook.borrow_mut();
                let mut audio_changed = false;
                for snapshot in audio_updates.drain(..) {
                    if host.system_mut().update_audio(snapshot) {
                        audio_changed = true;
                    }
                }
                if audio_changed {
                    pacing_for_hook.note_system_changed();
                    // The volume OSD for this change lands on the monitor under the pointer, so the
                    // connector is published with the change, in the same turn the shell reads it.
                    // An unchanged connector makes `update_output_brightness` a no-op.
                    let update = flamewm_api::system::OutputBrightnessSnapshot {
                        pointer_connector: wm.pointer_output_connector(),
                        levels: Vec::new(),
                    };
                    if host.system_mut().update_output_brightness(update) {
                        pacing_for_hook.note_system_changed();
                    }
                }
            }
            if let Some(error) = provider_error_for_hook.borrow_mut().take() {
                return Err(crate::startup_failure::startup_stage("provider", error));
            }
            // ProviderDirty network/media domains: reconcile event-coalesced state
            // without polling; snapshots only refresh on reported change.
            // Time until the armed backlight re-read is due; `None` when that read ran this turn.
            let mut brightness_due_in = None;
            if let Some(integrations) = integrations_for_hook.borrow_mut().as_mut() {
                let reconciled = integrations.reconcile()?;
                // Sysfs battery poll, armed as a reactor wake below; a no-op until it is due.
                integrations.poll_power_sysfs(Instant::now());
                // Arms the reply watch and deadline timer for brightness writes queued by the last turn.
                brightness_wake.arm(integrations);
                // Snapshots are rebuilt only when their revision moved since the last publish;
                // an equal revision means the update would be a no-op. The first turn always
                // publishes because the stored revisions start as `None`.
                let mut published = published_revisions_for_hook.get();
                let network_revision = integrations.network_revision();
                if published.network != Some(network_revision) {
                    let network = integrations.network_snapshot();
                    if host.system_mut().update_network(network) {
                        pacing_for_hook.note_system_changed();
                    }
                    published.network = Some(network_revision);
                }
                let power_revision = integrations.power_revision();
                if published.power != Some(power_revision) {
                    let power = integrations.power_snapshot();
                    if host.system_mut().update_power(power) {
                        pacing_for_hook.note_system_changed();
                    }
                    published.power = Some(power_revision);
                }
                let power_profiles_revision = integrations.power_profiles_revision();
                if published.power_profiles != Some(power_profiles_revision) {
                    let power_profiles = integrations.power_profiles_snapshot();
                    if host.system_mut().update_power_profiles(power_profiles) {
                        pacing_for_hook.note_system_changed();
                    }
                    published.power_profiles = Some(power_profiles_revision);
                }
                let bluetooth_revision = integrations.bluetooth_revision();
                if published.bluetooth != Some(bluetooth_revision) {
                    let bluetooth = integrations.bluetooth_snapshot();
                    if host.system_mut().update_bluetooth(bluetooth) {
                        pacing_for_hook.note_system_changed();
                    }
                    published.bluetooth = Some(bluetooth_revision);
                }
                // The panel backlight is a sysfs read (open/read/close), so it runs only when the
                // ~1 s freshness deadline has passed. A brightness key publishes its stepped level in
                // the key handler below, so the key path is not delayed by this.
                let brightness_now = Instant::now();
                match brightness_read_due_for_hook.get() {
                    // Not due yet: wake at the deadline so an external change is still picked up
                    // within ~1 s without a periodic timer (no wake is armed while no turn runs).
                    Some(due) if brightness_now < due => {
                        brightness_due_in = Some(due - brightness_now);
                    }
                    // A queued write is in flight and the device still reports the level before it:
                    // reading now would revert the stepped level. The reply drain clears the due time.
                    _ if integrations.brightness_write_pending() => {}
                    _ => {
                        brightness_read_due_for_hook
                            .set(Some(brightness_now + std::time::Duration::from_secs(1)));
                        let brightness = integrations.brightness_snapshot();
                        if host.system_mut().update_brightness(brightness) {
                            pacing_for_hook.note_system_changed();
                        }
                    }
                }
                if reconciled {
                    let media_revision = integrations.media_revision();
                    if published.media != Some(media_revision) {
                        let media = integrations.media_snapshot();
                        if host.system_mut().update_media(media) {
                            pacing_for_hook.note_system_changed();
                        }
                        published.media = Some(media_revision);
                    }
                }
                published_revisions_for_hook.set(published);
            }
            refresh_provider(
                &reactor_for_hook,
                &mut network_registration,
                &integrations_for_hook,
                &provider_error_for_hook,
            )?;
            refresh_provider(
                &reactor_for_hook,
                &mut mpris_registration,
                &integrations_for_hook,
                &provider_error_for_hook,
            )?;
            refresh_provider(
                &reactor_for_hook,
                &mut power_registration,
                &integrations_for_hook,
                &provider_error_for_hook,
            )?;
            refresh_provider(
                &reactor_for_hook,
                &mut power_profiles_registration,
                &integrations_for_hook,
                &provider_error_for_hook,
            )?;
            // A bus dropped or reconnected by this turn's reconcile moves the watch to the dormant fd or
            // the new connection; the registration follows it here, so no stale fd stays registered.
            refresh_provider(
                &reactor_for_hook,
                &mut bluetooth_registration,
                &integrations_for_hook,
                &provider_error_for_hook,
            )?;
            // Battery-menu CPU sampling: deadline armed only while the menu is open (zero idle
            // wakeups), and rewritten only when it moves so an idle turn leaves the reactor's
            // earliest-wake cache clean.
            let cpu_owner_open = integrations_for_hook
                .borrow()
                .as_ref()
                .map(flamewm_integrations_linux::LinuxIntegrationRuntime::power_cpu_sampling);
            let (changed, next_cpu_due) = tick_power_cpu(
                power_cpu_wanted(battery_menu_open_for_hook.get(), cpu_owner_open),
                power_cpu_due_for_hook.get(),
                Instant::now(),
                || {
                    integrations_for_hook.borrow_mut().as_mut().is_some_and(
                        flamewm_integrations_linux::LinuxIntegrationRuntime::sample_power_cpu,
                    )
                },
            );
            let previous_cpu_due = power_cpu_due_for_hook.replace(next_cpu_due);
            if cpu_deadline_moved(previous_cpu_due, next_cpu_due) {
                reactor_for_hook.borrow().wake_deadline().set(next_cpu_due);
            }
            if changed
                && host.system_mut().update_power(
                    integrations_for_hook.borrow().as_ref().map_or_else(
                        Default::default,
                        flamewm_integrations_linux::LinuxIntegrationRuntime::power_snapshot,
                    ),
                )
            {
                pacing_for_hook.note_system_changed();
            }
            let now_ms = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
            control_now_ms_for_hook.set(now_ms);
            // Capture the old state BEFORE processing RandR events. Previously the
            // "before" snapshot was taken after refresh, so monitor rearrangements
            // compared equal and emitted neither the display nor panel update.
            // Displays state is compared by revision: the cached snapshot is replaced only through
            // `DisplayService::replace_cached`, which bumps the revision exactly on a change.
            let displays_revision_before = host.displays_revision();
            // Panels state is compared by revision: every mutator bumps it on a real change, and the
            // snapshot is built only from revision-covered state, so an equal revision is an equal
            // snapshot. This keeps the per-turn check free of a full panels clone.
            let panels_revision_before = host.panels_revision();
            // RandR hotplug/mode notifications mark the topology dirty.
            // While a fullscreen client holds a temporary mode, the desktop stays at its recorded
            // geometry: the refresh waits, and the change stays owed until the hold ends.
            // Outputs the user changed through settings are adopted, never restored, even mid-game.
            wm.note_user_mode_outputs(host.engine_mut().take_user_mode_outputs());
            let desktop_held = wm.observe_desktop_mode();
            if wm.take_display_topology_dirty() {
                topology_resync_owed_for_hook.set(true);
            }
            if topology_resync_owed_for_hook.get() && !desktop_held {
                topology_resync_owed_for_hook.set(false);
                topology_resync_wake_for_hook.set(None);
                // A new crtc set must receive the filter again: the cached crtc ids are gone.
                crate::blue_light::invalidate();
                crate::zoom_transform::invalidate();
                crate::output_scale::invalidate();
                match host.display_snapshot() {
                    Ok(displays) => {
                        topology_resync_attempts_for_hook.set(0);
                        if let Err(error) = host.resync_panels_for_displays(&displays) {
                            eprintln!("flamewm: panel resync after display change failed: {error}");
                        }
                    }
                    Err(error) => {
                        eprintln!("flamewm: display topology refresh failed: {error}");
                        // The change stays owed for a bounded number of retries, each one timed by the
                        // owned wake, so the loop does not spin on a server that keeps failing.
                        let attempts = topology_resync_attempts_for_hook.get();
                        match topology_resync::after_failure(attempts) {
                            Some(next) => {
                                topology_resync_attempts_for_hook.set(next);
                                topology_resync_owed_for_hook.set(true);
                                topology_resync_wake_for_hook
                                    .set(Some(Instant::now() + topology_resync::RETRY_DELAY));
                            }
                            None => {
                                topology_resync_attempts_for_hook.set(0);
                                eprintln!(
                                    "flamewm: display topology refresh dropped after {} retries; the next RandR event retries",
                                    topology_resync::RETRY_LIMIT
                                );
                            }
                        }
                    }
                }
            }
            // The transaction is retired before any native call, so a failed or disconnected-output
            // revert is reported once here and never retried; it must not abort the WM loop.
            if let Err(error) = host.tick_display_transactions(now_ms) {
                eprintln!("flamewm: display mode transaction: {error}");
            }
            if host.displays_revision() != displays_revision_before
                && let Some(snapshot) = host.cached_display_snapshot()
            {
                // A timeout-driven mode revert can change geometry without an
                // already-consumed RandR dirty event. Reconcile panels before
                // publishing either snapshot and before recomputing WM struts.
                if let Err(error) = host.resync_panels_for_displays(&snapshot) {
                    eprintln!("flamewm: panel resync after mode transaction failed: {error}");
                }
                emit_control(
                    &control_for_hook,
                    &ControlSignal::DisplaysSnapshotChanged { snapshot },
                );
            }
            // The panel service is changed by resync_panels_for_displays(), not
            // by WmChangeSet. Emit its authoritative snapshot explicitly, including
            // when the only change was an XRandR output-coordinate swap.
            if host.panels_revision() != panels_revision_before {
                let panels_after = host.panels_snapshot();
                emit_control(
                    &control_for_hook,
                    &ControlSignal::PanelsSnapshotChanged {
                        snapshot: panels_after,
                    },
                );
            }
            // Alt+Tab previews: at most one capture per turn, and only while the switcher is open.
            wm.pump_switcher_thumbs();
            // Alt+Tab overlay snapshot: queued by the switcher on each change, emitted once here.
            if let Some(signal) = wm.take_switcher_signal() {
                emit_control(&control_for_hook, &signal);
            }
            flush_wm_changes(host, &control_for_hook, &pacing_for_hook, changes)?;
            // Once per turn: every system change above and in the flush becomes one send, paced by the interval.
            flush_system_signals(host, &control_for_hook, &pacing_for_hook);
            // Output work areas come from panels state plus the live Dock reserve (`set_output_work_areas`
            // applies it). Recompute them when either moved since the last hand-off to the window manager
            // (first turn always runs). A Dock setting change does not move the panels revision.
            // A closed lid withholds the built-in panel from every placement path; the standard
            // rehome pass then moves windows that were parked on it.
            let lid_closed = integrations_for_hook
                .borrow()
                .as_ref()
                .and_then(LinuxIntegrationRuntime::lid_closed);
            let panels_key = (host.panels_revision(), crate::live_settings::dock_reserve());
            let mut published_panels = published_revisions_for_hook.get();
            let lid_moved = published_panels.lid_closed != Some(lid_closed);
            let areas = if !lid_moved && published_panels.panels == Some(panels_key) {
                None
            } else {
                published_panels.panels = Some(panels_key);
                published_panels.lid_closed = Some(lid_closed);
                published_revisions_for_hook.set(published_panels);
                Some(flamewm_window_core::monitor::without_closed_lid_panel(
                    host.output_work_areas(),
                    lid_closed == Some(true),
                    |output| flamewm_window_core::monitor::is_internal_connector(output.0.as_str()),
                ))
            };
            let mut wait =
                crate::wm::next_wait_timeout(now_ms, host.display_transaction_deadline_ms());
            // A scheduled blue-light filter flips on the clock, not on an event: arm the boundary as
            // a wake and keep whichever deadline is nearer.
            if let Some(delay) = flamewm_api::blue_light::refresh_delay(
                crate::blue_light::config(),
                crate::blue_light::local_clock(),
            ) {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // An offline MPRIS bus is retried on backoff; wake at that deadline with no polling.
            let retry_in = integrations_for_hook
                .borrow()
                .as_ref()
                .and_then(|runtime| runtime.next_retry_in(Instant::now()));
            if let Some(delay) = retry_in {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // A down session-bus link retries on its backoff; wake at that deadline with no polling.
            if let Some(delay) = control_retry_wait(&control_link, Instant::now()) {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // The battery re-reads sysfs every 15 s while the session runs; the deadline is the wake.
            let power_poll_in = integrations_for_hook
                .borrow()
                .as_ref()
                .and_then(|runtime| runtime.next_power_poll_in(Instant::now()));
            if let Some(delay) = power_poll_in {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // Backlight freshness deadline armed by the gated read above; none when it ran this turn.
            if let Some(delay) = brightness_due_in {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // Armed only by a close request: the one ping deadline, never a periodic timer.
            if let Some(delay) = wm.ping_wait_timeout(std::time::Instant::now()) {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // Queued switcher captures run next turn; a throttled replacement wakes at its due time.
            if let Some(delay) = wm.switcher_thumbs_wait() {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            // A window list or system snapshot held by the send interval wakes the loop at its end.
            if let Some(delay) = pacing_for_hook.wake_in(Instant::now()) {
                wait = Some(wait.map_or(delay, |current| current.min(delay)));
            }
            drop(host_guard);
            if let Some(areas) = areas {
                wm.set_output_work_areas(areas)?;
            }
            // Cached authoritative state only: no X round trip. Failure is logged, never fatal to the loop.
            if let Err(error) = resource_emitter_for_hook
                .borrow_mut()
                .emit(&wm.resource_facts())
            {
                eprintln!("flamewm: resource snapshot emit failed: {error:?}");
            }
            // Wake the reactor at the pending display revert deadline; None when nothing is pending.
            Ok(wait)
        },
    );
    drop(icon_service);
    drop(pulse);
    resource_emitter.borrow_mut().release_all();
    stop_integrations(&integrations);
    result
}

/// Connects the Linux integrations. A connect failure is logged with its stage and blast radius
/// and yields `None`: the WM starts and runs without the integrations instead of exiting. A
/// `start()` failure is per-integration, not all-or-nothing: the failing provider degrades
/// itself (MPRIS tears its connection down and arms its own backoff retry; an unreachable
/// `NetworkManager` is already an `Unavailable` slot), so the runtime is kept and one bounded
/// retry of `start()` lets the providers after the failed one start. No integration is
/// essential enough to fail startup here; `connect()` failures are only local resource
/// exhaustion (dormant-watch creation), which leaves nothing usable to keep.
fn connect_integrations() -> Option<LinuxIntegrationRuntime> {
    let mut runtime = match LinuxIntegrationRuntime::connect() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!(
                "{}",
                crate::startup_failure::integration_degraded_line("connect", &error.to_string())
            );
            return None;
        }
    };
    if let Err(error) = runtime.start() {
        eprintln!(
            "{}",
            crate::startup_failure::integration_degraded_line("start", &error.to_string())
        );
        // Keep the runtime: providers that already started stay live and the failed one
        // carries its own retry/degraded state. `start()` is idempotent for providers in
        // `Started` state, and a provider that degraded to offline-retry (MPRIS after a
        // failed subscribe) returns `Ok` on the second call, so this one retry advances
        // startup to the remaining providers instead of discarding every integration.
        if let Err(second) = runtime.start() {
            eprintln!(
                "{}",
                crate::startup_failure::integration_degraded_line(
                    "start-retry",
                    &second.to_string()
                )
            );
        }
    }
    Some(runtime)
}

/// Stops the integrations if they are connected; a no-op when they are disabled.
fn stop_integrations(integrations: &RefCell<Option<LinuxIntegrationRuntime>>) {
    if let Some(runtime) = integrations.borrow_mut().as_mut() {
        runtime.stop();
    }
}

/// Sends the system snapshot when a change is pending and the send interval allows it. The revision
/// check drops a send whose revision was already sent. A held change stays dirty for the wake.
fn flush_system_signals<E>(host: &PlatformHost<E>, control: &ControlSlot, pacing: &SnapshotPacing)
where
    E: flamewm_api::ports::EnginePorts,
{
    let revision = host.system_revision();
    if !pacing.take_due_system(Instant::now(), revision) {
        return;
    }
    let snapshot = host.system_snapshot();
    emit_control_owned(control, ControlSignal::SystemSnapshotChanged { snapshot });
    emit_control(control, &ControlSignal::SystemChanged { revision });
}

/// Persisted `cursorTheme` from the settings file at startup, before the session
/// environment is applied. `None` when the file is missing or unparsable.
fn flush_wm_changes<E>(
    host: &mut PlatformHost<E>,
    control: &ControlSlot,
    pacing: &SnapshotPacing,
    mut changes: WmChangeSet,
) -> Result<(), AnyError>
where
    E: flamewm_api::ports::EnginePorts,
{
    // Take the one-shot start-menu request out of the drained set so it is emitted
    // exactly once for this turn and never carried into a later flush.
    let start_menu_toggle = std::mem::take(&mut changes.start_menu_toggle);
    let launcher_toggle = std::mem::take(&mut changes.launcher_toggle);
    let dock_auto_hide_toggle = std::mem::take(&mut changes.dock_auto_hide_toggle);
    let media_audio_keys = std::mem::take(&mut changes.media_audio_keys);
    let media_brightness_keys = std::mem::take(&mut changes.media_brightness_keys);
    let session_lock_edge = changes.session_lock_edge.take();
    for signal in collect_wm_signals(host, pacing, changes, Instant::now()).map_err(any_from_flame)? {
        emit_control(control, &signal);
    }
    if let Some(locked) = session_lock_edge {
        emit_control(
            control,
            &if locked {
                ControlSignal::SessionLocked
            } else {
                ControlSignal::SessionUnlocked
            },
        );
    }
    if start_menu_toggle {
        emit_control(control, &ControlSignal::StartMenuToggleRequested);
    }
    if launcher_toggle {
        emit_control(control, &ControlSignal::LauncherToggleRequested);
    }
    if dock_auto_hide_toggle && let Err(error) = host.toggle_dock_auto_hide() {
        eprintln!("flamewm: dock auto-hide toggle was not applied: {error:?}");
    }
    // Every press of the turn is applied in order, so a held key that repeated twice steps twice.
    for key in media_audio_keys.iter() {
        // A rejected write (stale generation, no sink, Pulse down) must not stop the WM.
        if let Err(error) = host.media_audio_key(key, crate::live_settings::volume_cap_percent()) {
            eprintln!("flamewm: media key {key:?} was not applied: {error:?}");
        }
    }
    // Each press steps from the level the platform already holds. The logind write is only queued,
    // so the device still reports the old level here: it must not be read back, or the OSD would
    // flash the old value and the next press would step from it. The final level is published by
    // the reply drain plus the next turn's backlight read.
    for key in media_brightness_keys.iter() {
        let revision_before = host.system_revision();
        match host.media_brightness_key(key) {
            // A press at the end of the range changes nothing, so it emits nothing.
            Ok(()) => {
                if host.system_revision() != revision_before {
                    pacing.note_system_changed();
                }
            }
            Err(error) => eprintln!("flamewm: brightness key {key:?} was not applied: {error:?}"),
        }
    }
    Ok(())
}

/// Pushes the cached window list when a pending change may go out at `now`. The list is the one the
/// last refresh cached, so a send held by the interval reads the same windows when it finally goes.
fn push_due_windows<E>(
    host: &PlatformHost<E>,
    pacing: &SnapshotPacing,
    now: Instant,
    signals: &mut Vec<ControlSignal>,
) where
    E: flamewm_api::ports::EnginePorts,
{
    if !pacing.take_due_windows(now) {
        return;
    }
    let windows = host.cached_windows().to_vec();
    let revision = windows
        .iter()
        .map(|window| window.state_generation)
        .max()
        .unwrap_or(0);
    signals.push(ControlSignal::WindowsSnapshotChanged { revision, windows });
    signals.push(ControlSignal::WindowsChanged { revision });
}

fn collect_wm_signals<E>(
    host: &mut PlatformHost<E>,
    pacing: &SnapshotPacing,
    changes: WmChangeSet,
    now: Instant,
) -> flamewm_api::FlameResult<Vec<ControlSignal>>
where
    E: flamewm_api::ports::EnginePorts,
{
    let mut signals = Vec::new();
    // Post-refresh reads from the windows branch, reused by the workspaces branch below so the
    // root and the panels are not queried twice in one turn. Nothing between the two reads
    // mutates the desktop (workspace_snapshot and panels_snapshot are read-only), so the reuse
    // is exact.
    let mut refreshed_workspaces = None;
    let mut refreshed_panels = None;
    if changes.windows {
        let panels_before = host.panels_snapshot();
        let occupancy_before = host.workspace_snapshot()?.occupancy;
        // `refresh_windows` caches the port snapshot, and nothing in this turn mutates X state before
        // the signal is built, so the cached windows are exactly this turn's snapshot: no second sweep.
        let refreshed = host.refresh_windows()?;
        if refreshed {
            pacing.note_windows_changed();
        }
        push_due_windows(host, pacing, now, &mut signals);
        if refreshed {
            // Occupancy is window state, so the pager only hears about it when a count moves.
            let workspaces = host.workspace_snapshot()?;
            if workspaces.occupancy != occupancy_before {
                signals.push(ControlSignal::WorkspacesSnapshotChanged {
                    snapshot: workspaces.clone(),
                });
            }
            refreshed_workspaces = Some(workspaces);
        }
        let panels = host.panels_snapshot();
        if panels != panels_before {
            if changes.workspaces {
                // Both branches consume the snapshot, so clone once for the signal and keep the
                // original for the workspaces branch below rather than recomputing it.
                signals.push(ControlSignal::PanelsSnapshotChanged {
                    snapshot: panels.clone(),
                });
                refreshed_panels = Some(panels);
            } else {
                signals.push(ControlSignal::PanelsSnapshotChanged { snapshot: panels });
            }
        } else if changes.workspaces {
            // Unchanged still hands the current value to the workspaces branch, which always
            // publishes the panels snapshot, so it is read at most twice per turn.
            refreshed_panels = Some(panels);
        }
    }
    // A window list held by the interval is sent by a turn that carries no window change of its own.
    if !changes.windows {
        push_due_windows(host, pacing, now, &mut signals);
    }
    if changes.workspaces {
        let snapshot = match refreshed_workspaces {
            Some(snapshot) => snapshot,
            None => host.workspace_snapshot()?,
        };
        let revision = snapshot.revision;
        signals.push(ControlSignal::WorkspacesSnapshotChanged { snapshot });
        signals.push(ControlSignal::WorkspacesChanged { revision });
        signals.push(ControlSignal::PanelsSnapshotChanged {
            snapshot: match refreshed_panels {
                Some(panels) => panels,
                None => host.panels_snapshot(),
            },
        });
    }
    if changes.panels && !changes.windows && !changes.workspaces {
        signals.push(ControlSignal::PanelsSnapshotChanged {
            snapshot: host.panels_snapshot(),
        });
    }
    Ok(signals)
}

/// Records `error` in `slot` unless an earlier error in this turn is already kept.
fn keep_first_error<T>(slot: &RefCell<Option<T>>, error: T) {
    let mut slot = slot.borrow_mut();
    if slot.is_none() {
        *slot = Some(error);
    }
}

fn any_from_flame(error: flamewm_api::FlameError) -> AnyError {
    Box::new(std::io::Error::other(error.to_string()))
}
mod brightness_wake;
mod control;
mod providers;
mod settings;
mod snapshot_pacing;
mod topology_resync;

use control::*;
use providers::*;
use snapshot_pacing::SnapshotPacing;
pub(crate) use settings::settings_path;
use settings::*;
pub use settings::{persisted_appearance, persisted_cursor_theme};

#[cfg(test)]
mod bus_retry_tests;
#[cfg(test)]
mod power_cpu_sampling_tests;
#[cfg(test)]
mod settings_observer_tests;
#[cfg(test)]
mod tests;
