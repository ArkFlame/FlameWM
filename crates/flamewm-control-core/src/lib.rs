//! Transport-neutral Flame Control protocol and dispatcher.
//!
//! Transport adapters map these typed requests/responses onto
//! `com.arkflame.FlameWM1` without putting D-Bus into product policy crates. The native WM path
//! uses the external-reactor `dbus` adapter so `FlameWM` retains one desktop event loop.

use core::fmt;

use flamewm_api::applications::{ApplicationLaunchOptions, DesktopApplication};
use flamewm_api::display::{DisplaySnapshot, OutputPlacement, Rotation, TopologyChange};
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::ports::EnginePorts;
use flamewm_api::resource_status::ResourceStatus;
use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_api::settings::{SettingsSnapshot, SettingsTransaction};
use flamewm_api::shell_bootstrap::ShellBootstrapSnapshot;
use flamewm_api::shortcuts::ShortcutSnapshot;
use flamewm_api::system::{SystemAction, SystemSnapshot};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::workspace::WorkspaceSnapshot;
use flamewm_api::{
    DesktopAppId, ErrorCode, FlameError, ModeId, OutputId, PanelEdge, Rect, TransactionId,
    WindowRef,
};
use flamewm_platform::host::PlatformHost;

pub mod mutations;

pub use mutations::{ControlMutation, ControlMutationQueue, ControlMutationResult, MutationLane};

pub const BUS_NAME: &str = "com.arkflame.FlameWM1";
pub const OBJECT_PATH: &str = "/com/arkflame/FlameWM1";
pub const IFACE_ROOT: &str = "com.arkflame.FlameWM1";
pub const IFACE_SETTINGS: &str = "com.arkflame.FlameWM1.Settings";
pub const IFACE_WORKSPACES: &str = "com.arkflame.FlameWM1.Workspaces";
pub const IFACE_DISPLAYS: &str = "com.arkflame.FlameWM1.Displays";
pub const IFACE_SHORTCUTS: &str = "com.arkflame.FlameWM1.Shortcuts";
pub const IFACE_PANELS: &str = "com.arkflame.FlameWM1.Panels";
pub const IFACE_SESSION: &str = "com.arkflame.FlameWM1.Session";
pub const IFACE_WINDOWS: &str = "com.arkflame.FlameWM1.Windows";
pub const IFACE_APPLICATIONS: &str = "com.arkflame.FlameWM1.Applications";
pub const IFACE_SYSTEM: &str = "com.arkflame.FlameWM1.System";
pub const IFACE_WEATHER: &str = "com.arkflame.FlameWM1.Weather";
pub const IFACE_CLIPBOARD: &str = "com.arkflame.FlameWM1.Clipboard";
pub const IFACE_DESKTOP: &str = "com.arkflame.FlameWM1.Desktop";
pub const IFACE_RESOURCE_SCHEDULER: &str = "com.arkflame.FlameWM1.ResourceScheduler";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    #[must_use]
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let parsed = Self::new(major, minor, patch);
        (parsed.to_string() == value).then_some(parsed)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[must_use]
