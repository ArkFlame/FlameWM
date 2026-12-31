use std::collections::VecDeque;
use std::rc::Rc;

pub mod bluetooth_surface;
mod card_surface;
pub mod clipboard_surface;
pub mod launcher_surface;
pub mod polkit_surface;
pub mod start_surface;
pub mod status_surface;
use crate::popup_controller::POPUP_GAP;
use crate::start::{self, StartCategory};
use flamewm_api::applications::{ApplicationLaunchOptions, DesktopApplication};
use flamewm_api::display::DisplaySnapshot;
use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::session::{SessionAction, SessionCapabilities};
use flamewm_api::shell_bootstrap::ShellBootstrapSnapshot;
use flamewm_api::system::{SystemAction, SystemSnapshot};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::workspace::WorkspaceSnapshot;
use flamewm_api::PanelEdge;
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::ControlClient;
use flamewm_control_wire::ControlSignal;
use flamewm_platform::panel::{OutputPanel, TaskbarFrame};
use flamewm_shell_core::popup::{
    anchor_popover_rect, context_menu_rect, context_menu_size, panel_anchor, work_area_for_panel,
    PopupRefusal,
};
use flamewm_shell_core::start_surface_layout;
use flamewm_ui_core::style::ShellMetrics;
use flamewm_ui_x11::backdrop::DesktopSource;
use flamewm_ui_x11::{
    decode_document, DockEdge, GeometryTrace, SlideConfig, SurfaceConfig, SurfaceHandle,
    SurfaceInputMode, SurfaceRole, SurfaceRuntime, UiBackendError, UiDocumentAccess, UiTemplate,
};

const PANEL_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-panel.rwr"));
const PANEL_VERTICAL_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-panel-vertical.rwr"));
const DOCK_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-dock.rwr"));
const DOCK_MENU_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-dock-menu.rwr"));
const DOCK_LABEL_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-dock-label.rwr"));
const DOCK_PREVIEW_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-dock-preview.rwr"));
const TASKBAR_TIP_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-taskbar-tip.rwr"));
const START_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-start.rwr"));
const START_FLYOUT_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-start-flyout.rwr"));
const TASK_MENU_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-task-menu.rwr"));
const MEDIA_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-media.rwr"));
const USAGE_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-usage.rwr"));
/// Title of the AI usage card popup surface.
pub const USAGE_POPUP_TITLE: &str = "FlameWM usage";
const LAUNCHER_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-launcher.rwr"));
const CLIPBOARD_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-clipboard.rwr"));
const POLKIT_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-polkit.rwr"));
const BLUETOOTH_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-bluetooth.rwr"));
// J07: audio/network/calendar artifacts live in the helper role
// (`quick_controls::host`), not in the parent runtime.

/// Complete renderer input. No UI component owns a competing copy of this state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSnapshot {
    pub displays: DisplaySnapshot,
    pub panels: PanelsSnapshot,
    pub windows: Vec<WindowSnapshot>,
    pub applications: Vec<DesktopApplication>,
    pub workspaces: Option<WorkspaceSnapshot>,
    pub session: SessionCapabilities,
    pub system: Rc<SystemSnapshot>,
}

/// Zero generation/revision counters in the empty snapshot are safe
/// defaults, not first-snapshot cache keys: counters are stamped into
/// interaction tokens, while topology, quick-controls and placement
/// caches compare full content (or start empty) when counters match, so
/// a first live snapshot with counter zero is never skipped.
impl Default for ShellSnapshot {
    fn default() -> Self {
        Self {
            displays: DisplaySnapshot {
                generation: 0,
                outputs: Vec::new(),
                pending: None,
            },
            panels: PanelsSnapshot {
                revision: 0,
                panels: Vec::new(),
                tasks: Vec::new(),
                pinned_apps: Vec::new(),
            },
            windows: Vec::new(),
            applications: Vec::new(),
            workspaces: None,
            session: SessionCapabilities::default(),
            system: Rc::new(SystemSnapshot {
                power_profiles: Default::default(),
                output_brightness: Default::default(),
                revision: 0,
                network: Default::default(),
                media: Default::default(),
                audio: Default::default(),
                power: Default::default(),
                brightness: Default::default(),
                bluetooth: Default::default(),
            }),
        }
    }
}

impl ShellSnapshot {
    /// Single-roundtrip startup: exactly one `GetShellBootstrap` call, bounded by `timeout`. The
    /// aggregate carries every domain the panel/start surfaces need; steady-state updates arrive
    /// via `ControlSignal` delivery, never by re-calling this loader. Startup uses a shorter bound
    /// so a hung control bus cannot hold the first frame for the full default call timeout.
    pub fn load_within(
        client: &ControlClient,
        timeout: std::time::Duration,
    ) -> Result<Self, String> {
        Self::fetch_bootstrap(client, timeout).map(Self::from_bootstrap)
    }

    /// The wire half of the load: one `GetShellBootstrap` round trip. The result holds no `Rc`, so
    /// it may cross the worker-thread boundary; [`Self::from_bootstrap`] runs on the shell thread.
    pub fn fetch_bootstrap(
        client: &ControlClient,
        timeout: std::time::Duration,
    ) -> Result<ShellBootstrapSnapshot, String> {
        let request = ControlRequest::GetShellBootstrap;
        match client.call_with_timeout(&request, timeout) {
            Ok(ControlResponse::ShellBootstrap(snapshot)) => Ok(snapshot),
            Ok(response) => Err(format!("GetShellBootstrap returned {response:?}")),
            Err(error) => Err(format!("GetShellBootstrap failed: {}", error.message)),
        }
    }

