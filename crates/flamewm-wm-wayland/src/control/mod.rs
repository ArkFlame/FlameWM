//! `com.arkflame.FlameWM1` control service served by the Wayland compositor.
//!
//! The shell and desktop clients talk to this service exactly as they talk to the X11 WM. The
//! engine (`WaylandDesktop`) answers reads from a mirror of the compositor state, which is refreshed
//! before every D-Bus turn. Writes made during a turn only queue `Command`s; they are applied to the
//! compositor after the turn, so no port implementation borrows `State` while the bus is dispatching.
//!
//! D-Bus I/O is driven by the compositor's calloop: a short timer runs one nonblocking bus turn, and
//! every loop dispatch runs one more. A calloop source on the bus fd needs `FdWrapper::new`, which is
//! `unsafe` and forbidden in this crate; `flamewm-reactor` owns raw fd sources.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::background::BackgroundState;
use flamewm_api::display::{
    DisplayMode, DisplaySnapshot, OutputPlacement, OutputSnapshot, TopologyChange,
};
use flamewm_api::input::PointerPosition;
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::ports::{
    ApplicationPort, BackgroundPort, DisplayPort, FdCallback, FdEvents, FdHandle, InputPort,
    MainLoopPort, SessionPort, ShortcutPort, TimerCallback, TimerHandle, TrayPort, WindowPort,
    WorkAreaPort, WorkspacePort,
};
use flamewm_api::resource_status::StatusPublisher;
use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_api::shortcuts::KeyBinding;
use flamewm_api::system::{
    AudioSnapshot, OutputBrightnessLevel, OutputBrightnessSnapshot, ServiceAvailability,
    SystemAction, SystemSnapshot,
};
use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_api::workspace::{WorkspacePlan, WorkspacePlanKind, WorkspaceSnapshot};
use flamewm_api::{
    DesktopAppId, ErrorCode, FlameError, FlameResult, ModeId, OutputId, Rect, Size, TransactionId,
    WindowRef, WorkspaceRef,
};
use flamewm_control_dbus::{ControlServer, ControlSignal, PendingSession, RECONNECT_NAME_TIMEOUT};
use flamewm_control_wire::SwitcherEntry;
use flamewm_integrations_linux::NetworkManagerSlot;
use flamewm_integrations_linux::audio_helper::AudioHelper;
use flamewm_integrations_linux::backlight::BacklightProvider;
use flamewm_integrations_linux::bluetooth::BluetoothDeviceControl;
use flamewm_integrations_linux::{PowerProvider, merge_power};
use flamewm_platform::host::PlatformHost;
use flamewm_platform::system::{MediaAudioKey, MediaBrightnessKey};
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::ping::Ping;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use smithay::wayland::compositor;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::model::{Mode as WindowMode, WindowId};
use crate::state::State;

mod apply;
mod arrangement;
mod displays;
pub(crate) mod exit;
mod media;
mod mirror;
mod ports;
mod preview;
mod publish;
mod service;
mod session;
mod settings;
mod switcher;
#[cfg(test)]
mod tests;
use self::apply::*;
use self::displays::*;
use self::media::*;
use self::mirror::*;
use self::session::*;
pub(crate) use self::settings::nested_output_scale_percent;
#[cfg_attr(not(feature = "drm"), allow(unused_imports))]
pub(crate) use self::settings::output_scale_percent;
pub(crate) use self::settings::startup_settings;
use self::settings::*;
use self::switcher::*;

/// Output name the compositor advertises to the shell; the nested compositor has one output.
const OUTPUT_NAME: &str = "wayland-0";