pub const fn current_version() -> Version {
    Version::new(0, 1, 4)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlRequest {
    Ping,
    GetVersion,
    GetCapabilities,
    GetShellBootstrap,
    /// Read-only resource scheduler status. Same-UID session bus is the boundary; redacted while
    /// locked by the WM-supplied status publisher.
    ResourceSchedulerStatus,
    GetWindows,
    GetApplications,
    LaunchApplication {
        app: DesktopAppId,
        options: ApplicationLaunchOptions,
    },
    /// One picture of a window for the taskbar tooltip; answered by `WindowPreview`.
    RequestWindowPreview(WindowRef),
    ActivateWindow(WindowRef),
    MinimizeWindow(WindowRef),
    RestoreWindow(WindowRef),
    CloseWindow(WindowRef),
    GetSettings,
    ApplySettings(SettingsTransaction),
    GetWorkspaces,
    ActivateWorkspace {
        index: usize,
        expected_revision: u64,
    },
    InsertWorkspaceAfter {
        index: usize,
        expected_revision: u64,
    },
    RemoveWorkspace {
        index: usize,
        expected_revision: u64,
    },
    /// Moves one managed window onto workspace `index` without switching to it. The window
    /// reference is generation-checked; `expected_revision` fences the workspace topology.
    MoveWindowToWorkspace {
        window: WindowRef,
        index: usize,
        expected_revision: u64,
    },
    /// Moves one managed window to the connected output `output`, keeping its place in that work
    /// area. The window reference is generation-checked; the backend rejects unknown outputs.
    MoveWindowToOutput {
        window: WindowRef,
        output: OutputId,
    },
    GetDisplays,
    BeginDisplayMode {
        output: OutputId,
        mode: ModeId,
        expected_generation: u64,
        now_ms: u64,
    },
    KeepDisplayMode {
        transaction: TransactionId,
        now_ms: u64,
    },
    RevertDisplayMode {
        transaction: TransactionId,
    },
    SetPrimaryDisplay {
        output: OutputId,
        expected_generation: u64,
        now_ms: u64,
    },
    SetDisplayRotation {
        output: OutputId,
        rotation: Rotation,
        expected_generation: u64,
        now_ms: u64,
    },
    SetDisplayArrangement {
        placements: Vec<OutputPlacement>,
        expected_generation: u64,
        now_ms: u64,
    },
    SetShellScale {
        output: OutputId,
        percent: u16,
        expected_revision: u64,
    },
    GetShortcuts,
    SetShortcut {
        action: String,
        binding: String,
        expected_revision: u64,
    },
    ClearShortcut {
        action: String,
        expected_revision: u64,
    },
    ResetShortcut {
        action: String,
        expected_revision: u64,
    },
    /// Suspends every WM shortcut grab so Settings receives raw keys (bare Super included).
    /// Refused with `Busy` while another lease is held. Restored by `EndHotkeyCapture`.
    BeginHotkeyCapture {
        action: String,
        expected_revision: u64,
    },
    /// Ends the lease returned by `BeginHotkeyCapture` and restores the grab set.
    EndHotkeyCapture {
        lease: u64,
    },
    GetPanels,
    SetPanelEdge {
        output: OutputId,
        edge: PanelEdge,
        expected_revision: u64,
    },
    SetPanelSize {
        output: OutputId,
        logical_size: u16,
        expected_revision: u64,
    },
    PinApp {
        app: DesktopAppId,
        expected_revision: u64,
    },
    UnpinApp {
        app: DesktopAppId,
        expected_revision: u64,
    },
    ReorderTask {
        entry_id: flamewm_api::TaskEntryId,
        index: usize,
        expected_revision: u64,
    },
    GetSessionCapabilities,
    SessionAction(SessionAction),
    GetSystem,
    SystemAction {
        action: SystemAction,
        expected_revision: u64,
    },
    /// Latest shell-published weather payload (revision 0 when none).
    GetWeatherFeed,
    /// Shell publishes the encoded weather feed; the host answers `Changed` and the bus
    /// emits `WeatherFeedChanged` only when the payload changed.
    PublishWeatherFeed {
        payload: String,
    },
    /// Clipboard history (ids and previews only), newest first.
    ListClipboardHistory,
    /// Makes listed entry `id` the CLIPBOARD selection (applied after the control turn).
    SelectClipboardHistory {
        id: u64,
    },
    /// Drops listed entry `id` from the clipboard history; the CLIPBOARD selection stays as it is.
    RemoveClipboardHistory {
        id: u64,
    },
    /// Empties the clipboard history.
    ClearClipboardHistory,
    /// Shows the desktop selection rubber band at `rect` (desktop-window logical px). Sent with
    /// no reply expected; only a backend with `desktop.marquee-overlay` honours it. The band is a
    /// ring only, identical to the snap preview; there is no fill and no fill parameter. See the
    /// compositor's `marquee.rs` before changing this.
    DesktopMarqueeBegin {
        rect: Rect,
    },
    /// Moves the shown marquee to `rect`. Coalesced by the sender; no reply expected.
    DesktopMarqueeUpdate {
        rect: Rect,
    },
    /// Hides the marquee. Sent with no reply expected; idempotent.
    DesktopMarqueeEnd,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlResponse {
    Pong,
    Version(Version),
    Capabilities(Vec<String>),
    ShellBootstrap(ShellBootstrapSnapshot),
    ResourceSchedulerStatus(ResourceStatus),
    Windows(Vec<WindowSnapshot>),
    Applications(Vec<DesktopApplication>),
    Settings(SettingsSnapshot),
    Workspaces(WorkspaceSnapshot),
    Displays(DisplaySnapshot),
    Transaction(TransactionId),
    Shortcuts(ShortcutSnapshot),
    CaptureLease(u64),
    Panels(PanelsSnapshot),
    SessionCapabilities(SessionCapabilities),
    Changed(bool),
    System(SystemSnapshot),
    WeatherFeed(flamewm_api::weather::WeatherFeedSnapshot),
    ClipboardHistory(Vec<flamewm_api::clipboard::ClipboardHistoryEntry>),
    Unit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlError {
    pub name: &'static str,
    pub code: ErrorCode,
    pub message: String,
}

impl From<FlameError> for ControlError {
    fn from(error: FlameError) -> Self {
        Self {
            name: error_name(error.code),
            code: error.code,
            message: error.message,
        }
    }
}

#[must_use]
pub const fn error_name(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::InvalidArgument => "com.arkflame.FlameWM1.Error.InvalidArgument",
        ErrorCode::NotFound => "com.arkflame.FlameWM1.Error.NotFound",
        ErrorCode::StaleRevision => "com.arkflame.FlameWM1.Error.StaleRevision",
        ErrorCode::Conflict => "com.arkflame.FlameWM1.Error.Conflict",
        ErrorCode::Busy => "com.arkflame.FlameWM1.Error.Busy",
        ErrorCode::Unsupported => "com.arkflame.FlameWM1.Error.Unsupported",
        ErrorCode::Unavailable => "com.arkflame.FlameWM1.Error.Unavailable",
        ErrorCode::PermissionDenied => "com.arkflame.FlameWM1.Error.PermissionDenied",
        ErrorCode::Timeout => "com.arkflame.FlameWM1.Error.Unavailable",
        ErrorCode::IoFailure => "com.arkflame.FlameWM1.Error.InternalFailure",
        ErrorCode::EngineRejected => "com.arkflame.FlameWM1.Error.InternalFailure",
        ErrorCode::InternalFailure => "com.arkflame.FlameWM1.Error.InternalFailure",
    }
}

fn unit(result: Result<(), FlameError>) -> Result<ControlResponse, ControlError> {
    result
        .map(|()| ControlResponse::Unit)
        .map_err(ControlError::from)
}

/// Caller-supplied launch lists are appended verbatim to the spawned argv, so a
/// hostile bus peer could otherwise hand a single message millions of strings.
/// Real callers pass one URI (file handler) or none (shell launchers).
const MAX_LAUNCH_ARGUMENTS: usize = 1024;
const MAX_LAUNCH_ARGUMENT_BYTES: usize = 4096;

fn validate_launch_options(options: &ApplicationLaunchOptions) -> Result<(), ControlError> {
    let bounded = |values: &[String]| {
        values.len() <= MAX_LAUNCH_ARGUMENTS
            && values
                .iter()
                .all(|value| value.len() <= MAX_LAUNCH_ARGUMENT_BYTES)
    };
    if bounded(&options.extra_args) && bounded(&options.uris) {
        return Ok(());
    }
    Err(ControlError::from(FlameError::new(
        ErrorCode::InvalidArgument,
        "application launch arguments are too large",
    )))
}

pub struct Dispatcher;

impl Default for Dispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Dispatcher {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// `resource_status` is the WM-published snapshot for `ResourceSchedulerStatus`; transports
    /// pass `None` for every other request.
    pub fn dispatch<E: EnginePorts>(
        &self,
        host: &mut PlatformHost<E>,
        request: ControlRequest,
        resource_status: Option<ResourceStatus>,
    ) -> Result<ControlResponse, ControlError> {
        let response = match request {
            ControlRequest::Ping => ControlResponse::Pong,
            ControlRequest::GetVersion => ControlResponse::Version(current_version()),
            ControlRequest::ResourceSchedulerStatus => {
                ControlResponse::ResourceSchedulerStatus(resource_status.ok_or_else(|| {
                    ControlError::from(FlameError::new(
                        ErrorCode::Unavailable,
                        "resource status unavailable",
                    ))
                })?)
            }
            ControlRequest::GetCapabilities => {
                ControlResponse::Capabilities(host.capabilities().items().to_vec())
            }
            ControlRequest::GetShellBootstrap => {
                // The WM can publish its EWMH identity before RandR finishes
                // exposing a drawable output. Snapshot panels only after the
                // current display refresh and panel reconciliation.
                let displays = host.display_snapshot()?;
                host.resync_panels_for_displays(&displays)?;
                host.refresh_windows()?;
                // `refresh_windows` already ran the port snapshot and cached it, and nothing
                // below mutates the desktop before the response is built, so reuse it instead
                // of sweeping every window property a second time.
                let windows = host.cached_windows().to_vec();
                ControlResponse::ShellBootstrap(ShellBootstrapSnapshot {
                    windows,
                    workspaces: host.workspace_snapshot()?,
                    panels: host.panels_snapshot(),
                    applications: host.search_applications(""),
                    session: host.session_capabilities(),
                    displays,
                    system: host.system_snapshot(),
                })
            }
            ControlRequest::GetWindows => {
                host.refresh_windows()?;
                // Same reuse as `GetShellBootstrap`: the refresh cached this turn's snapshot.
                ControlResponse::Windows(host.cached_windows().to_vec())
            }
            ControlRequest::GetApplications => {
                ControlResponse::Applications(host.search_applications(""))
            }
            ControlRequest::LaunchApplication { app, options } => {
                validate_launch_options(&options)?;
                unit(host.launch_application(&app, &options))?
            }
            ControlRequest::ActivateWindow(window) => unit(host.activate_window(window))?,
            ControlRequest::MinimizeWindow(window) => unit(host.minimize_window(window))?,
            ControlRequest::RestoreWindow(window) => unit(host.restore_window(window))?,
            ControlRequest::CloseWindow(window) => unit(host.close_window(window))?,
            ControlRequest::RequestWindowPreview(window) => {
                unit(host.request_window_preview(window))?
            }
            ControlRequest::GetSettings => ControlResponse::Settings(host.settings_snapshot()),
            ControlRequest::ApplySettings(transaction) => {
                ControlResponse::Settings(host.apply_settings(&transaction)?)
            }
            ControlRequest::GetWorkspaces => {
                ControlResponse::Workspaces(host.workspace_snapshot()?)
            }
            ControlRequest::ActivateWorkspace {
                index,
                expected_revision,
            } => unit(host.activate_workspace(index, expected_revision))?,
            ControlRequest::InsertWorkspaceAfter {
                index,
                expected_revision,
            } => unit(host.insert_workspace_after(index, expected_revision))?,
            ControlRequest::RemoveWorkspace {
                index,
                expected_revision,
            } => unit(host.remove_workspace(index, expected_revision))?,
            ControlRequest::MoveWindowToWorkspace {
                window,
                index,
                expected_revision,
            } => unit(host.move_window_to_workspace(window, index, expected_revision))?,
            ControlRequest::MoveWindowToOutput { window, output } => {
                unit(host.move_window_to_output(window, &output))?
            }
            ControlRequest::GetDisplays => ControlResponse::Displays(host.display_snapshot()?),
            ControlRequest::BeginDisplayMode {
                output,
                mode,
                expected_generation,
                now_ms,
            } => ControlResponse::Transaction(host.begin_display_mode(
                &output,
                mode,
                expected_generation,
                now_ms,
            )?),
            ControlRequest::SetPrimaryDisplay {
                output,
                expected_generation,
                now_ms,
            } => ControlResponse::Transaction(host.begin_display_topology(
                &TopologyChange::SetPrimary(output),
                expected_generation,
                now_ms,
            )?),
            ControlRequest::SetDisplayRotation {
                output,
                rotation,
                expected_generation,
                now_ms,
            } => ControlResponse::Transaction(host.begin_display_topology(
                &TopologyChange::SetOrientation { output, rotation },
                expected_generation,
                now_ms,
            )?),
            ControlRequest::SetDisplayArrangement {
                placements,
                expected_generation,
                now_ms,
            } => ControlResponse::Transaction(host.begin_display_topology(
                &TopologyChange::SetArrangement(placements),
                expected_generation,
                now_ms,
            )?),
            ControlRequest::KeepDisplayMode {
                transaction,
                now_ms,
            } => unit(host.keep_display_mode(transaction, now_ms))?,
            ControlRequest::RevertDisplayMode { transaction } => {
                unit(host.revert_display_mode(transaction))?
            }
            ControlRequest::SetShellScale {
                output,
                percent,
                expected_revision,
            } => ControlResponse::Changed(host.set_shell_scale(
                &output,
                percent,
                expected_revision,
            )?),
            ControlRequest::GetShortcuts => ControlResponse::Shortcuts(host.shortcut_snapshot()),
            ControlRequest::SetShortcut {
                action,
                binding,
                expected_revision,
            } => unit(host.set_shortcut(&action, &binding, expected_revision))?,
            ControlRequest::ClearShortcut {
                action,
                expected_revision,
            } => unit(host.clear_shortcut(&action, expected_revision))?,
            ControlRequest::ResetShortcut {
                action,
                expected_revision,
            } => unit(host.reset_shortcut(&action, expected_revision))?,
            ControlRequest::BeginHotkeyCapture {
                action,
                expected_revision,
            } => ControlResponse::CaptureLease(
                host.begin_hotkey_capture(&action, expected_revision)?,
            ),
            ControlRequest::EndHotkeyCapture { lease } => unit(host.end_hotkey_capture(lease))?,
            ControlRequest::GetPanels => ControlResponse::Panels(host.panels_snapshot()),
            ControlRequest::SetPanelEdge {
                output,
                edge,
                expected_revision,
            } => unit(host.set_panel_edge(&output, edge, expected_revision))?,
            ControlRequest::SetPanelSize {
                output,
                logical_size,
                expected_revision,
            } => unit(host.set_panel_size(&output, logical_size, expected_revision))?,
            ControlRequest::PinApp {
                app,
                expected_revision,
            } => ControlResponse::Changed(host.pin_app(app, expected_revision)?),
            ControlRequest::UnpinApp {
                app,
                expected_revision,
            } => ControlResponse::Changed(host.unpin_app(&app, expected_revision)?),
            ControlRequest::ReorderTask {
                entry_id,
                index,
                expected_revision,
            } => ControlResponse::Changed(host.reorder_task_entry(
                &entry_id,
                index,
                expected_revision,
            )?),
            ControlRequest::GetSessionCapabilities => {
                ControlResponse::SessionCapabilities(host.session_capabilities())
            }
            ControlRequest::SessionAction(action) => unit(host.session_action(action))?,
            ControlRequest::GetSystem => ControlResponse::System(host.system_snapshot()),
            ControlRequest::SystemAction {
                action,
                expected_revision,
            } => unit(host.system_action(action, expected_revision))?,
            ControlRequest::GetWeatherFeed => {
                ControlResponse::WeatherFeed(host.weather_feed_snapshot())
            }
            ControlRequest::PublishWeatherFeed { payload } => ControlResponse::Changed(
                host.publish_weather_feed(payload)
                    .map_err(ControlError::from)?,
            ),
            ControlRequest::ListClipboardHistory => {
                ControlResponse::ClipboardHistory(host.clipboard_history_snapshot())
            }
            ControlRequest::SelectClipboardHistory { id } => {
                unit(host.request_clipboard_select(id))?
            }
            ControlRequest::RemoveClipboardHistory { id } => {
                unit(host.request_clipboard_remove(id))?
            }
            ControlRequest::ClearClipboardHistory => {
                host.request_clipboard_clear();
                ControlResponse::Unit
            }
            ControlRequest::DesktopMarqueeBegin { rect } => unit(host.desktop_marquee_begin(rect))?,
            ControlRequest::DesktopMarqueeUpdate { rect } => {
                unit(host.desktop_marquee_update(rect))?
            }
            ControlRequest::DesktopMarqueeEnd => {
                host.desktop_marquee_end();
                ControlResponse::Unit
            }
        };
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parser_rejects_noncanonical_and_accepts_current() {
        assert_eq!(Version::parse("0.1.4"), Some(current_version()));
        assert_eq!(Version::parse("00.0.3"), None);
    }

    #[test]
    fn error_mapping_preserves_public_protocol_name() {
        assert_eq!(
            error_name(ErrorCode::StaleRevision),
            "com.arkflame.FlameWM1.Error.StaleRevision"
        );
    }
}