    /// Shell-thread conversion of a fetched bootstrap; wraps the system domain in its `Rc`.
    #[must_use]
    pub fn from_bootstrap(bootstrap: ShellBootstrapSnapshot) -> Self {
        Self {
            displays: bootstrap.displays,
            panels: bootstrap.panels,
            windows: bootstrap.windows,
            applications: bootstrap.applications,
            workspaces: Some(bootstrap.workspaces),
            session: bootstrap.session,
            system: Rc::new(bootstrap.system),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractionContext {
    pub source_surface: SurfaceHandle,
    pub output: flamewm_api::OutputId,
    pub display_generation: u64,
    pub panels_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellControl {
    ToggleStart {
        output: Option<flamewm_api::OutputId>,
        interaction: Option<InteractionContext>,
    },
    /// Top-center Launcher; `output: None` targets the panel output the same way `ToggleStart` does.
    ToggleLauncher {
        output: Option<flamewm_api::OutputId>,
        interaction: Option<InteractionContext>,
    },
    /// Super+Shift+V clipboard history; `output: None` targets the panel output like `ToggleLauncher`.
    ToggleClipboard {
        output: Option<flamewm_api::OutputId>,
        interaction: Option<InteractionContext>,
    },
    CloseStart,
    /// Outside press reported by the WM (Wayland shell-dismiss). Closes an open Start and latches
    /// the Start opener; a closed Start ignores it.
    DismissStartOutside,
    SelectStartCategory {
        category: StartCategory,
        output: Option<flamewm_api::OutputId>,
        interaction: Option<InteractionContext>,
    },
    Launch(String),
    ActivateWindow(flamewm_api::WindowRef),
    MinimizeWindow(flamewm_api::WindowRef),
    RestoreWindow(flamewm_api::WindowRef),
    SystemAction {
        action: SystemAction,
        expected_revision: u64,
    },
    SessionAction(SessionAction),
    /// Start's confirm strip: the confirm button performs the pending session action.
    StartSessionConfirm,
    /// Start's confirm strip: Cancel or Escape drops the pending question.
    StartSessionCancel,
    OpenPopover {
        name: String,
        output: Option<flamewm_api::OutputId>,
        interaction: Option<InteractionContext>,
    },
    ClosePopovers,
    OpenContextMenu(ContextMenuState),
    CloseContextMenu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuKind {
    Task(flamewm_api::TaskEntryId),
    Workspace {
        index: usize,
    },
    /// Taskbar background (Secondary on `taskbar.surface`); one settings row.
    Taskbar,
    /// Status indicator (Secondary on a tray button); one "Disable icon" row.
    /// `indicator` is the stable id from `taskbar::status::indicator_for_action`.
    StatusIndicator {
        indicator: String,
    },
    /// Confirmation for disabling one indicator: the prompt plus Cancel and Ok.
    StatusDisableConfirm {
        indicator: String,
    },
    /// Start application row (Secondary on `start.app.N`); one favorite toggle row.
    StartApp(flamewm_api::DesktopAppId),
    /// Overflow popup: taskbar windows past the rendered slots; row N is action `task.overflow.N`.
    TaskOverflow {
        entries: Vec<flamewm_shell_core::TaskVisualState>,
    },
    /// dbusmenu popup of one `StatusNotifier` item; row N is action `tray.menu.N`. `rows` is the
    /// level on screen. `trail` holds the levels above it, innermost last, so `Back` restores them.
    TrayItem {
        key: flamewm_tray::ItemKey,
        menu_path: String,
        rows: Vec<flamewm_tray::TrayMenuRow>,
        trail: Vec<Vec<flamewm_tray::TrayMenuRow>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuState {
    pub kind: ContextMenuKind,
    pub revision: u64,
    pub output: Option<flamewm_api::OutputId>,
    pub interaction: Option<InteractionContext>,
    /// Root-coordinate pointer anchor (`ActionEvent` local x/y resolved
    /// against the source surface global rect). `None` only when pointer
    /// data was absent; that is the sole output-origin fallback case.
    pub anchor: Option<flamewm_api::Point>,
}

/// Identity rendered into one task slot. Slot positions can change after a
/// snapshot refresh, so pointer releases validate this token before acting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSlotTarget {
    pub id: flamewm_api::TaskEntryId,
    pub app_id: flamewm_api::DesktopAppId,
    pub window: Option<flamewm_api::WindowRef>,
    pub output: flamewm_api::OutputId,
}

#[derive(Debug, Clone)]
pub struct ShellRuntime {
    snapshot: Rc<ShellSnapshot>,
    selected_panel_output: Option<flamewm_api::OutputId>,
    controls: VecDeque<ShellControl>,
    dirty: ShellDirty,
    /// Session lock fact from the last `SessionLocked`/`SessionUnlocked` signal. The panel
    /// clock disarms while locked, so no seconds-mode wake or repaint runs behind the lock
    /// screen; unlock re-arms it once.
    session_locked: bool,
    /// Latest Alt+Tab switcher snapshot not yet taken by the shell loop.
    switcher: Option<crate::switcher::SwitcherFrame>,
    /// Alt+Tab preview pixels by WM generation; references in a snapshot resolve against it.
    switcher_thumbs: crate::switcher::SwitcherThumbCache,
    /// Latest tooltip picture and the window it shows.
    pub(crate) tip_preview: Option<(u64, crate::switcher::SwitcherPreview)>,
    tip_preview_serial: u64,
    /// Raw form of the last applied Alt+Tab signal; an equal repeat is skipped before resolution.
    switcher_applied: Option<crate::switcher::AppliedSwitcher>,
    /// Battery alert state: plug transitions and low or critical charge while on battery.
    power_alerts: crate::power_alerts::PowerAlertTracker,
}

/// Domain dirty flags set by `ControlSignal` delivery and reconciled at most
/// once per turn. Each flag preserves single ownership: windows, workspaces,
/// panels, system, and applications segments map to one fetch each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellDirty {
    pub windows: bool,
    pub workspaces: bool,
    pub panels: bool,
    pub system: bool,
    pub applications: bool,
}

impl ShellDirty {
    #[must_use]
    pub fn any(self) -> bool {
        self.windows || self.workspaces || self.panels || self.system || self.applications
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Per-domain change set from `reconcile_dirty`. The shell loop projects
/// only the surfaces each changed domain owns; unchanged domains (and
/// hidden surfaces) are never reprojected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChangedDomains {
    pub windows: bool,
    pub workspaces: bool,
    pub panels: bool,
    pub system: bool,
    pub applications: bool,
}

impl ChangedDomains {
    #[must_use]
    pub fn any(self) -> bool {
        self.windows || self.workspaces || self.panels || self.system || self.applications
    }
}

#[cfg(test)]
impl Default for ShellRuntime {
    fn default() -> Self {
        Self::new(ShellSnapshot::default())
    }
}

mod actions;
mod context_menus;
mod dispatch;
mod lifecycle;
mod panels;
mod start_status;
mod state;
mod tasks;

/// Resolve root pointer coordinates to a connected output. Half-open bounds
/// handle adjacent monitors without assigning their shared edge twice.
#[must_use]
pub fn output_at_root_point(
    outputs: &[flamewm_api::display::OutputSnapshot],
    point: flamewm_api::Point,
) -> Option<flamewm_api::OutputId> {
    outputs
        .iter()
        .find(|output| {
            let rect = output.geometry;
            output.connected
                && point.x >= rect.x
                && point.y >= rect.y
                && i64::from(point.x) < i64::from(rect.x) + i64::from(rect.width)
                && i64::from(point.y) < i64::from(rect.y) + i64::from(rect.height)
        })
        .map(|output| output.id.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transient {
    StartGroup,
    Media,
    Usage,
    ContextMenu,
}

/// Resolved panel placement inputs: snapshot rects plus derived work
/// area and Start layout. Stored in `ShellSurfaces`; recomputed by
/// `sync_panel_context` on panel/display snapshot change, and rebuilt when
/// the native device scale it was derived from changes (pure/state,
/// main.rs wiring reserved for J07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelPlacementContext {
    pub output: flamewm_api::display::OutputSnapshot,
    pub panel: flamewm_api::panels::PanelSnapshot,
    pub work_area: flamewm_api::Rect,
    pub start_layout: flamewm_shell_core::StartSurfaceLayout,
    pub display_generation: u64,
    pub panels_revision: u64,
    /// Native device scale (thousandths) that `work_area` and `start_layout` were derived with.
    pub device_scale_thousandths: u32,
}

impl PanelPlacementContext {
    #[must_use]
    pub fn new(
        output: flamewm_api::display::OutputSnapshot,
        panel: flamewm_api::panels::PanelSnapshot,
        display_generation: u64,
        panels_revision: u64,
    ) -> Self {
        let device_scale_thousandths = native_device_scale_thousandths();
        // Work area and Start layout are logical. OutputSnapshot.geometry is already logical;
        // only the panel rect is X px and needs converting.
        let layout_panel = panel_logical_rect_at(panel.geometry, device_scale_thousandths);
        let layout_output = output.geometry;
        let work_area = work_area_for_panel(layout_output, layout_panel, panel.edge);
        let start_layout = start_surface_layout(
            panel.output.clone(),
            layout_output,
            layout_panel,
            panel.edge,
            ShellMetrics::default(),
        );
        Self {
            output,
            panel,
            work_area,
            start_layout,
            display_generation,
            panels_revision,
            device_scale_thousandths,
        }
    }
}

/// Resolve a `PanelPlacementContext` from a snapshot without touching
/// live surfaces. Returns `None` when the panel or its connected output
/// is missing, or when the snapshot edge differs from `expected_edge`
/// (mixed-edge snapshots are rejected; the stored context is kept).
#[must_use]
pub fn panel_context_for_snapshot(
    snapshot: &ShellSnapshot,
    expected_edge: flamewm_api::PanelEdge,
) -> Option<PanelPlacementContext> {
    let panel = snapshot.panels.panels.first()?;
    if panel.edge != expected_edge {
        return None;
    }
    panel_context_for_panel(snapshot, panel)
}

fn panel_context_for_panel(
    snapshot: &ShellSnapshot,
    panel: &flamewm_api::panels::PanelSnapshot,
) -> Option<PanelPlacementContext> {
    let output = snapshot
        .displays
        .outputs
        .iter()
        .find(|output| output.id == panel.output && output.connected)
        .cloned()?;
    Some(PanelPlacementContext::new(
        output,
        panel.clone(),
        snapshot.displays.generation,
        snapshot.panels.revision,
    ))
}

/// Source-of-truth match by output ID, including coordinates, mode, scale and
/// panel edge. The native surface may need a move even if both snapshot
/// generation counters are unchanged, so the counters cannot gate this.
///
/// Call frequency: `panel_topology_drifted` (runtime/panels.rs) reaches this
/// per panel record from `panel_geometry_drifted`, which `refresh_dynamic`
/// (app/panels.rs) evaluates on every tick even when no domain is dirty —
/// only after the generation/revision short-circuit there passes. Cheap
/// placement scalars are therefore compared first, mirroring
/// `popup_context_unchanged` below, so ordinary move/rotate/mode/edge drift
/// rejects without walking `OutputSnapshot` strings and the `modes` vector.
/// The full derived equality remains the fallback (and still runs when the
/// scalars match, e.g. steady state) to catch any identity or mode-list
/// change behind otherwise-equal scalars. Each scalar clause is a necessary
/// condition of the full equality, so the result is unchanged.
fn panel_context_is_current(placement: &PanelPlacementContext, snapshot: &ShellSnapshot) -> bool {
    let (out, panel) = (&placement.output, &placement.panel);
    snapshot.panels.panels.iter().any(|candidate| {
        candidate.output == out.id
            && candidate.edge == panel.edge
            && candidate.logical_size == panel.logical_size
            && candidate.visible == panel.visible
            && candidate.geometry == panel.geometry
            && candidate.window == panel.window
            && candidate == panel
    }) && snapshot.displays.outputs.iter().any(|output| {
        output.connected
            && output.id == out.id
            && output.primary == out.primary
            && output.geometry == out.geometry
            && output.current_mode == out.current_mode
            && output.shell_scale_percent == out.shell_scale_percent
            && output.rotation == out.rotation
            && output == out
    })
}

/// A popup may stay open across topology revisions when its own output and
/// panel placement are unchanged. Sequence identity is preserved separately.
/// The generation/revision counters are deliberately not consulted (they
/// may both be zero), so equality is over the full output and panel
/// content: a rotation or mode change at an unchanged counter still
/// invalidates the popup instead of being skipped as an equal-counter hit.
///
/// Callers invoke this only from the drift-gated `resync_panel_geometry`
/// path with an active popup, never per frame. Cheap placement scalars are
/// still compared first so ordinary move/rotate/mode/edge drift rejects
/// without walking `OutputSnapshot` strings and the `modes` vector; the
/// full derived equality below remains the fallback that catches any
/// identity or mode-list change behind otherwise-equal scalars.
///
/// `shell_scale_percent` deliberately invalidates: the preserve path in
/// `resync_panel_geometry` only refreshes the lease generations and
/// resyncs the panels (`sync_panel_ui_scale` in `runtime/panels.rs`
/// reapplies the scale to panel surfaces only), while popup surfaces are
/// rescaled and refitted only on their open/refit paths
/// (`open_start_group_on`/`resize_start_group_for_output` in
/// `runtime/start_status.rs`). Closing on a scale-only change therefore
/// recreates the popup at the new scale on its next open instead of
/// preserving it at the stale scale.
fn popup_context_unchanged(current: &PanelPlacementContext, next: &PanelPlacementContext) -> bool {
    let (out, next_out) = (&current.output, &next.output);
    let (panel, next_panel) = (&current.panel, &next.panel);
    if out.id != next_out.id
        || out.connected != next_out.connected
        || out.primary != next_out.primary
        || out.geometry != next_out.geometry
        || out.current_mode != next_out.current_mode
        || out.shell_scale_percent != next_out.shell_scale_percent
        || out.rotation != next_out.rotation
        || panel.output != next_panel.output
        || panel.edge != next_panel.edge
        || panel.logical_size != next_panel.logical_size
        || panel.visible != next_panel.visible
        || panel.geometry != next_panel.geometry
        || panel.window != next_panel.window
    {
        return false;
    }
    current.output == next.output && current.panel == next.panel
}

/// A12-1: native context-menu rect clamped inside the PANEL-AWARE work area,
/// not the raw output geometry. A menu opened near a bottom panel must stop at
/// the panel's outer top instead of sliding under the panel strip (the output
/// rect clamp let it overlap the taskbar). `PanelPlacementContext.work_area`
/// already has the panel strip subtracted, so it is the only correct bound.
#[must_use]
pub fn context_menu_rect_for_placement(
    placement: &PanelPlacementContext,
    pointer: Option<flamewm_api::Point>,
    size: flamewm_api::Size,
) -> flamewm_api::Rect {
    context_menu_rect(placement.work_area, pointer, size)
}

/// One placement context per connected panel whose edge matches
/// `expected_edge`, each tied to its own output. Single-output snapshots
/// yield the same single context as [`panel_context_for_snapshot`].
#[must_use]
pub fn panel_contexts_for_snapshot(
    snapshot: &ShellSnapshot,
    expected_edge: flamewm_api::PanelEdge,
) -> Vec<PanelPlacementContext> {
    snapshot
        .panels
        .panels
        .iter()
        .filter(|panel| panel.edge == expected_edge)
        .filter_map(|panel| panel_context_for_panel(snapshot, panel))
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PanelReconcilePlan {
    update: Vec<flamewm_api::OutputId>,
    create: Vec<flamewm_api::OutputId>,
    remove: Vec<flamewm_api::OutputId>,
}

fn panel_reconciliation_plan(
    existing: &[(flamewm_api::OutputId, PanelPlacementContext)],
    desired: &[PanelPlacementContext],
) -> PanelReconcilePlan {
    let mut plan = PanelReconcilePlan::default();
    for context in desired {
        match existing.iter().find(|(id, _)| id == &context.output.id) {
            Some((_, current)) if current == context => (),
            // An edge switch changes the compiled artifact (horizontal vs vertical), so the
            // surface is replaced rather than updated in place.
            Some((id, current)) if current.panel.edge != context.panel.edge => {
                plan.remove.push(id.clone());
                plan.create.push(context.output.id.clone());
            }
            Some((id, _)) => plan.update.push(id.clone()),
            None => plan.create.push(context.output.id.clone()),
        }
    }
    plan.remove.extend(
        existing
            .iter()
            .filter(|&(id, _)| !desired.iter().any(|context| context.output.id == *id))
            .map(|(id, _)| id.clone()),
    );
    plan
}

fn cleanup_staged_panels(runtime: &mut SurfaceRuntime, staged: &mut Vec<PanelSurfaceRecord>) {
    for record in staged.drain(..) {
        let _ = runtime.destroy(record.panel);
    }
}

/// Largest floating margin the settings accept, in logical px (`taskbarFloatingMargin`).
const FLOATING_MARGIN_MAX_LOGICAL: i32 = 32;

/// F10: pure edge/geometry consistency predicate shared by
/// `check_edge_consistent` and unit tests. A floating bar sits `max_inset` device px
/// inside its output edge, so the edge-axis check accepts `0..=max_inset` of inset.
#[must_use]
pub fn edge_geometry_consistent(
    edge: flamewm_api::PanelEdge,
    panel: flamewm_api::Rect,
    output: flamewm_api::Rect,
    max_inset: i32,
) -> bool {
    match edge {
        flamewm_api::PanelEdge::Bottom => edge_inset(output.bottom(), panel.bottom(), max_inset),
        flamewm_api::PanelEdge::Top => edge_inset(panel.y, output.y, max_inset),
        flamewm_api::PanelEdge::Left => edge_inset(panel.x, output.x, max_inset),
        flamewm_api::PanelEdge::Right => edge_inset(output.right(), panel.right(), max_inset),
    }
}

fn edge_inset(edge: i32, panel_edge: i32, max_inset: i32) -> bool {
    let inset = i64::from(edge) - i64::from(panel_edge);
    max_inset >= 0 && (0..=i64::from(max_inset)).contains(&inset)
}

/// F10: pure resync resolver. Prefer the stored edge (rejects mixed-edge
/// snapshots); on an edge switch fall back to the snapshot's own edge so
/// a genuine Top -> Bottom move still resyncs (geometry-driven).
#[must_use]
pub fn synced_placement_for_snapshot(
    snapshot: &ShellSnapshot,
    stored_edge: flamewm_api::PanelEdge,
) -> Option<PanelPlacementContext> {
    if let Some(placement) = panel_context_for_snapshot(snapshot, stored_edge) {
        return Some(placement);
    }
    let first = snapshot.panels.panels.first()?;
    if first.edge == stored_edge {
        return None;
    }
    panel_context_for_snapshot(snapshot, first.edge)
}

/// One native panel surface for one connected panel output. Each record
/// owns its handle and the placement context resolved from the snapshot.
pub struct PanelSurfaceRecord {
    pub panel: SurfaceHandle,
    pub placement: PanelPlacementContext,
    /// Backdrop installed on this output's panel, never the primary panel's globally.
    backdrop: Option<PanelBackdrop>,
}

/// J07 parent role: panel + Start + task menu + media only. The parent no
/// longer creates or owns audio/network/calendar native surfaces; the
/// quick-control helper owns those surfaces and the parent reaches them
/// through [`crate::quick_controls::QuickControlSupervisor`].
///
/// `panels` holds one record per connected panel output. Index 0 is the
/// primary record (the output of the first snapshot panel); every
/// single-output code path reads only the primary record.
pub struct ShellSurfaces {
    pub start: SurfaceHandle,
    /// Second Start popup: the category flyout column, its own rounded glass panel.
    pub start_flyout: SurfaceHandle,
    start_flyout_shown: bool,
    /// Last presented Start rail rect (device px), the flyout's positioning anchor.
    start_rect: Option<flamewm_api::Rect>,
    pub task_menu: SurfaceHandle,
    pub media: SurfaceHandle,
    /// AI usage card popup; in-process status popup like media.
    pub usage: SurfaceHandle,
    /// Top-center Launcher popup; `launcher_output` is `Some` while it is open.
    pub launcher: SurfaceHandle,
    launcher_output: Option<flamewm_api::OutputId>,
    /// Clipboard history popup, top-centre like the Launcher; `clipboard_output` is `Some` while open.
    pub clipboard: SurfaceHandle,
    clipboard_output: Option<flamewm_api::OutputId>,
    /// Polkit authentication card; open while the dialog has an active prompt.
    pub polkit: SurfaceHandle,
    polkit_open: bool,
    /// Output the card opened on; `Some` while it is open. Card input resolves through it.
    polkit_output: Option<flamewm_api::OutputId>,
    /// Bluetooth pairing card; open while the agent has a prompt or a display notice.
    pub bluetooth: SurfaceHandle,
    bluetooth_open: bool,
    /// Output the pairing card opened on; `Some` while it is open.
    bluetooth_output: Option<flamewm_api::OutputId>,
    panels: Vec<PanelSurfaceRecord>,
    selected_output: Option<flamewm_api::OutputId>,
    transient_output: Option<flamewm_api::OutputId>,
    transient: Option<Transient>,
    /// A Start slide, fade, or Magic Lamp is configured, so Start toggles close through `hide`.
    start_motion: bool,
    /// Slide armed for task menu, media, and status popups on their next open; `None` is immediate.
    popup_slide: Option<SlideConfig>,
    /// Display and panel generations under which every panel's native rect was last verified
    /// equal to its synced geometry. Cleared by `sync_panel_context`.
    native_verified: std::cell::Cell<Option<(u64, u64)>>,
    /// Inputs and outcome of the last `sync_panel_context` attempt that did not land: a refusal
    /// (`Ok(false)`, no panel resolved) or a failure (`Err`). Drift checks skip the resync while
    /// those inputs are unchanged and, after a failure, until its retry deadline. Cleared when a
    /// sync succeeds.
    sync_memo: Option<SyncMemo>,
}

/// Snapshot facts a held panel sync was decided on, compared by value rather than by the
/// generation counters, so an output hotplug, `RandR` change, panel change or native scale change
/// re-enables the sync at once. `retry_at` is set only after a failure, which retries on a bounded
/// backoff; a refusal waits for its inputs to change. `failures` counts consecutive failures on
/// these inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncMemo {
    outputs: Vec<flamewm_api::display::OutputSnapshot>,
    panels: Vec<flamewm_api::panels::PanelSnapshot>,
    device_scale_thousandths: u32,
    failures: u8,
    retry_at: Option<std::time::Instant>,
}

/// Pure drift probe over native panel rects. `probe` returns `None` when a rect cannot be read,
/// which counts as drift. A clean result is cached under `key`, so idle ticks skip the probe.
fn native_geometry_drifted<P: Copy>(
    verified: &std::cell::Cell<Option<(u64, u64)>>,
    key: (u64, u64),
    panels: impl IntoIterator<Item = (P, flamewm_api::Rect)>,
    mut probe: impl FnMut(P) -> Option<flamewm_api::Rect>,
) -> bool {
    if verified.get() == Some(key) {
        return false;
    }
    let drifted = panels
        .into_iter()
        .any(|(panel, target)| probe(panel) != Some(target));
    verified.set((!drifted).then_some(key));
    drifted
}

/// What a panel's installed backdrop was made for; an equal request installs nothing.
#[derive(Debug, Clone, PartialEq)]
struct PanelBackdrop {
    rect: (i32, i32, u32, u32),
    opacity: u8,
    blur: u8,
    source: Option<DesktopSource>,
}

/// Whether a dismissed transient slides out through `hide` instead of unmapping at once.
/// Start follows the Start motion; the task menu and media follow the popup slide.
#[must_use]
pub fn dismiss_animates(is_start: bool, start_motion: bool, popup_slide: bool) -> bool {
    if is_start {
        start_motion
    } else {
        popup_slide
    }
}

/// Whether a Start toggle-close animates out through `hide` (a configured motion). Without one,
/// the Start group still closes through `hide`, which unmaps at once and runs the full cleanup.
#[must_use]
pub fn start_toggle_animates(start_motion: bool) -> bool {
    start_motion
}

fn create_panel_surface(
    runtime: &mut SurfaceRuntime,
    placement: &PanelPlacementContext,
) -> Result<SurfaceHandle, String> {
    let panel_snapshot = &placement.panel;
    let artifact = if panel_snapshot.edge.is_horizontal() {
        PANEL_ARTIFACT
    } else {
        PANEL_VERTICAL_ARTIFACT
    };
    let window = panel_native_logical_rect(panel_snapshot.window);
    let panel = create_drop_hover_surface(
        runtime,
        artifact,
        SurfaceConfig {
            width: checked_size(window.width)?,
            height: checked_size(window.height)?,
            title: "FlameWM panel".to_owned(),
            role: SurfaceRole::Dock,
            input: SurfaceInputMode::Interactive,
            initially_visible: panel_snapshot.visible,
            x: window.x,
            y: window.y,
            identity: None,
        },
    )?;
    // The window is `logical * scale` device pixels tall while the bar is
    // laid out in CSS pixels; without the document scale the bar stops at
    // 44 device pixels and leaves an undrawn band at the bottom edge.
    let scale = runtime
        .apply_output_scale(
            panel,
            panel_ui_scale(x_px_scale_percent(placement.output.shell_scale_percent)),
        )
        .map(|_| ())
        .map_err(|error| format!("panel ui scale: {error:?}"));
    // The gradient fade image defaults to the Start logo across the whole bar; hide it before
    // any frame can paint it (the settings/gradient passes show it only when needed).
    let scale = scale.and_then(|()| {
        match runtime.with_document(panel, |document| {
            crate::settings_projection::hide_taskbar_gradient_until_projected(document)
        }) {
            Ok(()) => Ok(()),
            Err(error) => Err(format!("panel gradient default: {error:?}")),
        }
    });
    let mut cleanup_error = None;
    finish_scaled_surface(panel, scale, |panel| {
        cleanup_error = runtime
            .destroy(panel)
            .err()
            .map(|error| format!("panel cleanup after scale failure: {error:?}"));
    })
    .map_err(|error| match cleanup_error {
        Some(cleanup) => format!("{error}; {cleanup}"),
        None => error,
    })
}

/// `SurfaceController` accepts desktop-layout coordinates and converts them to X
/// pixels using its device scale. Panel snapshots already contain native pixels.
#[must_use]
pub fn panel_native_logical_rect(rect: flamewm_api::Rect) -> flamewm_api::Rect {
    panel_logical_rect_at(rect, native_device_scale_thousandths())
}

/// A logical rect (`OutputSnapshot.geometry`) as X pixels, the space dock and panel rects are laid
/// out in. The inverse of [`panel_native_logical_rect`].
#[must_use]
pub fn logical_rect_to_native(rect: flamewm_api::Rect) -> flamewm_api::Rect {
    let thousandths = i64::from(native_device_scale_thousandths());
    let convert = |value: i32| ((i64::from(value) * thousandths + 500) / 1000) as i32;
    flamewm_api::Rect::new(
        convert(rect.x),
        convert(rect.y),
        convert(rect.width),
        convert(rect.height),
    )
}

/// Logical px per CSS px of a surface whose document is scaled by `scale_percent` (the X scale of
/// its output). The document renders CSS px at that scale in X px, and `move_resize` and
/// `create_surface` apply the device factor once, so the logical size is the CSS size times the
/// scale over the device factor (1.0 when the output matches the X root).
#[must_use]
pub fn logical_per_css(scale_percent: u16) -> f32 {
    panel_ui_scale(scale_percent) / (flamewm_ui_x11::device_scale() as f32).max(f32::EPSILON)
}

/// An X-pixel (device px) rect as the logical `(x, y, width, height)` that `SurfaceRuntime`
/// `create_surface` and `move_resize` take. Dock, menu and preview geometry is laid out in device px.
#[must_use]
pub fn x_rect_to_logical(rect: (i32, i32, u32, u32)) -> (i32, i32, u32, u32) {
    let logical = panel_native_logical_rect(flamewm_api::Rect::new(
        rect.0,
        rect.1,
        rect.2 as i32,
        rect.3 as i32,
    ));
    (
        logical.x,
        logical.y,
        logical.width.max(1) as u32,
        logical.height.max(1) as u32,
    )
}

/// Logical extent that covers an X-pixel raster after the renderer applies its device factor.
/// Positions keep the usual native conversion; only the launch badge needs outward extent rounding.
#[must_use]
pub fn x_rect_to_logical_covering(rect: (i32, i32, u32, u32)) -> (i32, i32, u32, u32) {
    let logical = panel_native_logical_rect(flamewm_api::Rect::new(rect.0, rect.1, 0, 0));
    let (width, height) = x_extent_to_logical(rect.2, rect.3, flamewm_ui_x11::device_scale());
    (logical.x, logical.y, width, height)
}

fn x_extent_to_logical(width: u32, height: u32, device_scale: f64) -> (u32, u32) {
    let device_scale = if device_scale.is_finite() && device_scale > 0.0 {
        device_scale
    } else {
        1.0
    };
    let cover = |extent: u32| (f64::from(extent) / device_scale).ceil().max(1.0) as u32;
    (cover(width), cover(height))
}

/// The native device scale in thousandths, from the cache `flamewm_ui_x11::device_scale` reads.
/// The cache only changes when `flamewm-render-x11` re-reads the root property (its refresh points).
#[must_use]
pub fn native_device_scale_thousandths() -> u32 {
    (flamewm_ui_x11::device_scale() * 1000.0).round() as u32
}

fn panel_logical_rect_at(
    rect: flamewm_api::Rect,
    device_scale_thousandths: u32,
) -> flamewm_api::Rect {
    flamewm_api::panels::logical_rect(
        rect,
        (f64::from(device_scale_thousandths) / 1000.0 * 100.0).round() as u16,
    )
}

/// Native dock surface at `rect` (device px), hidden until projected. Mirrors `create_panel_surface`.
/// Hover label for a dock slot: a passthrough popup above or below the bar, so it never
/// needs room inside the dock window. Starts hidden; `rect` is device px.
pub fn create_dock_label_surface(
    runtime: &mut SurfaceRuntime,
    rect: (i32, i32, u32, u32),
) -> Result<SurfaceHandle, String> {
    let rect = x_rect_to_logical(rect);
    create_surface(
        runtime,
        DOCK_LABEL_ARTIFACT,
        SurfaceConfig {
            width: rect.2,
            height: rect.3,
            title: "FlameWM dock label".to_owned(),
            role: SurfaceRole::Overlay,
            input: SurfaceInputMode::PassThrough,
            initially_visible: false,
            x: rect.0,
            y: rect.1,
            identity: None,
        },
    )
}

/// Right-click menu for a dock slot. Starts hidden; `rect` is device px.
pub fn create_dock_menu_surface(
    runtime: &mut SurfaceRuntime,
    rect: (i32, i32, u32, u32),
) -> Result<SurfaceHandle, String> {
    let rect = x_rect_to_logical(rect);
    create_surface(
        runtime,
        DOCK_MENU_ARTIFACT,
        popup_config(
            "FlameWM dock menu",
            SurfaceRole::DropdownMenu,
            flamewm_api::Rect::new(rect.0, rect.1, rect.2 as i32, rect.3 as i32),
        ),
    )
}

/// Hover window-preview popup for a dock slot. Starts hidden; `rect` is device px.
pub fn create_dock_preview_surface(
    runtime: &mut SurfaceRuntime,
    rect: (i32, i32, u32, u32),
) -> Result<SurfaceHandle, String> {
    let rect = x_rect_to_logical(rect);
    create_surface(
        runtime,
        DOCK_PREVIEW_ARTIFACT,
        popup_config(
            "FlameWM dock preview",
            SurfaceRole::DropdownMenu,
            flamewm_api::Rect::new(rect.0, rect.1, rect.2 as i32, rect.3 as i32),
        ),
    )
}

/// Hover tooltip for a task button: a passthrough overlay above or below the panel, so it never
/// takes pointer input or focus. Starts hidden; `rect` is logical px (the card rect from
/// `taskbar::tooltip::card_rect`).
pub fn create_taskbar_tip_surface(
    runtime: &mut SurfaceRuntime,
    rect: (i32, i32, u32, u32),
) -> Result<SurfaceHandle, String> {
    create_surface(
        runtime,
        TASKBAR_TIP_ARTIFACT,
        SurfaceConfig {
            width: rect.2,
            height: rect.3,
            title: "FlameWM taskbar tip".to_owned(),
            role: SurfaceRole::Overlay,
            input: SurfaceInputMode::PassThrough,
            initially_visible: false,
            x: rect.0,
            y: rect.1,
            identity: None,
        },
    )
}

/// Dock surface at `rect` (device px) with its document scaled to `scale`. Starts hidden.
pub fn create_dock_surface(
    runtime: &mut SurfaceRuntime,
    rect: (i32, i32, u32, u32),
    scale: f32,
) -> Result<SurfaceHandle, String> {
    let rect = x_rect_to_logical(rect);
    let surface = create_surface(
        runtime,
        DOCK_ARTIFACT,
        SurfaceConfig {
            width: rect.2,
            height: rect.3,
            title: "FlameWM dock".to_owned(),
            role: SurfaceRole::Dock,
            input: SurfaceInputMode::Interactive,
            initially_visible: false,
            x: rect.0,
            y: rect.1,
            identity: None,
        },
    )?;
    let mut cleanup_error = None;
    finish_scaled_surface(
        surface,
        runtime
            .apply_output_scale(surface, scale)
            .map(|_| ())
            .map_err(|error| format!("dock ui scale: {error:?}")),
        |surface| {
            cleanup_error = runtime
                .destroy(surface)
                .err()
                .map(|error| format!("dock cleanup after scale failure: {error:?}"));
        },
    )
    .map_err(|error| match cleanup_error {
        Some(cleanup) => format!("{error}; {cleanup}"),
        None => error,
    })
}

fn finish_scaled_surface<T, E>(
    surface: T,
    scale: Result<(), E>,
    destroy: impl FnOnce(T),
) -> Result<T, E> {
    match scale {
        Ok(()) => Ok(surface),
        Err(error) => {
            destroy(surface);
            Err(error)
        }
    }
}

/// Retained-device node rect by id (root-space device rect, no
/// recompute). Shared by the in-process media path and the parent-side
/// quick-control anchor computation.
#[must_use]
pub fn retained_source_rect(
    runtime: &SurfaceRuntime,
    panel: SurfaceHandle,
    source_id: &str,
) -> Option<flamewm_api::Rect> {
    retained_source_by_id(runtime, panel, source_id)
}

fn create_surface(
    runtime: &mut SurfaceRuntime,
    bytes: &'static [u8],
    config: SurfaceConfig,
) -> Result<SurfaceHandle, String> {
    let document = decode_document(bytes)?;
    runtime
        .create_surface(UiTemplate::new(document), config)
        .map_err(ui_error)
}

/// The taskbar panel: a hover-only XDND target, so a file drag held over an entry reports it.
fn create_drop_hover_surface(
    runtime: &mut SurfaceRuntime,
    bytes: &'static [u8],
    config: SurfaceConfig,
) -> Result<SurfaceHandle, String> {
    let document = decode_document(bytes)?;
    runtime
        .create_surface_with_drop_hover(UiTemplate::new(document), config)
        .map_err(ui_error)
}

fn popup_config(title: &str, role: SurfaceRole, rect: flamewm_api::Rect) -> SurfaceConfig {
    SurfaceConfig {
        width: checked_size(rect.width).unwrap_or(1),
        height: checked_size(rect.height).unwrap_or(1),
        title: title.to_owned(),
        role,
        input: SurfaceInputMode::Interactive,
        initially_visible: false,
        x: rect.x,
        y: rect.y,
        identity: None,
    }
}

fn status_popup_config(
    title: &str,
    size: flamewm_api::Size,
    anchor: flamewm_api::Rect,
) -> SurfaceConfig {
    let rect = anchor_popover_rect(anchor, size);
    popup_config(title, SurfaceRole::PopupMenu, rect)
}

fn checked_size(value: i32) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| format!("invalid surface size {value}"))
}

/// Panel and X-geometry scale in percent for an output: the larger of the native X device scale
/// (`_FLAMEWM_DEVICE_SCALE`, the largest live output scale) and the output's own `shell_scale_percent`.
/// `XWayland` clients render at the native scale, so a 100% output on a 125% X root still gets 125 X px
/// per logical px. Plain X11 (no device property) falls back to the output's own scale.
#[must_use]
pub fn x_px_scale_percent(output_scale_percent: u16) -> u16 {
    let native = (native_device_scale_thousandths() + 5) / 10;
    u16::try_from(native)
        .unwrap_or(PANEL_UI_SCALE_PERCENT_MIN)
        .max(output_scale_percent)
}

/// Shared X scale for shell surfaces on `output` (no output in view: 100). Every X-coordinate size
/// uses this, never the output's own `shell_scale_percent` alone, so one bar/menu/popup matches
/// the `XWayland` root on every output.
#[must_use]
pub fn output_x_scale_percent(output: Option<&flamewm_api::display::OutputSnapshot>) -> u16 {
    x_px_scale_percent(output.map_or(PANEL_UI_SCALE_PERCENT_MIN, |output| {
        output.shell_scale_percent
    }))
}

/// Accepted `shell_scale_percent` range for [`panel_ui_scale`], in percent.
/// Single source of truth: consumers that need the device-scale bounds
/// `panel_ui_scale` can emit import these (and the derived f32 bounds)
/// instead of re-literalising the range.
pub const PANEL_UI_SCALE_PERCENT_MIN: u16 = 100;
/// Upper bound of [`PANEL_UI_SCALE_PERCENT_MIN`]'s range; see that constant.
pub const PANEL_UI_SCALE_PERCENT_MAX: u16 = 200;
/// Device-scale bounds emitted by [`panel_ui_scale`], derived from
/// [`PANEL_UI_SCALE_PERCENT_MIN`] / [`PANEL_UI_SCALE_PERCENT_MAX`].
pub const PANEL_UI_SCALE_MIN: f32 = PANEL_UI_SCALE_PERCENT_MIN as f32 / 100.0;
/// Upper device-scale bound emitted by [`panel_ui_scale`]; see
/// [`PANEL_UI_SCALE_MIN`].
pub const PANEL_UI_SCALE_MAX: f32 = PANEL_UI_SCALE_PERCENT_MAX as f32 / 100.0;

/// Document UI scale for the panel surface. Must match the physical thickness
/// rule in `flamewm_platform::panel` (supported scales only; others fall back
/// to 100%) so the CSS-sized bar fills the whole panel window.
///
/// The fallback is unreachable from in-product producers and is kept in
/// lockstep with that thickness rule deliberately: `DisplayService::
/// set_shell_scale` and the settings parser reject any scale outside
/// 100..=200 in 5% steps, the X11 snapshot builders emit a literal 100, and
/// the Wayland nested/DRM paths take saved scales through the same
/// validation (defaulting to 100). Rounding a non-step value here alone
/// would desynchronise the document scale from the platform thickness,
/// which falls back to 100 for the same input.
#[must_use]
pub fn panel_ui_scale(scale_percent: u16) -> f32 {
    let percent = if (PANEL_UI_SCALE_PERCENT_MIN..=PANEL_UI_SCALE_PERCENT_MAX)
        .contains(&scale_percent)
        && scale_percent % 5 == 0
    {
        scale_percent
    } else {
        PANEL_UI_SCALE_PERCENT_MIN
    };
    f32::from(percent) / 100.0
}

/// Retained anchor: live panel node rect (`node_device_rect_by_id`, root-space X pixels, no
/// recompute) converted to the desktop-layout logical space that the popup math uses.
fn retained_source_by_id(
    runtime: &SurfaceRuntime,
    panel: SurfaceHandle,
    source_id: &str,
) -> Option<flamewm_api::Rect> {
    runtime
        .node_device_rect_by_id(panel, source_id)
        // Reject a zero-area node before conversion: `device_rect_to_logical` guarantees a
        // positive size, so a filter after the conversion could never reject.
        .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
        .map(|rect| {
            device_rect_to_logical(
                (rect.x, rect.y, rect.width, rect.height),
                flamewm_ui_x11::device_scale() as f32,
            )
        })
}

/// Root-space X-pixel rect -> desktop-layout logical rect at `device_scale` (X px per logical px).
/// Root space is signed (an output left of the primary has negative coordinates) and fractional
/// under a fractional scale. Floor the near edge and ceil the far edge in logical units so the
/// integer rect covers the source.
#[must_use]
pub fn device_rect_to_logical(rect: (f32, f32, f32, f32), device_scale: f32) -> flamewm_api::Rect {
    let scale = device_scale.max(f32::EPSILON);
    let (x, y) = (rect.0 / scale, rect.1 / scale);
    let right = ((rect.0 + rect.2) / scale).ceil();
    let bottom = ((rect.1 + rect.3) / scale).ceil();
    let left = x.floor();
    let top = y.floor();
    flamewm_api::Rect::new(
        left as i32,
        top as i32,
        (right - left).max(1.0) as i32,
        (bottom - top).max(1.0) as i32,
    )
}

/// Desktop-layout point of a surface-local pointer. `origin_device` is the surface root-space
/// origin in X pixels; `local` is the event position already divided by the surface UI scale
/// (`ActionEvent` x/y). Both terms are X pixels, so both divide by the device scale to become
/// logical: `(origin + local * ui) / device`.
#[must_use]
pub fn surface_root_point_at(
    origin_device: (f32, f32),
    local: (f32, f32),
    ui_scale: f32,
    device_scale: f32,
) -> flamewm_api::Point {
    let scale = device_scale.max(f32::EPSILON);
    let x = (origin_device.0 + local.0 * ui_scale) / scale;
    let y = (origin_device.1 + local.1 * ui_scale) / scale;
    flamewm_api::Point::new(x.round() as i32, y.round() as i32)
}

/// [`surface_root_point_at`] at the live `XWayland` device scale.
#[must_use]
pub fn surface_root_point(
    origin_device: (f32, f32),
    local: (f32, f32),
    ui_scale: f32,
) -> flamewm_api::Point {
    surface_root_point_at(
        origin_device,
        local,
        ui_scale,
        flamewm_ui_x11::device_scale() as f32,
    )
}

fn ui_error(error: UiBackendError) -> String {
    format!("{error:?}")
}

/// Shell spans (static only): shell.windows.reconcile, shell.workspaces.reconcile,
/// shell.tasks.project, shell.pager.project, shell.popup.request,
/// `shell.quick_control.open_request`, `shell.quick_control.restart`,
/// `shell.signal_to_visual.windows`, `shell.signal_to_visual.workspaces`,
/// `shell.signal_to_visual.system`.
#[must_use]
pub fn shell_span(label: &'static str) -> flamewm_profiler::ProfilePoint {
    debug_assert!(
        matches!(
            label,
            "shell.windows.reconcile"
                | "shell.workspaces.reconcile"
                | "shell.tasks.project"
                | "shell.pager.project"
                | "shell.popup.request"
                | "shell.quick_control.open_request"
                | "shell.quick_control.restart"
                | "shell.quick.project"
                | "shell.quick.measure"
                | "shell.quick.place"
                | "shell.quick.prepare/commit_geometry"
                | "shell.quick.present"
                | "shell.quick.pointer_grab"
                | "shell.quick.close/ungrab/unmap"
                | "shell.quick.open.total"
                | "shell.signal_to_visual.windows"
                | "shell.signal_to_visual.workspaces"
                | "shell.signal_to_visual.system"
        ),
        "shell span label must be a static J07 span, got {label}"
    );
    flamewm_profiler::ProfilePoint::new(label)
}

/// J07 reconcile counters, one per domain. `OnceLock` statics keep labels
/// stable across turns; the profiler registry dedups by label.
/// J07 reconcile domain tag for per-domain counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainKind {
    Windows,
    Workspaces,
    Panels,
    System,
    Applications,
}

/// Declares a per-call-site `OnceLock` counter and yields `&'static CounterPoint`.
macro_rules! static_counter {
    ($label:literal) => {{
        static C: std::sync::OnceLock<flamewm_profiler::CounterPoint> = std::sync::OnceLock::new();
        C.get_or_init(|| flamewm_profiler::CounterPoint::new($label))
    }};
}

pub fn domain_reconcile_counter(kind: DomainKind) -> &'static flamewm_profiler::CounterPoint {
    match kind {
        DomainKind::Windows => static_counter!("shell.domain.windows.reconcile"),
        DomainKind::Workspaces => static_counter!("shell.domain.workspaces.reconcile"),
        DomainKind::Panels => static_counter!("shell.domain.panels.reconcile"),
        DomainKind::System => static_counter!("shell.domain.system.reconcile"),
        DomainKind::Applications => static_counter!("shell.domain.applications.reconcile"),
    }
}

/// J07 projection scope tag: partial panel vs start vs popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionKind {
    Partial,
    Start,
    Popup,
}

pub fn projection_counter(kind: ProjectionKind) -> &'static flamewm_profiler::CounterPoint {
    match kind {
        ProjectionKind::Partial => static_counter!("shell.projection.panel.partial"),
        ProjectionKind::Start => static_counter!("shell.projection.panel.start"),
        ProjectionKind::Popup => static_counter!("shell.projection.panel.popup"),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod start_toggle_tests {
    use super::start_toggle_animates;

    #[test]
    fn configured_motion_animates_the_start_toggle_close() {
        assert!(start_toggle_animates(true));
    }

    #[test]
    fn no_motion_keeps_the_immediate_toggle_close() {
        assert!(!start_toggle_animates(false));
    }
}

#[cfg(test)]
mod popup_motion_tests {
    use super::dismiss_animates;

    #[test]
    fn each_transient_dismisses_through_its_own_motion() {
        assert!(
            dismiss_animates(true, true, false),
            "Start slide animates Start"
        );
        assert!(
            !dismiss_animates(true, false, true),
            "popup slide must not change Start"
        );
        assert!(
            dismiss_animates(false, false, true),
            "popup slide animates menu and media"
        );
        assert!(
            !dismiss_animates(false, true, false),
            "Start motion must not animate popups"
        );
        assert!(
            !dismiss_animates(false, false, false),
            "no slide keeps the immediate unmap"
        );
    }
}

#[cfg(test)]
mod panel_scale_transaction_tests {
    use super::finish_scaled_surface;
    use std::cell::Cell;

    #[test]
    fn scale_failure_destroys_the_just_created_surface() {
        let destroyed = Cell::new(false);
        let result = finish_scaled_surface(17, Err("scale refused"), |handle| {
            assert_eq!(handle, 17);
            destroyed.set(true);
        });
        assert_eq!(result, Err("scale refused"));
        assert!(
            destroyed.get(),
            "failed scale must not leak the newly created handle"
        );
    }

    #[test]
    fn successful_scale_keeps_the_surface_owned_by_the_caller() {
        let destroyed = Cell::new(false);
        let result = finish_scaled_surface(17, Ok::<(), &str>(()), |_| destroyed.set(true));
        assert_eq!(result, Ok(17));
        assert!(!destroyed.get());
    }
}

#[cfg(test)]
mod native_drift_probe_tests {
    use super::native_geometry_drifted;
    use flamewm_api::Rect;
    use std::cell::{Cell, RefCell};

    const TARGET_A: Rect = Rect::new(0, 0, 1920, 40);
    const TARGET_B: Rect = Rect::new(1920, 0, 1280, 40);

    fn panels() -> [(u32, Rect); 2] {
        [(1, TARGET_A), (2, TARGET_B)]
    }

    #[test]
    fn idle_ticks_probe_native_rects_once_per_generation() {
        let verified = Cell::new(None);
        let probes = Cell::new(0_u32);
        let mut drifted_ticks = 0;
        for _ in 0..1_000 {
            let drifted = native_geometry_drifted(&verified, (7, 3), panels(), |panel| {
                probes.set(probes.get() + 1);
                Some(if panel == 1 { TARGET_A } else { TARGET_B })
            });
            drifted_ticks += usize::from(drifted);
        }
        assert_eq!(drifted_ticks, 0);
        assert_eq!(
            probes.get(),
            2,
            "one probe per panel across 1000 idle ticks"
        );
    }

    #[test]
    fn generation_change_reprobes_once_then_caches_again() {
        let verified = Cell::new(None);
        let probes = Cell::new(0_u32);
        let probe = |_panel: u32| {
            probes.set(probes.get() + 1);
            Some(TARGET_A)
        };
        assert!(!native_geometry_drifted(
            &verified,
            (7, 3),
            [(1, TARGET_A)],
            probe
        ));
        assert!(!native_geometry_drifted(
            &verified,
            (8, 3),
            [(1, TARGET_A)],
            probe
        ));
        assert!(!native_geometry_drifted(
            &verified,
            (8, 3),
            [(1, TARGET_A)],
            probe
        ));
        assert_eq!(probes.get(), 2);
    }

    #[test]
    fn drift_is_reported_and_retried_until_repaired() {
        let verified = Cell::new(None);
        let native = RefCell::new(vec![(1_u32, TARGET_A), (2, Rect::new(0, 0, 10, 10))]);
        let probes = Cell::new(0_u32);
        let probe = |panel: u32| {
            probes.set(probes.get() + 1);
            native
                .borrow()
                .iter()
                .find(|(id, _)| *id == panel)
                .map(|(_, r)| *r)
        };
        assert!(native_geometry_drifted(&verified, (1, 1), panels(), probe));
        assert!(native_geometry_drifted(&verified, (1, 1), panels(), probe));
        native.borrow_mut()[1].1 = TARGET_B;
        assert!(!native_geometry_drifted(&verified, (1, 1), panels(), probe));
        assert!(!native_geometry_drifted(&verified, (1, 1), panels(), probe));
        // Two drifted ticks and one repairing tick each probe both panels; the last tick is cached.
        assert_eq!(probes.get(), 2 + 2 + 2);
    }

    #[test]
    fn unreadable_rect_counts_as_drift() {
        let verified = Cell::new(None);
        assert!(native_geometry_drifted(
            &verified,
            (1, 1),
            [(1_u32, TARGET_A)],
            |_| None
        ));
        assert_eq!(verified.get(), None);
    }
}