/// Compositor facts the engine reads. Refreshed by `Service::sync` before each D-Bus turn.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Mirror {
    pub windows: Vec<WindowSnapshot>,
    /// Connected outputs in layout order, with IDs derived from connector names. The
    /// nested backend reports its single output here.
    pub outputs: Vec<OutputSnapshot>,
    /// Native DRM outputs use connector IDs, while the nested output retains its slot ID.
    pub connector_output_ids: bool,
    /// Native X pixels per compositor layout coordinate.
    pub panel_coordinate_scale_percent: u16,
    /// Work area of each output in `outputs`, index-aligned by output id.
    pub work_areas: Vec<(OutputId, Rect)>,
    /// Advances exactly when `outputs` changes; the platform announces the new topology on it.
    pub display_revision: u64,
    pub workspace_count: usize,
    pub active_workspace: usize,
    /// Revision of the workspace topology, advanced by the control service.
    pub workspace_revision: u64,
    pub pointer: (i32, i32),
    /// Titles and app ids are redacted from published snapshots while the session is locked.
    pub session_locked: bool,
    /// Revision of the stored output brightness levels; a key press rebuilds the mirror on it.
    pub output_brightness_revision: u64,
    /// Brightness of each non-panel output, for the system snapshot.
    pub output_levels: Vec<OutputBrightnessLevel>,
}

impl Mirror {
    /// Managed-window count per workspace, as the shared pager occupancy contract expects.
    #[must_use]
    pub fn workspace_occupancy(&self) -> Vec<usize> {
        flamewm_api::workspace::occupancy_counts(
            self.windows.iter().map(|window| window.workspace.index),
            self.workspace_count,
        )
    }
}

/// What the compositor reports for a queued native display command. `Rejected` keeps the reason,
/// so the keep error can say why the layout was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrangementStatus {
    Queued,
    Applied,
    Rejected(&'static str),
}

/// A native display transaction waiting for keep or revert.
struct PendingDisplay {
    id: TransactionId,
    change: PendingChange,
}

enum PendingChange {
    Arrangement {
        before: Vec<OutputPlacement>,
        status: Rc<Cell<ArrangementStatus>>,
    },
    /// `previous` is the output that was primary before the change, with its connector name for
    /// the compositor's restore; `None` when no output was reported primary.
    Primary {
        previous: Option<(OutputId, String)>,
        status: Rc<Cell<ArrangementStatus>>,
    },
}

impl PendingChange {
    fn status(&self) -> ArrangementStatus {
        match self {
            Self::Arrangement { status, .. } | Self::Primary { status, .. } => status.get(),
        }
    }
}

/// Writes queued by the engine during a D-Bus turn and applied to `State` afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Activate(WindowId),
    Minimize(WindowId),
    Restore(WindowId),
    Maximize(WindowId),
    Close(WindowId),
    /// One tooltip picture of a window (`request_window_preview`).
    Preview(WindowId),
    SwitchWorkspace(usize),
    MoveToWorkspace(WindowId, usize),
    /// Starts a program through `State::spawn`, so `XWayland` clients get the compositor's `DISPLAY`.
    Spawn(Vec<String>),
    /// Starts a desktop entry through `State::spawn_application`, with its working directory,
    /// desktop-environment variables and startup-feedback ID.
    LaunchApplication(flamewm_applications::ApplicationSpawn),
    /// Places a window at an absolute rect, from a shell geometry request.
    SetGeometry(WindowId, crate::model::Rect),
    /// Rebuilds the live shortcut table from the shell's committed bindings.
    SetShortcuts(BTreeMap<String, KeyBinding>),
    /// Carries a window to `target` and activates that workspace in one step.
    SwitchWithWindow {
        id: WindowId,
        target: usize,
    },
    /// Applies a validated workspace insert/remove topology change.
    ApplyWorkspacePlan(flamewm_api::workspace::WorkspacePlan),
    /// Starts the lock screen preview (`flamewm-lock --preview`) on `XWayland`.
    LockPreview,
    /// Starts the native screensaver preview (`flamewm-lock --preview-screensaver-wayland`).
    ScreensaverPreview,
    /// Move native outputs together after the control turn.
    SetOutputArrangement(Vec<OutputPlacement>, Rc<Cell<ArrangementStatus>>),
    /// Makes the named connector the reported primary output after the control turn.
    SetPreferredPrimary(String, Rc<Cell<ArrangementStatus>>),
    /// Ends the compositor from inside its event loop. The session wrapper supervises it, so its
    /// exit is what returns the VT to the greeter.
    Logout,
    /// Restarts or powers off the machine after the application windows are asked to close (see
    /// `exit`). Its exit status is reported by the exit commit, not dropped.
    PowerAction(flamewm_api::session::PowerVerb),
}

