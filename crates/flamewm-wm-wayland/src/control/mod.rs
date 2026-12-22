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

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::background::BackgroundState;
use flamewm_api::blue_light::resolve_at;
use flamewm_api::display::{DisplayMode, DisplaySnapshot, OutputSnapshot};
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
use flamewm_api::system::{AudioSnapshot, ServiceAvailability, SystemAction, SystemSnapshot};
use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_api::workspace::{WorkspacePlan, WorkspacePlanKind, WorkspaceSnapshot};
use flamewm_api::{
    DesktopAppId, ErrorCode, FlameError, FlameResult, ModeId, OutputId, Rect, Size, TransactionId,
    WindowRef, WorkspaceRef,
};
use flamewm_control_dbus::{ControlServer, ControlSignal};
use flamewm_control_wire::SwitcherEntry;
use flamewm_integrations_linux::NetworkManagerSlot;
use flamewm_integrations_linux::audio_helper::AudioHelper;
use flamewm_integrations_linux::backlight::BacklightProvider;
use flamewm_integrations_linux::bluetooth::BluetoothDeviceControl;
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
mod media;
mod mirror;
mod ports;
mod publish;
mod service;
mod session;
mod settings;
mod switcher;
#[cfg(test)]
mod tests;
use self::apply::*;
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
    pub output: Rect,
    pub work_area: Rect,
    pub workspace_count: usize,
    pub active_workspace: usize,
    /// Revision of the workspace topology/active pair, advanced by the control service.
    pub workspace_revision: u64,
    pub pointer: (i32, i32),
    /// Titles and app ids are redacted from published snapshots while the session is locked.
    pub session_locked: bool,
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

/// Writes queued by the engine during a D-Bus turn and applied to `State` afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Activate(WindowId),
    Minimize(WindowId),
    Restore(WindowId),
    Maximize(WindowId),
    Close(WindowId),
    SwitchWorkspace(usize),
    MoveToWorkspace(WindowId, usize),
    /// Starts a program through `State::spawn`, so `XWayland` clients get the compositor's `DISPLAY`.
    Spawn(Vec<String>),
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
    /// Ends the compositor from inside its event loop. The session wrapper supervises it, so its
    /// exit is what returns the VT to the greeter.
    Logout,
}

/// The desktop engine behind `PlatformHost`. It holds only shared handles, never `State`.
pub struct WaylandDesktop {
    mirror: Rc<RefCell<Mirror>>,
    commands: Rc<RefCell<Vec<Command>>>,
    /// Bindings prepared but not yet committed: the shell stages one edit set, then commits it.
    staged_shortcuts: RefCell<Option<BTreeMap<String, KeyBinding>>>,
}

/// Owns the bus connection and the host for the compositor's lifetime.
pub struct Service {
    server: ControlServer,
    host: RefCell<PlatformHost<WaylandDesktop>>,
    mirror: Rc<RefCell<Mirror>>,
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
    /// Panel backlight owner shared with the system action handler.
    backlight: Rc<RefCell<BacklightProvider>>,
    /// `NetworkManager` system-bus provider; an absent bus publishes `Unavailable`, never devices.
    network: Rc<RefCell<NetworkManagerSlot>>,
    /// `BlueZ` facade shared with the action handler and the bus drain (same owner as X11).
    bluetooth: Rc<RefCell<BluetoothDeviceControl>>,
    /// Bluetooth revision last published to the system state; `None` until the first drain publishes.
    bluetooth_published_revision: std::cell::Cell<Option<u64>>,
    /// Sysfs battery source for the taskbar indicator. Wayland had no power source before, so the
    /// battery never appeared in a Wayland session; this polls on the reactor timer in `install`.
    power_sysfs: RefCell<flamewm_integrations_linux::SysfsPower>,
    /// Monotonic workspace revision. X11 advances one per switch; the shell's pager expects the
    /// same discipline, because the activation it sends is revision-fenced.
    workspace_revision: std::cell::Cell<u64>,
    /// Last override-redirect popup given keyboard focus, so focus is taken once per popup.
    popup_focus: RefCell<Option<u32>>,
    switcher: RefCell<Option<Switcher>>,
    /// Settings file mtime last read for the output scale; Settings writes the scale without a
    /// revision bump, so this stamp is what tells the compositor a scale was saved.
    scale_stamp: std::cell::Cell<Option<std::time::SystemTime>>,
    /// `(stamp, count)` last observed for the persisted workspace topology. The count lives in
    /// its own file and is asked for on every turn, so an unchanged file must not be re-read.
    workspace_count_cache: std::cell::Cell<Option<(Option<std::time::SystemTime>, Option<usize>)>>,
    /// When the settings file was last stat'ed for the output scale. A pointer-moving compositor
    /// dispatches many times per second; without this bound each turn issued a `stat`.
    scale_checked_at: std::cell::Cell<Option<Instant>>,
    /// Alt+Tab previews, kept across opens and bounded (see `ThumbCache`).
    thumbs: RefCell<ThumbCache>,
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
    /// `mirror_generation` the workspace cache last matched; same retry rule as the windows cache.
    published_workspaces_generation: std::cell::Cell<Option<u64>>,
    /// `(PlatformHost::panels_revision, session_locked)` the panels cache last matched. The snapshot
    /// is redacted by the lock, so the lock is part of the key. `None` until the first publish; left
    /// behind when a failed send restores the old cache, so the next turn compares and retries.
    published_panels_key: std::cell::Cell<Option<(u64, bool)>>,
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
}