/// The desktop engine behind `PlatformHost`. It holds only shared handles, never `State`.
pub struct WaylandDesktop {
    mirror: Rc<RefCell<Mirror>>,
    commands: Rc<RefCell<Vec<Command>>>,
    /// Bindings prepared but not yet committed: the shell stages one edit set, then commits it.
    staged_shortcuts: RefCell<Option<BTreeMap<String, KeyBinding>>>,
    pending_arrangement: RefCell<Option<PendingDisplay>>,
    next_display_transaction: Cell<u64>,
}

/// Owns the bus connection and the host for the compositor's lifetime.
pub struct Service {
    server: ControlServer,
    host: RefCell<PlatformHost<WaylandDesktop>>,
    mirror: Rc<RefCell<Mirror>>,
    /// Canonicalises window app ids to desktop-entry ids, the same rule the X11 backend uses.
    catalog: std::sync::Arc<flamewm_applications::ApplicationCatalog>,
    commands: Rc<RefCell<Vec<Command>>>,
    published: RefCell<Vec<WindowSnapshot>>,
    /// Last workspace snapshot whose change was announced, so a busy loop cannot spam signals.
    published_workspaces: RefCell<Option<WorkspaceSnapshot>>,
    /// Last system snapshot announced, so a quiet turn cannot spam the OSD signal.
    published_system: RefCell<Option<SystemSnapshot>>,
    /// Last panels snapshot announced, so an edge or size change is signalled once.
    published_panels: RefCell<Option<PanelsSnapshot>>,
    /// Audio snapshots queued by the helper's reader thread; drained by its calloop wake source.
    audio_updates: Arc<Mutex<Vec<flamewm_api::system::AudioSnapshot>>>,
    /// Keeps the audio helper's wake eventfd open for the lifetime of the service.
    _audio_ping: Option<Ping>,
    /// Wakes the loop when a control bus reconnect attempt, opened on a worker, has finished.
    bus_ping: Ping,
    /// The reconnect attempt in flight on a worker thread, while the control bus is down.
    bus_pending: RefCell<Option<PendingSession>>,
    /// Panel backlight owner shared with the system action handler.
    backlight: Rc<RefCell<BacklightProvider>>,
    /// Output brightness writes queued by the system action handler; `turn` applies them to `State`.
    output_brightness_writes: Rc<RefCell<Vec<flamewm_api::system::OutputBrightnessAction>>>,
    /// `NetworkManager` system-bus provider; an absent bus publishes `Unavailable`, never devices.
    network: Rc<RefCell<NetworkManagerSlot>>,
    /// `BlueZ` facade shared with the action handler and the bus drain (same owner as X11).
    bluetooth: Rc<RefCell<BluetoothDeviceControl>>,
    /// Bluetooth revision last published to the system state; `None` until the first drain publishes.
    bluetooth_published_revision: std::cell::Cell<Option<u64>>,
    /// The loop source on the Bluetooth bus watch, with the `(fd, events, generation)` it was made for.
    /// `after_dispatch` swaps it when the bus drops or reconnects; a reused fd number is told apart by
    /// the generation.
    bluetooth_source: std::cell::Cell<Option<(service::BusWatchKey, RegistrationToken)>>,
    /// `UPower` system-bus provider, the same owner the X11 runtime drives. It supplies the battery when
    /// sysfs has none, and the lid state (`lid_closed`). An absent bus leaves sysfs as the only battery.
    power: RefCell<PowerProvider>,
    /// The loop source on the `UPower` bus watch, keyed like `bluetooth_source`.
    power_source: std::cell::Cell<Option<(service::BusWatchKey, RegistrationToken)>>,
    /// Sysfs battery source for the taskbar indicator. It is merged with `UPower` by `merge_power`, the
    /// same merge the X11 session publishes. It polls on the reactor timer in `install`.
    power_sysfs: RefCell<flamewm_integrations_linux::SysfsPower>,
    /// Applied workspace topology revision. The mirror can temporarily reserve newer revisions
    /// for queued plans during a bus turn.
    workspace_revision: std::cell::Cell<u64>,
    /// Last override-redirect popup given keyboard focus, so focus is taken once per popup.
    popup_focus: RefCell<Option<u32>>,
    switcher: RefCell<Option<Switcher>>,
    /// Settings file mtime last read for the output scale; Settings writes the scale without a
    /// revision bump, so this stamp is what tells the compositor a scale was saved.
    scale_stamp: std::cell::Cell<Option<std::time::SystemTime>>,
    /// `(stamp, count)` last observed for the persisted workspace topology. The count lives in
    /// its own file and is checked at most once per throttle window, so an unchanged file is not
    /// re-read.
    workspace_count_cache: std::cell::Cell<Option<(Option<std::time::SystemTime>, Option<usize>)>>,
    /// `workspaces.conf` beside the settings file. The settings path comes from the process
    /// environment, which does not change while the service runs, so it is resolved once here.
    workspace_count_path: PathBuf,
    /// When the count file was last stat'ed. A turn inside the throttle window keeps the cached count.
    workspace_count_checked_at: std::cell::Cell<Option<Instant>>,
    /// The one timer that re-checks the count when the throttle window ends. Armed only while pending.
    workspace_count_wake: std::cell::Cell<Option<RegistrationToken>>,
    /// `NetworkManager` `(revision, connected)` last published to the system state. A provider that
    /// connects or drops can reuse a revision, so the connection bit is part of the key.
    network_published_key: std::cell::Cell<Option<(u64, bool)>>,
    /// Merged battery revision (sysfs plus `UPower`) last published to the system state.
    power_published_revision: std::cell::Cell<Option<u64>>,
    /// When the settings file was last stat'ed for the output scale. A pointer-moving compositor
    /// dispatches many times per second; without this bound each turn issued a `stat`.
    scale_checked_at: std::cell::Cell<Option<Instant>>,
    /// Worker-parsed settings file for the output scale; the loop reads the finished result only.
    scale_parse: Arc<Mutex<service::ScaleParse>>,
    /// Alt+Tab previews, kept across opens and bounded (see `ThumbCache`).
    thumbs: RefCell<ThumbCache>,
    /// Window the shell asked a tooltip picture of; the next frame takes it.
    preview_wanted: std::cell::Cell<Option<WindowId>>,
    started: Instant,
    /// Set whenever the mirror changed, cleared by the publish in `after_dispatch`. A change seen by
    /// `turn` (which builds the mirror too) must still be announced, so the flag outlives `turn`.
    publish_pending: std::cell::Cell<bool>,
    /// Advanced by `sync` each time the mirror content changes (the session lock is part of the
    /// mirror, so a lock change advances it too). The publish paths derive their snapshots only
    /// from the mirror, so a cache that matched this value stays current until it moves again.
    mirror_generation: std::cell::Cell<u64>,
    /// `mirror_generation` the windows cache last matched. `None` until the first comparison, and
    /// left behind when a failed send restores the old cache, so the next turn compares and retries.
    published_windows_generation: std::cell::Cell<Option<u64>>,
    /// When the windows snapshot was last sent. Snapshots are spaced by `snapshot_gate::SNAPSHOT_MIN_INTERVAL`
    /// (see `publish_windows`), so a burst of title or geometry changes costs one full snapshot per interval.
    windows_emitted_at: std::cell::Cell<Option<Instant>>,
    /// Set when a windows change was held back by the interval. The panels publish waits for the
    /// windows snapshot, so the task strip never names a window the bus has not announced yet.
    windows_held: std::cell::Cell<bool>,
    /// When the system snapshot was last sent; spaced by the same shared interval as the windows list.
    system_emitted_at: std::cell::Cell<Option<Instant>>,
    /// Set when a system change was held back by the interval. The flush timer re-runs `publish_system`.
    system_held: std::cell::Cell<bool>,
    /// True while the calloop timer that re-runs `publish_changes` at the interval end is armed.
    windows_flush_armed: std::cell::Cell<bool>,
    /// `mirror_generation` the workspace cache last matched; same retry rule as the windows cache.
    published_workspaces_generation: std::cell::Cell<Option<u64>>,
    /// `(PlatformHost::panels_revision, session_locked)` the panels cache last matched. The snapshot
    /// is redacted by the lock, so the lock is part of the key. `None` until the first publish; left
    /// behind when a failed send restores the old cache, so the next turn compares and retries.
    published_panels_key: std::cell::Cell<Option<(u64, bool)>>,
    /// Last engine display revision refreshed into the platform host.
    display_engine_revision: std::cell::Cell<Option<u64>>,
    /// True while the calloop timer for the display confirm deadline is armed.
    display_timer: std::cell::Cell<bool>,
    /// Platform display revision last successfully announced.
    published_display_revision: std::cell::Cell<Option<u64>>,
    /// `PlatformHost::settings_generation` the settings-derived chrome was last applied for. `None`
    /// until the first sync, so the first sync applies everything.
    settings_sync_key: std::cell::Cell<Option<u64>>,
    /// Settings generation last delivered to the resource emitter.
    resource_settings_generation: std::cell::Cell<Option<u64>>,
    /// Blue-light config resolved from the settings the last applied sync read. The time of day is
    /// still resolved on every turn from this copy, so the schedule moves without a settings read.
    blue_light_config: std::cell::Cell<Option<flamewm_api::blue_light::BlueLightConfig>>,
    /// The pending calloop timer for the next Night Shift boundary; see `arm_blue_light_wake`.
    blue_light_wake: std::cell::Cell<Option<RegistrationToken>>,
    /// `State::clipboard_history_revision` the host was last given. `None` until the first turn,
    /// so the first turn always publishes the list.
    clipboard_sent: std::cell::Cell<Option<(u64, bool)>>,
    /// Write-readiness source, present only while libdbus has outbound bytes it could not flush.
    write_watch: std::cell::Cell<Option<RegistrationToken>>,
    /// The bus-fd source and the pump generation it was armed for. libdbus closes the fd when the bus
    /// drops the connection and the number can be reused, so the source is removed then, never polled.
    bus_source: std::cell::Cell<Option<(RegistrationToken, u64)>>,
    /// The pending reconnect timer while the bus is down.
    bus_retry: std::cell::Cell<Option<RegistrationToken>>,
    /// Delay before the next reconnect attempt, in milliseconds; doubles up to a cap.
    bus_backoff_ms: std::cell::Cell<u64>,
    /// Armed calloop timer for the earliest request expiry (`NetworkManager`, Bluetooth object list), with
    /// the instant it fires at. A lost reply sends no event, so this timer is the only wake that sweeps it;
    /// see `arm_expiry_wake`.
    expiry_wake: std::cell::Cell<Option<(Instant, RegistrationToken)>>,
}

/// The saved scale of the primary output, read from disk now. `XWayland` clients spawned at `Ready`
/// must see it before the settings poll runs (issue #501). `None` when no settings file is saved.
pub(crate) fn saved_primary_scale_percent(
    drm_layout_initialized: bool,
    primary_name: &str,
) -> Option<u16> {
    // Greeter mode reads no user settings: the caller keeps its product default.
    if crate::greeter::is_active() {
        return None;
    }
    let scales = settings::valid_shell_scales_at(&settings_path())?;
    let key = if drm_layout_initialized {
        crate::output_layout::connector_output_key(primary_name)
    } else {
        OUTPUT_NAME.to_owned()
    };
    Some(settings::scale_or_default(&scales, &key))
}

/// The product settings file. The precedence rule is shared with the X11 window manager in
/// `flamewm_api::paths::settings_path`, so the two sessions cannot resolve different files.
pub(crate) fn settings_path() -> PathBuf {
    flamewm_api::paths::settings_path().0
}

/// Installs the service: connects and turns it on every bus read wake. Outbound bytes that libdbus
/// could not flush are driven by a write-readiness source armed in `after_dispatch`, so an idle
/// compositor has no bus timer at all.
pub fn install(
    state: &mut State,
    status_publisher: Option<StatusPublisher>,
) -> Result<(), Box<dyn Error>> {
    let status_wake = status_publisher.as_ref().and_then(service::status_wake);
    let service = Rc::new(Service::connect(state, status_publisher)?);
    if let Some(source) = status_wake {
        state.loop_handle.insert_source(source, |(), (), _| {})?;
    }
    // The NetworkManager fd is fixed for the provider's lifetime (owner changes arrive as bus
    // messages on it), so one level-triggered source is enough.
    let network = flamewm_reactor::BorrowedRawFd(service.network.borrow().watch().fd);
    state.control = Some(service.clone());
    // Committed settings apply at startup, not only on the first bus wake: otherwise a
    // `colourFilter` (or any chrome setting) stays at its default until something on the bus fires.
    service.sync_chrome_settings(state);
    service.arm_bus_source(state)?;
    state.loop_handle.insert_source(
        Generic::new(network, Interest::READ, Mode::Level),
        |_, _, state| {
            if let Some(service) = state.control.clone() {
                service.drain_network();
            }
            Ok(PostAction::Continue)
        },
    )?;
    // Bluetooth and UPower: their bus watches are re-registered by `after_dispatch` whenever a
    // connection changes.
    service.refresh_bluetooth_source(state);
    service.refresh_power_source(state);
    // Battery, event-driven first: a kernel `power_supply` uevent (battery or AC state change) is
    // the signal to read sysfs. While that source is live the sysfs timer is not armed at all,
    // as in the X11 runtime. Without netlink, or after the socket fails, the timer is the only
    // source and runs at the poll's own deadline.
    let uevents_live = match flamewm_integrations_linux::device_watch::open_kernel_uevents() {
        Ok(uevents) => {
            // A failed registration must not fail the whole install: it falls back to the timer.
            let registered = state.loop_handle.insert_source(
                Generic::new(uevents, Interest::READ, Mode::Level),
                |readiness, socket, state| {
                    if readiness.error {
                        // The kernel socket failed: drop it and fall back to the sysfs timer.
                        if let Some(service) = state.control.clone() {
                            service.power_sysfs.borrow_mut().set_event_driven(false);
                        }
                        if let Err(error) = insert_power_fallback(&state.loop_handle) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: battery fallback timer failed: {error}"
                            );
                        }
                        return Ok(PostAction::Remove);
                    }
                    let events =
                        flamewm_integrations_linux::device_watch::drain_kernel_events(socket);
                    if events.power_supply
                        && let Some(service) = state.control.clone()
                    {
                        service.drain_power_uevent();
                    }
                    if events.rfkill
                        && let Some(service) = state.control.clone()
                    {
                        service.drain_rfkill_uevent();
                    }
                    Ok(PostAction::Continue)
                },
            );
            match registered {
                Ok(_) => {
                    if let Some(service) = state.control.clone() {
                        service.power_sysfs.borrow_mut().set_event_driven(true);
                    }
                    true
                }
                // The socket was moved into the failed insert and is dropped with it, so the timer
                // below is the only battery source.
                Err(_) => false,
            }
        }
        Err(_) => false,
    };
    if !uevents_live {
        insert_power_fallback(&state.loop_handle)?;
    }
    // Starts the first reconcile, which publishes the initial network state.
    service.drain_network();
    service.drain_bluetooth();
    service.drain_power_bus();
    service.drain_power();
    // The initial reconcile may have queued requests; arm their expiry before the loop first blocks.
    service.arm_expiry_wake(state);
    Ok(())
}