pub(crate) fn settings_path() -> PathBuf {
    if let Some(path) = std::env::var_os("FLAMEWM_SETTINGS_PATH").filter(|value| !value.is_empty())
    {
        return PathBuf::from(path);
    }
    if let Some(dir) = std::env::var_os("FLAMEWM_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return PathBuf::from(dir).join("settings.toml");
    }
    let absolute_env = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    settings_path_from_env(absolute_env("XDG_CONFIG_HOME"), absolute_env("HOME"))
}

/// Pure: the settings file from the XDG config home, else `$HOME/.config`. With neither usable the
/// result is an empty path: it reads as missing (defaults) and is never written, instead of
/// guessing `/root/.config` for an arbitrary user.
pub(crate) fn settings_path_from_env(
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    match xdg_config_home.or_else(|| home.map(|home| home.join(".config"))) {
        Some(config_home) => config_home.join("flamewm").join("settings.toml"),
        None => PathBuf::new(),
    }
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
    let bus = flamewm_reactor::BorrowedRawFd(service.server.watch().fd);
    // The NetworkManager fd is fixed for the provider's lifetime (owner changes arrive as bus
    // messages on it), so one level-triggered source is enough.
    let network = flamewm_reactor::BorrowedRawFd(service.network.borrow().watch().fd);
    state.control = Some(service.clone());
    // Committed settings apply at startup, not only on the first bus wake: otherwise a
    // `colourFilter` (or any chrome setting) stays at its default until something on the bus fires.
    service.sync_chrome_settings(state);
    state.loop_handle.insert_source(
        Generic::new(bus, Interest::READ, Mode::Level),
        |_, _, state| {
            if let Some(service) = state.control.clone() {
                service.turn(state);
            }
            Ok(PostAction::Continue)
        },
    )?;
    state.loop_handle.insert_source(
        Generic::new(network, Interest::READ, Mode::Level),
        |_, _, state| {
            if let Some(service) = state.control.clone() {
                service.drain_network();
            }
            Ok(PostAction::Continue)
        },
    )?;
    let bluetooth = flamewm_reactor::BorrowedRawFd(service.bluetooth.borrow().watch().fd);
    state.loop_handle.insert_source(
        Generic::new(bluetooth, Interest::READ, Mode::Level),
        |_, _, state| {
            if let Some(service) = state.control.clone() {
                service.drain_bluetooth();
            }
            Ok(PostAction::Continue)
        },
    )?;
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
                            eprintln!("flamewm-wayland: battery fallback timer failed: {error}");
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
    service.drain_power();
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

#[cfg(test)]
mod settings_path_fault_tests {
    use super::settings_path_from_env;
    use std::path::PathBuf;

    #[test]
    fn xdg_config_home_wins_over_home() {
        let path =
            settings_path_from_env(Some(PathBuf::from("/xdg")), Some(PathBuf::from("/home/u")));
        assert_eq!(path, PathBuf::from("/xdg/flamewm/settings.toml"));
    }

    #[test]
    fn home_is_used_when_xdg_is_absent() {
        let path = settings_path_from_env(None, Some(PathBuf::from("/home/u")));
        assert_eq!(path, PathBuf::from("/home/u/.config/flamewm/settings.toml"));
    }

    #[test]
    fn empty_home_and_no_xdg_yield_empty_path_not_root_config() {
        let path = settings_path_from_env(None, None);
        assert!(path.as_os_str().is_empty(), "{}", path.display());
    }
}