/// Arms the sysfs battery timer: a read now and then one reactor timer per poll deadline. The timer
/// reschedules to `next_poll_in`, so the 300 s AC-full cadence applies, and it is dropped when the
/// poll reports event-driven (no deadline), so an idle session with netlink has no battery wakeup.
fn insert_power_fallback(
    handle: &smithay::reexports::calloop::LoopHandle<'static, State>,
) -> Result<(), Box<dyn Error>> {
    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
    handle.insert_source(
        Timer::from_duration(flamewm_integrations_linux::power_sysfs::POLL_INTERVAL),
        |_, (), state| {
            let Some(service) = state.control.clone() else {
                return TimeoutAction::Drop;
            };
            service.drain_power();
            match service.power_poll_delay() {
                Some(delay) => TimeoutAction::ToDuration(delay),
                None => TimeoutAction::Drop,
            }
        },
    )?;
    Ok(())
}

impl Service {
    /// Emits one control signal on the session bus. The caller owns the error: log-and-drop it there
    /// (the publish/switcher pattern) so a failed send never blocks the compositor turn.
    pub(crate) fn emit_control_signal(&self, signal: ControlSignal) -> FlameResult<()> {
        self.server.emit_signal_owned(signal)
    }

    /// Time until the next sysfs battery poll; `None` while the kernel uevent source is live.
    fn power_poll_delay(&self) -> Option<std::time::Duration> {
        self.power_sysfs.borrow().next_poll_in(Instant::now())
    }
}
