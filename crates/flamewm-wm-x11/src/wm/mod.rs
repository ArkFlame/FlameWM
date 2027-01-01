use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::animation::{self, Animator, Begin, CaptureCache, Effect, OpenGate, Settings, Tick};
use crate::frame::geometry::keep_on_outputs;
use flamewm_render_x11::{
    CapturedImage, PanelEdge, TransitionDirection, TransitionStyle, WarpOverlay, WarpRect,
};

/// Raw `_MOTIF_WM_HINTS` and `_GTK_FRAME_EXTENTS` payloads cached per client.
type RawDecorationHints = (Option<Vec<u32>>, Option<Vec<u32>>);

/// Frame cadence while a transition is in flight (60 Hz).
const TRANSITION_FRAME: std::time::Duration = std::time::Duration::from_millis(16);

/// A live transition window; `mirrored` plays the warp from target back to source (restore).
struct TransitionOverlay {
    overlay: WarpOverlay,
    mirrored: bool,
    /// The frame was unmapped so the opaque backdrop snapshot shows the area beneath it.
    frame_hidden: bool,
}

/// Logs a fallback notice once per process. Animations are skipped silently afterwards.
fn log_once(once: &std::sync::Once, message: &str) {
    once.call_once(|| eprintln!("flamewm: {message}"));
}

static TRANSITION_SKIP_LOG: std::sync::Once = std::sync::Once::new();

/// Desktop-kind windows never raise: a configure from one is forced to the
/// bottom of the root stack with no sibling. Other kinds keep their intent.
fn desktop_stack_policy(mut aux: ConfigureWindowAux, kind: WindowKind) -> ConfigureWindowAux {
    if kind == WindowKind::Desktop {
        aux.sibling = None;
        aux.stack_mode = Some(StackMode::BELOW);
    }
    aux
}

/// True for X error kinds a request can raise when its target was destroyed or unmapped first:
/// `Match` covers e.g. `SetInputFocus` on a window that just became unviewable.
fn is_destroyed_window_kind(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Window | ErrorKind::Drawable | ErrorKind::Pixmap | ErrorKind::Match
    )
}

/// True for X errors that mean the target window/drawable no longer exists.
fn is_destroyed_window_race(error: &ReplyOrIdError) -> bool {
    matches!(error, ReplyOrIdError::X11Error(x11) if is_destroyed_window_kind(x11.error_kind))
}

/// Per-turn fate for requests that are not tied to one event (repaints, timer ticks). Same policy as
/// event dispatch: an X protocol error is logged and survived, a lost connection still ends the WM.
/// The name predates that policy; `is_destroyed_window_race` remains the narrow check for manage and
/// startup scans, which skip a window rather than continue a step.
pub(super) fn ignore_destroyed_window_race(
    result: Result<(), ReplyError>,
) -> Result<(), ReplyError> {
    event_errors::survive_or_propagate("per-turn request", result, event_errors::reply_error_fate)
}

/// Rect a maximized client returns to on unmaximize, when that is a floating restore.
/// `None` when the client is not maximized or its saved placement is not floating.
fn unmaximize_target(placement: &PlacementState) -> Option<RootRect> {
    if placement.mode != PlacementMode::Maximized {
        return None;
    }
    match placement.resume {
        Some(snapshot) if snapshot.mode != PlacementMode::Floating => None,
        Some(snapshot) => Some(snapshot.rect),
        None => Some(placement.floating_restore),
    }
}

/// Consumes one `UnmapNotify` the WM expects for a frame it hid itself. Returns `true` when the
/// unmap must be ignored. Each count must be added exactly where the WM unmaps a frame.
fn consume_expected_unmap(ignore_unmap: &mut u8) -> bool {
    if *ignore_unmap > 0 {
        *ignore_unmap -= 1;
        true
    } else {
        false
    }
}

fn anim_rect(rect: Rect) -> animation::Rect {
    animation::Rect {
        x: rect.x,
        y: rect.y,
        width: rect.width as i32,
        height: rect.height as i32,
    }
}

fn warp_rect(rect: animation::Rect) -> WarpRect {
    WarpRect {
        x: f64::from(rect.x),
        y: f64::from(rect.y),
        width: f64::from(rect.width),
        height: f64::from(rect.height),
    }
}

/// Emits a `restore.trace.*` event whose message is prefixed with wall-clock `t_ms=`.
fn trace_restore(id: &'static str, detail: impl FnOnce() -> String) {
    flamewm_debug::emit(
        flamewm_debug::DebugEventId(id),
        std::time::Duration::ZERO,
        || {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            format!("t_ms={ms} {}", detail())
        },
    );
}

impl<C: Connection> Wm<'_, C> {
    fn session_of(&self, client: Window) -> InteractionSession {
        self.sessions
            .get(&client)
            .map_or(InteractionSession::Idle, |state| state.session)
    }

    fn is_session_active(&self, client: Window) -> bool {
        self.sessions
            .get(&client)
            .is_some_and(|state| !state.session.is_idle())
    }
}

use flamewm_api::shortcuts::{
    ACTION_DOCK_AUTO_HIDE_TOGGLE, ACTION_FOCUS_DOWN, ACTION_FOCUS_LEFT, ACTION_FOCUS_RIGHT,
    ACTION_FOCUS_UP, ACTION_FULLSCREEN_ESCAPE, ACTION_KEYBOARD_MOVE, ACTION_KEYBOARD_RESIZE,
    ACTION_LAUNCHER, ACTION_SCREENSHOT_FULL, ACTION_SCREENSHOT_REGION, ACTION_SCREENSHOT_WINDOW,
    ACTION_SESSION_LOCK, ACTION_SESSION_LOCK_CTRL_ALT, ACTION_SHOW_DESKTOP,
    ACTION_SHOW_DESKTOP_CTRL_ALT, ACTION_TILE_DOWN, ACTION_TILE_LEFT, ACTION_TILE_RIGHT,
    ACTION_TILE_UP, ACTION_TOGGLE_START_MENU, ACTION_WINDOW_CLOSE, ACTION_WINDOW_CLOSE_CTRL_Q,
    ACTION_WINDOW_CYCLE_NEXT, ACTION_WINDOW_CYCLE_PREV, ACTION_WINDOW_FLOAT,
    ACTION_WINDOW_FULLSCREEN, ACTION_WINDOW_MAXIMIZE, ACTION_WINDOW_MINIMIZE,
    ACTION_WINDOW_RESIZE_GROW, ACTION_WINDOW_RESIZE_SHRINK, ACTION_WINDOW_SWITCH,
    ACTION_WINDOW_SWITCH_PREV, ACTION_WORKSPACE_DOWN, ACTION_WORKSPACE_LEFT,
    ACTION_WORKSPACE_RIGHT, ACTION_WORKSPACE_UP, move_direction, workspace_activate_index,
    workspace_move_index,
};
use flamewm_platform::services::workspaces::{count_store_path, load_persisted_count};
use flamewm_platform::shortcuts::{
    ACTION_BRIGHTNESS_DOWN, ACTION_BRIGHTNESS_UP, ACTION_FOCUS_NEXT_MONITOR,
    ACTION_FOCUS_PREV_MONITOR, ACTION_MIC_MUTE, ACTION_MOVE_WINDOW_NEXT_MONITOR,
    ACTION_MOVE_WINDOW_PREV_MONITOR, ACTION_OPEN_ASSISTANT_CTRL_ALT, ACTION_OPEN_ASSISTANT_SUPER,
    ACTION_OPEN_FILES_CTRL_ALT, ACTION_OPEN_FILES_SUPER, ACTION_OPEN_FINDER,
    ACTION_OPEN_FINDER_CTRL_ALT, ACTION_OPEN_TERMINAL_CTRL_ALT, ACTION_OPEN_TERMINAL_SUPER,
    ACTION_VOLUME_DOWN, ACTION_VOLUME_MUTE, ACTION_VOLUME_UP,
};
use flamewm_platform::system::{MediaAudioKey, MediaBrightnessKey};
use flamewm_window_core::keyboard_tile::Direction;
use flamewm_window_core::{SnapTarget, snap_geometry as core_snap_geometry};
use x11rb::connection::Connection;
use x11rb::errors::{ReplyError, ReplyOrIdError};
use x11rb::protocol::damage::{self};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shape::ConnectionExt as _;
use x11rb::protocol::xproto::{
    Allow, Atom, AtomEnum, Button, ButtonIndex, ButtonPressEvent, ButtonReleaseEvent,
    CONFIGURE_NOTIFY_EVENT, ChangeWindowAttributesAux, ClientMessageEvent, ClipOrdering,
    ConfigWindow, ConfigureNotifyEvent, ConfigureRequestEvent, ConfigureWindowAux, ConnectionExt,
    CreateWindowAux, EnterNotifyEvent, EventMask, GetGeometryReply, GrabMode, GrabStatus,
    InputFocus, KeyButMask, KeyPressEvent, KeyReleaseEvent, LeaveNotifyEvent, MapRequestEvent,
    MapState, ModMask, MotionNotifyEvent, PropMode, Screen, SetMode, StackMode, Window,
    WindowClass,
};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

use crate::atoms::{AnyError, Atoms};
use crate::chrome;
use crate::classifier::{WindowKind, classify};
use crate::client::ManagedClient;
use crate::decoration::policy::{
    Decoration, DecorationHints, decoration_policy, gtk_frame_extents, motif_decorations_field,
};
use crate::event_pump::WmEventPump;
use crate::frame::controller::{ControllerState, FrameEffect, FrameEvent};
use crate::frame::coords::{RootPoint, RootRect};
use crate::frame::geometry::{
    FrameExtents, GeometryReason, GeometryRequest, frame_to_client_root,
    plan_client_configure_explicit,
};
use crate::frame::model::{
    FrameControl, FrameRegion, PlacementMode, PlacementSnapshot, PlacementState, ResizeEdges,
    frame_border_for_mode,
};
use crate::frame::resources::{
    FrameEventTarget, FrameRegistry, FrameResources, INPUT_CHILD_EVENT_MASK, cursor_for_region,
};
use crate::frame::session::{InteractionSession, MoveSession};
use crate::geometry::Rect;
use crate::parse_wm_class;
use crate::size_hints::ClientSizeHints;
use crate::snap_preview::{self, SnapPreviewSurface};
use flamewm_api::workspace::GridDirection;

pub mod chrome_runtime;
pub mod configure;
pub mod drag_modifier;
pub mod interaction;
pub mod lifecycle;

const BUTTON_PRIMARY: Button = 1;
/// How long after a fullscreen escape press a second press may kill the client that kept the keyboard.
const ESCAPE_KILL_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

/// Shortcut action ids that were bound but have no WM handler, logged once each.
static UNHANDLED_SHORTCUTS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn log_unhandled_shortcut_once(action: &str) {
    let mut seen = UNHANDLED_SHORTCUTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if seen.insert(action.to_owned()) {
        eprintln!("flamewm: shortcut action {action} has no WM handler; ignored");
    }
}

/// Focus revert target when the focused client is destroyed or unmapped. `NONE` would make the X
/// server discard key events and skip passive root grabs, silently killing every WM shortcut.
const FOCUS_REVERT_TO: InputFocus = InputFocus::POINTER_ROOT;

/// Gated key diagnostics: `FLAMEWM_KEY_DIAG=1` enables stderr key logging.
/// Read once per process; normal runs print nothing.
pub(crate) fn key_diag_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| env::var("FLAMEWM_KEY_DIAG").is_ok_and(|value| value == "1"))
}

/// Workspace a navigation shortcut must activate in the product two-row grid, or `None` when the
/// action is not a workspace shortcut or the grid has no neighbour in that direction. `wrap` is the
/// live `workspaceWrap` switch: when off, the grid edges stop the move instead. The grid itself is
/// owned by `flamewm_api::workspace`.
fn workspace_shortcut_target(
    current: usize,
    count: usize,
    action: &str,
    wrap: bool,
) -> Option<usize> {
    flamewm_api::shortcuts::workspace_direction(action).and_then(|direction| {
        flamewm_api::workspace::workspace_neighbor(current, count, direction, wrap)
    })
}

const WM_STATE_WITHDRAWN: u32 = 0;
const WM_STATE_NORMAL: u32 = 1;
const WM_STATE_ICONIC: u32 = 3;

/// Media-key presses one reactor turn can hold. A held key repeats far slower than a turn drains, so
/// the cap is not reached in practice; a press past it is dropped.
const MEDIA_KEY_BATCH: usize = 32;

/// Order-preserving, fixed-capacity batch of one media-key kind for a reactor turn. Each press is
/// kept, so a turn with two presses applies both; a single slot kept only the last one.
#[derive(Debug, Clone, Copy)]
pub struct MediaKeyBatch<K> {
    keys: [Option<K>; MEDIA_KEY_BATCH],
}

impl<K> Default for MediaKeyBatch<K> {
    fn default() -> Self {
        Self {
            keys: std::array::from_fn(|_| None),
        }
    }
}

impl<K: Copy> MediaKeyBatch<K> {
    /// Keeps `key` after the presses already held in this turn.
    pub fn push(&mut self, key: K) {
        if let Some(slot) = self.keys.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(key);
        }
    }

    /// The presses of this turn, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = K> + '_ {
        self.keys.iter().flatten().copied()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.iter().all(Option::is_none)
    }
}

/// Accumulated invalidation for one reactor turn. Semantic owners mark the
/// affected facets; the reactor flush drains them once per turn.
#[derive(Debug, Clone, Copy, Default)]
pub struct WmChangeSet {
    pub windows: bool,
    pub workspaces: bool,
    pub panels: bool,
    pub work_area: bool,
    /// One-shot request from the `ToggleStartMenu` shortcut; the flush emits it once.
    pub start_menu_toggle: bool,
    /// One-shot request from the Launcher shortcut; the flush emits it once.
    pub launcher_toggle: bool,
    /// One-shot request from the Alt+Super+D shortcut; the flush flips `dock.autoHide`.
    pub dock_auto_hide_toggle: bool,
    /// Media-key presses of this turn, in arrival order; the flush dispatches each one through the
    /// platform host, so two presses in one turn step twice.
    pub media_audio_keys: MediaKeyBatch<MediaAudioKey>,
    /// Brightness-key presses of this turn, in arrival order; the flush applies each one.
    pub media_brightness_keys: MediaKeyBatch<MediaBrightnessKey>,
    /// Lock-state edge seen on the root property (`Some(true)` locked); the flush emits it once.
    pub session_lock_edge: Option<bool>,
}

impl WmChangeSet {
    fn take(&mut self) -> Self {
        let out = *self;
        *self = Self::default();
        out
    }

    #[cfg(test)]
    fn any(self) -> bool {
        self.windows
            || self.workspaces
            || self.panels
            || self.work_area
            || self.start_menu_toggle
            || self.launcher_toggle
            || self.dock_auto_hide_toggle
            || !self.media_audio_keys.is_empty()
            || !self.media_brightness_keys.is_empty()
            || self.session_lock_edge.is_some()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WmConfig {
    pub titlebar_height: u16,
    pub frame_border: u16,
    pub panel_reserve: u16,
    pub snap_zone: i32,
    pub workspaces: usize,
    pub title_double_click: crate::frame::title_action::TitleDoubleClick,
    pub drag_modifier: drag_modifier::DragModifier,
}

impl Default for WmConfig {
    fn default() -> Self {
        Self {
            titlebar_height: chrome::TITLEBAR_HEIGHT,
            frame_border: chrome::FRAME_BORDER,
            panel_reserve: 0,
            snap_zone: 24,
            workspaces: 4,
            title_double_click: crate::frame::title_action::TitleDoubleClick::from_env(),
            drag_modifier: drag_modifier::DragModifier::from_env(),
        }
    }
}

impl WmConfig {
    #[must_use]
    pub fn from_env() -> Self {
        let mut config = Self::default();
        config.titlebar_height = env_u16("FLAMEWM_TITLEBAR_HEIGHT", config.titlebar_height, 20, 72);
        config.panel_reserve = env_u16("FLAMEWM_PANEL_RESERVE", config.panel_reserve, 0, 256);
        config.snap_zone = i32::from(env_u16(
            "FLAMEWM_SNAP_ZONE",
            config.snap_zone as u16,
            4,
            128,
        ));
        config.workspaces = usize::from(env_u16(
            "FLAMEWM_WORKSPACES",
            config.workspaces as u16,
            1,
            flamewm_api::workspace::MAX_WORKSPACES as u16,
        ));
        config
    }
}

impl WmConfig {
    /// Starts from the persisted workspace count; `FLAMEWM_WORKSPACES` still wins when set.
    #[must_use]
    pub fn with_persisted_workspaces(self, settings_path: &std::path::Path) -> Self {
        let env_set = env::var_os("FLAMEWM_WORKSPACES").is_some_and(|value| !value.is_empty());
        let persisted = load_persisted_count(&count_store_path(settings_path));
        self.resolve_workspaces(env_set, persisted)
    }

    fn resolve_workspaces(mut self, env_set: bool, persisted: Option<usize>) -> Self {
        if let (false, Some(count)) = (env_set, persisted) {
            self.workspaces = count;
        }
        self
    }
}

#[cfg(test)]
mod margin_rehome_tests;
#[cfg(test)]
mod workspace_count_tests;

fn env_u16(name: &str, default: u16, min: u16, max: u16) -> u16 {
    env::var(name)
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .map_or(default, |value| value.clamp(min, max))
}

fn any_conn_err(error: x11rb::errors::ConnectionError) -> AnyError {
    let mut report = StartupReport::default();
    report.push(connection_lost_fault(error.to_string().as_str()));
    eprintln!("{}", report.render());
    Box::new(std::io::Error::other(error.to_string()))
}

/// `_NET_FRAME_EXTENTS` for a server-decorated frame in `mode`: the effective
/// border (configured only while floating) plus the outline band on left,
/// right and bottom, and titlebar plus border on top. The band is part of the
/// frame, so the application still receives exactly the size it requested.
fn frame_extents_for_mode(
    mode: PlacementMode,
    configured_border: u16,
    titlebar: u16,
    band: u16,
) -> [u32; 4] {
    // Fullscreen has no titlebar, border or band: the client covers the whole output.
    if matches!(mode, PlacementMode::Fullscreen) {
        return [0; 4];
    }
    let border = u32::from(frame_border_for_mode(mode, configured_border));
    let band = u32::from(band);
    [
        border + band,
        border + band,
        u32::from(titlebar) + border,
        border + band,
    ]
}

/// True unless `client` already has exactly `extents` published (first publish always true).
fn frame_extents_needs_publish(
    published: &HashMap<Window, [u32; 4]>,
    client: Window,
    extents: [u32; 4],
) -> bool {
    published.get(&client) != Some(&extents)
}

/// True unless the last published client list and stacking are exactly `next` (first publish always true).
fn client_list_needs_publish(
    published: Option<&(Vec<Window>, Vec<Window>)>,
    client_list: &[Window],
    stacking: &[Window],
) -> bool {
    published.is_none_or(|(list, stack)| list != client_list || stack != stacking)
}

fn snap_target_bits(target: SnapTarget) -> u64 {
    match target {
        SnapTarget::None => 0,
        SnapTarget::LeftHalf => 1,
        SnapTarget::RightHalf => 2,
        SnapTarget::TopHalf => 3,
        SnapTarget::BottomHalf => 4,
        SnapTarget::TopLeftQuarter => 5,
        SnapTarget::TopRightQuarter => 6,
        SnapTarget::BottomLeftQuarter => 7,
        SnapTarget::BottomRightQuarter => 8,
        SnapTarget::Maximize => 9,
    }
}

pub(crate) struct Wm<'a, C: Connection> {
    conn: &'a C,
    screen_num: usize,
    config: WmConfig,
    atoms: Atoms,
    support_window: Window,
    catalog: std::sync::Arc<flamewm_applications::ApplicationCatalog>,
    icon_service: Rc<RefCell<flamewm_integrations_linux::icon_service::IconService>>,
    deferred_icon_jobs: HashMap<Window, (u64, flamewm_integrations_linux::icon_service::IconJob)>,
    /// One `(client, token)` ticket per catalog request, keyed by the icon job it waits on. A completion
    /// takes the key's tickets. A job the WM refuses or discards (stopped service, queue refusal, a
    /// replaced or stale deferred job) releases its ticket through `forget_icon_requester`. A ticket that
    /// coalesced onto a pending job the service later displaces is not seen here and stays until the
    /// client is torn down or its icon changes.
    icon_requests: HashMap<flamewm_integrations_linux::icons::IconKey, Vec<(Window, u64)>>,
    next_client_lifetime: u64,
    /// Last session-lock flag observed on the root property; `None` until the first `PropertyNotify`.
    session_locked: Option<bool>,
    xres: crate::xres_identity::XresIdentity,
    clients: HashMap<Window, ManagedClient>,
    /// A logout or power-off waiting for application windows to close; see `exit_flow`.
    pending_exit: Option<exit_flow::PendingExit>,
    managed_order: Vec<Window>,
    frame_to_client: HashMap<Window, Window>,
    /// Last `_NET_FRAME_EXTENTS` value published per client; skips identical re-publishes.
    frame_extents_published: HashMap<Window, [u32; 4]>,
    /// The WM's copy of each managed client's `_NET_WM_STATE` list. Focus toggles edit it instead
    /// of reading the property; every WM writer stores its result here.
    net_wm_state_cache: RefCell<HashMap<Window, Vec<Atom>>>,
    /// Last `_NET_WM_WINDOW_TYPE` list observed per client, seeded at map time;
    /// a `PropertyNotify` whose fresh read equals it skips snapshot invalidation.
    net_wm_window_type_cache: RefCell<HashMap<Window, Vec<Atom>>>,
    /// Last raw `_MOTIF_WM_HINTS` (CARDINAL[5]) and `_GTK_FRAME_EXTENTS`
    /// (CARDINAL[4]) payloads read for a client, seeded by every
    /// `read_decoration` (including the manage-time read). A `PropertyNotify`
    /// whose fresh read of the notified property equals the cached payload
    /// skips `refresh_decoration` entirely. Full-payload equality is
    /// conservative: a change in a field the policy ignores still refreshes,
    /// where `refresh_decoration`'s derived `Decoration` check then returns.
    /// `WindowKind` is fixed at manage time, so equal raw hints imply an
    /// equal derived decoration.
    decoration_hints_cache: RefCell<HashMap<Window, RawDecorationHints>>,
    /// Last `_NET_CLIENT_LIST` and `_NET_CLIENT_LIST_STACKING` pair published; skips identical re-publishes.
    client_list_published: Option<(Vec<Window>, Vec<Window>)>,
    /// A client-list-affecting change (manage/unmanage) asked for a publish; the event-batch
    /// boundary in `event_loop` flushes it once, so a mass teardown costs one `QueryTree` per
    /// batch instead of one per destroyed window. Never stale beyond that batch.
    client_list_dirty: bool,
    /// Last wallpaper layout published on the root; skips identical re-publishes.
    wallpaper_layout_published: Option<Vec<u32>>,
    /// Last `_NET_CURRENT_DESKTOP` value published; skips identical re-publishes.
    current_desktop_published: std::cell::Cell<Option<u32>>,
    /// Last `_NET_ACTIVE_WINDOW` value published; skips identical re-publishes.
    active_window_published: std::cell::Cell<Option<Window>>,
    /// Inputs of the last `_NET_*` workspace metadata publish (count, screen, work area, dock
    /// reserve); skips rebuilding and rewriting identical payloads.
    #[allow(clippy::type_complexity)]
    // keyed cache slot; a type alias would only hide the key fields
    workspace_metadata_published: std::cell::Cell<
        Option<(
            usize,
            Rect,
            Rect,
            Option<(flamewm_window_core::dock_reserve::ReserveEdge, i32)>,
        )>,
    >,
    /// Frames are redirected automatically through Composite (no compositing manager runs), so
    /// their contents stay valid off screen for translucent windows above them.
    redirect_frames: bool,
    /// Unredirect fullscreen opaque frames unless `FLAMEWM_UNREDIRECT_FULLSCREEN=0` (see
    /// `unredirect.rs`). Read once at startup; off means no X request from that module.
    unredirect_fullscreen: bool,
    /// Root stacking may have changed since the last windowed bypass probe.
    stacking_dirty: bool,
    /// Topmost uncovered client chosen by that probe.
    windowed_bypass: Option<Window>,
    /// Interned `_NET_WM_WINDOW_OPACITY` when `unredirect_fullscreen` is on; zero otherwise.
    unredirect_opacity_atom: u32,
    /// Interned `_NET_WM_OPAQUE_REGION`, same gate.
    unredirect_opaque_region_atom: u32,
    registry: FrameRegistry,
    sessions: HashMap<Window, ControllerState>,
    // Declared before `renderer`: overlays must drop while the renderer's display is open.
    /// Timing owner for minimize/restore/maximize flights.
    animator: Animator,
    overlays: HashMap<Window, TransitionOverlay>,
    /// One ARGB ring window per client when a compositing manager can blend it: the outline is
    /// then drawn over the client's own pixels instead of into the frame's outermost band.
    outline_overlays: HashMap<Window, flamewm_render_x11::OutlineOverlay>,
    /// Compositing-manager + 32-bit-visual probe, read once from the renderer's display.
    outline_overlay_available: bool,
    /// Finished overlays kept above a remapped window until the client has had time to paint.
    linger: animation::Linger<WarpOverlay>,
    /// Damage objects on clients whose overlay lingers; the first damage releases the overlay.
    damage_watch: HashMap<Window, u32>,
    /// Capture kept from a completed minimize so the matching restore can reuse it.
    minimized_captures: CaptureCache<CapturedImage>,
    /// Window-open effects armed at first map, waiting for a paintable capture on Expose.
    open_gate: OpenGate,
    renderer: Option<Rc<RefCell<flamewm_render_x11::ExternalDecorationRenderer>>>,
    current_workspace: usize,
    workspace_count: usize,
    /// Window rules and remembered geometry; shared with the inotify reload callback.
    pub(super) window_config: crate::window_config::SharedWindowConfig,
    active: Option<Window>,
    /// Last focused window per workspace, recorded when leaving that workspace.
    workspace_focus: Vec<Option<Window>>,
    screen_rect: Rect,
    output_work_areas: Vec<OutputWorkArea>,
    /// Dock reserve the work area was last reconciled with; a change re-lays out windows even when
    /// no host output area moved.
    applied_dock: Option<(flamewm_window_core::dock_reserve::ReserveEdge, i32)>,
    /// Last `work_area()` result keyed by the screen rect and dock reserve it was derived from;
    /// `mark_work_area` clears it when a strut changes.
    #[allow(clippy::type_complexity)]
    // keyed cache slot; a type alias would only hide the key fields
    work_area_cache: std::cell::Cell<
        Option<(
            Rect,
            Option<(flamewm_window_core::dock_reserve::ReserveEdge, i32)>,
            Rect,
        )>,
    >,
    /// Region map and output bounds for the last controller build; see `ControllerGeometryCache`.
    controller_geometry: ControllerGeometryCache,
    /// Set by `RandR` notifications; the runtime refreshes the display snapshot on the next turn.
    display_topology_dirty: TopologyDirty,
    /// Output and active window left by the last `focus_monitor` step. An empty output takes no
    /// focus, so the active window still names the previous output; this keeps repeats moving on.
    monitor_focus_cursor: Option<(flamewm_api::OutputId, Option<Window>)>,
    /// Desktop CRTC modes and the hold/restore state for fullscreen mode changes.
    desktop_mode: desktop_mode::DesktopModeTracker,
    /// `XInput2` raw key feed for escape chords while a client holds the keyboard.
    raw_keys: Option<raw_keys::RawKeys>,
    /// Show-desktop toggle state: the iconified set and the active window to focus on restore.
    show_desktop: show_desktop::ShowDesktop,
    /// Fullscreen client broken out by the last escape press, killed if a second press follows.
    escape_pending: Option<(Window, std::time::Instant)>,
    /// `_NET_WM_PING` deadlines for closing clients and the unresponsive set.
    pings: ping::PingState,
    /// Last user input seen by the WM; gates unrequested focus changes (`focus_guard`).
    focus_guard: focus_guard::FocusGuard,
    /// `_NET_WM_STATE_ABOVE` / `BELOW` layer per client; absent is the normal layer.
    stack_layers: HashMap<Window, stack_layer::StackLayer>,
    /// Alt+Tab session state and the focus history that orders it.
    switcher: switcher::Switcher,
    kbd_grab: Option<keyboard_grab::ActiveKeyboardGrab>,
    /// A move or resize refused on press, with the keycode whose release retries it.
    kbd_pending: Option<(flamewm_window_core::keyboard_move_resize::Mode, u8)>,
    /// Keysym table for `keyboard_grab_key`; dropped on every `MappingNotify`.
    keymap: keyboard_grab::KeymapCache,
    mru: switcher::Mru,
    /// Overlay snapshot queued for the next reactor flush.
    switcher_signal: Option<flamewm_control_wire::ControlSignal>,
    /// Alt+Tab previews: captured while the switcher is open, dropped when it closes.
    switcher_thumbs: switcher_thumb_provider::ThumbProvider,
    /// RENDER picture formats for the thumbnail capture, filled once per connection.
    switcher_render: switcher_thumb_x11::RenderCache,
    /// Preview generations sent in the open switcher session; cleared on open.
    switcher_previews: switcher::PreviewLedger,
    switcher_budget: switcher_thumb_provider::CaptureBudget,
    /// DAMAGE objects on the windows the open switcher lists; a repaint refreshes their preview.
    switcher_damage: HashMap<Window, u32>,
    /// A watched window repainted since the last switcher pump: one republish covers them all.
    switcher_republish_due: bool,
    /// Alt+Tab previews: captured while the switcher is open, dropped when it closes.
    dock_struts: HashMap<Window, [u32; 12]>,
    /// Mapped override-redirect popups (menus, flyouts). Stack order is desktop < normal <
    /// popup < dock: each normal raise restacks these directly above the raised frame.
    popup_windows: HashSet<Window>,
    snap_preview: SnapPreviewSurface,
    chrome_runtimes: HashMap<Window, chrome_runtime::ChromeRuntime>,
    /// Edge colours sampled from `GetImage` during interactive drags. Keyed by the
    /// client's painted rect so a pure move reuses one sample instead of three
    /// synchronous round trips per chrome repaint.
    client_edges: HashMap<
        Window,
        (
            crate::frame::chrome::ClientEdgesKey,
            Rc<crate::frame::chrome::ClientEdges>,
        ),
    >,
    /// Live skin chrome tokens (settings-derived); changes repaint all frames.
    decoration_tokens: flamewm_skin::recipes::decoration::ChromeTokens,
    /// `titlebars` value the frames were last reflowed for; a change resizes every Server frame.
    titlebars_applied: bool,
    /// `windowMargin` the maximized and placed frames were last laid out for; a change re-homes
    /// every frame so a stale inset (for example 2 px kept after setting 0) is not left behind.
    window_margin_applied: i32,
    /// Shadow strips per floating frame (`wm/shadow.rs`).
    frame_shadows: HashMap<Window, shadow::FrameShadow>,
    /// Root generation and staleness stamps that decide when a strip re-shades.
    shadow_scene: shadow::ShadowScene,
    /// Clients whose bottom corners were clipped to a rounded frame; used to
    /// restore the unshaped client when the decoration turns square.
    rounded_clients: HashSet<Window>,
    changes: WmChangeSet,
    /// Bare-Super tap state; see `SuperTap`. Start toggles only through it.
    super_tap: SuperTap,
    pointer_ingress_probe: PointerIngressProbe,
    resize_probe: Option<ResizeProbe>,
    /// Button whose press began the active interaction session. Only its release ends the session.
    session_button: Button,
    edge_drag: Option<EdgeDragPending>,
    hot_corner: hot_corner::HotCornerState,
    /// shake-to-locate enlarge/restore state; no timer unless the cursor is enlarged.
    shake_locate: shake_locate::ShakeState,
    mouse_workspace_cooldowns: MouseWorkspaceCooldowns,
    /// Client whose titlebar repaint is paced to the frame interval during a move.
    chrome_deferred: Option<Window>,
    /// When the titlebar was last painted by the paced path.
    chrome_paint_at: Option<std::time::Instant>,
    /// Last native configure of a live interactive resize; paced to one per frame.
    resize_configure_at: Option<std::time::Instant>,
    /// Latest paced live-resize configure batch, replayed once the interval elapses (trailing edge).
    resize_deferred: Option<(Window, Vec<FrameEffect>)>,
    /// Pure 60/s cap for outline-mode move/resize rasters; newest geometry wins while paced.
    outline_raster: resize_raster::OutlineRasterGate<RootRect>,
    /// Deadline and newest outline geometry held back by the gate; `None` when idle.
    outline_pending: Option<(std::time::Instant, RootRect)>,
}

#[macro_use]
mod configure_summary;
mod client_state;
mod close_policy;
mod configure_handlers;
mod construct;
mod controllers;
mod counters;
mod desktop_mode;
mod drag_edge;
mod effects;
mod event_errors;
mod event_loop;
mod events;
mod exit_flow;
mod focus_guard;
mod hot_corner;
mod icons;
mod keyboard_grab;
mod keyboard_tile;
mod launch_reads;
mod manage;
mod monitor_actions;
mod outputs;
mod overlay;
mod paint;
mod ping;
mod pointer;
mod probes;
mod publish;
mod raw_keys;
mod rects;
mod release;
mod resize_raster;
mod resource_facts;
mod shadow;
mod shake_locate;
mod show_desktop;
mod stack_layer;
#[cfg(test)]
mod startup_fault_tests;
mod super_tap;
mod switcher;
mod underlay_refresh;
mod unredirect;
// Alt+Tab thumbnail policy, provider and X11 source; driven by the switcher (see switcher.rs).
#[cfg(test)]
mod bench_stacking;
#[cfg(test)]
mod bench_switch;
mod switcher_thumb_provider;
mod switcher_thumb_x11;
mod switcher_thumbs;
mod take_focus;
mod trace;
mod transient_group;
mod transient_placement;
mod transition;
mod window_ops;
mod window_state;
mod workspace;
mod workspace_state;

use configure_summary::*;
pub(crate) use construct::StartupFault;
use construct::*;
use controllers::*;
use counters::{bump, emit_resize_summary, move_counters, read, resize_counters};
use drag_edge::*;
pub(crate) use event_loop::{next_wait_timeout, run_with_hook};
#[cfg(test)]
use icons::{icon_completion_matches, retain_deferred_icon_job};
use outputs::*;
pub(crate) use ping::UnresponsiveClients;
use rects::*;
use release::*;
use super_tap::*;
use trace::*;
pub(crate) use workspace_state::flamewm_workspace_root;
use workspace_state::*;

#[cfg(test)]
const WM_SOURCE: &str = concat!(
    include_str!("manage.rs"),
    include_str!("configure_handlers.rs"),
    include_str!("effects.rs"),
    include_str!("paint.rs"),
    include_str!("publish.rs"),
    include_str!("events.rs"),
    include_str!("pointer.rs"),
    include_str!("window_ops.rs"),
    include_str!("transition.rs"),
    include_str!("overlay.rs"),
    include_str!("workspace.rs"),
    include_str!("client_state.rs"),
    include_str!("configure_summary.rs"),
    include_str!("construct.rs"),
    include_str!("controllers.rs"),
    include_str!("drag_edge.rs"),
    include_str!("event_loop.rs"),
    include_str!("icons.rs"),
    include_str!("outputs.rs"),
    include_str!("probes.rs"),
    include_str!("rects.rs"),
    include_str!("release.rs"),
    include_str!("super_tap.rs"),
    include_str!("trace.rs"),
    include_str!("window_state.rs"),
    include_str!("workspace_state.rs"),
    include_str!("mod.rs"),
);

impl<C: Connection> Wm<'_, C> {
    pub fn take_changes(&mut self) -> WmChangeSet {
        self.changes.take()
    }

    fn mark_windows(&mut self) {
        self.changes.windows = true;
    }

    fn mark_workspaces(&mut self) {
        self.changes.workspaces = true;
    }

    fn mark_work_area(&mut self) {
        // Strut or output geometry changed: the cached work area is no longer valid.
        self.work_area_cache.set(None);
        self.changes.work_area = true;
    }
}

/// Target frame rect for a managed client after the output layout changes.
/// Floating windows keep a quarter visible on the outputs (may overflow the work area);
/// Snapped and Maximized keep work-area semantics; Fullscreen fills its output's full geometry (no margin).
fn rehome_outer(
    mode: PlacementMode,
    outer: Rect,
    outputs: &[OutputWorkArea],
    global: Rect,
    window_margin: i32,
) -> Rect {
    match mode {
        PlacementMode::Fullscreen => {
            select_output_for_rect(outputs, outer).map_or(global, |index| outputs[index].geometry)
        }
        PlacementMode::Maximized => {
            let work_area = to_core_rect(work_area_for_rect_in(outputs, global, outer));
            from_core_rect(flamewm_window_core::apply_window_margin(
                work_area,
                work_area,
                window_margin,
            ))
        }
        PlacementMode::Snapped(target) => {
            // Re-snap in the work area now holding the frame (or the nearest survivor), so the
            // half or quarter is the one a fresh snap would commit, not the lost output's size.
            let work_area = to_core_rect(work_area_for_rect_in(outputs, global, outer));
            let snapped = core_snap_geometry(
                target.core(),
                work_area,
                flamewm_api::Size::new(work_area.width, work_area.height),
            );
            from_core_rect(flamewm_window_core::apply_window_margin(
                snapped,
                work_area,
                window_margin,
            ))
        }
        PlacementMode::Floating => {
            let rects: Vec<RootRect> = outputs
                .iter()
                .map(|output| RootRect::from_legacy(output.geometry))
                .collect();
            from_root_rect(keep_on_outputs(
                RootRect::from_legacy(outer),
                &rects,
                RootRect::from_legacy(global),
            ))
        }
    }
}

/// Stacking for a dock: directly above `frame`, the normal window just raised to the top.
fn dock_above_frame_aux(frame: Window) -> ConfigureWindowAux {
    ConfigureWindowAux::new()
        .sibling(frame)
        .stack_mode(StackMode::ABOVE)
}

/// Stacking for a dock that a fullscreen frame must cover: directly below `frame`.
fn dock_below_frame_aux(frame: Window) -> ConfigureWindowAux {
    ConfigureWindowAux::new()
        .sibling(frame)
        .stack_mode(StackMode::BELOW)
}

/// Zero-strut docks include reveal strips and panels on interior monitor edges.
fn reveal_strip_windows(docks: impl IntoIterator<Item = (Window, bool)>) -> Vec<Window> {
    docks
        .into_iter()
        .filter(|&(_, reserves_space)| !reserves_space)
        .map(|(dock, _)| dock)
        .collect()
}

#[cfg(test)]
mod dock_stacking_tests {
    use super::reveal_strip_windows;

    #[test]
    fn reveal_strips_are_the_zero_strut_docks() {
        assert_eq!(
            reveal_strip_windows(vec![(1, true), (2, false), (3, true), (4, false)]),
            vec![2, 4]
        );
    }
}

fn resolve_frame_event_source(registry: &FrameRegistry, event: Window, child: Window) -> Window {
    registry.lookup_by_xid(child).map_or(event, |_| child)
}

/// A press on an already-active client is replayed without focus or restacking.
fn should_focus_on_press(active: Option<Window>, client: Window) -> bool {
    active != Some(client)
}

/// Client-area press focus action. `Reassert` re-sends X input focus to an already-active
/// client: the cached `active` can diverge from the server's focus (popups, client-initiated
/// focus, unmap reverts), and FocusIn/FocusOut are not tracked, so a press must not trust it.
#[derive(Debug, PartialEq, Eq)]
enum PressFocus {
    Focus,
    Reassert,
    Skip,
}

/// While another window is fullscreen the active client may be stacked under it (the fullscreen
/// transition restacks without moving focus), so its press takes the full raising path.
fn press_focus_action(
    active: Option<Window>,
    client: Window,
    button: u8,
    other_fullscreen: bool,
) -> PressFocus {
    if !matches!(button, 1..=3) {
        PressFocus::Skip
    } else if other_fullscreen || should_focus_on_press(active, client) {
        PressFocus::Focus
    } else {
        PressFocus::Reassert
    }
}

/// Whether frames may be redirected automatically: the Composite extension exists and no
/// compositing manager owns `_NET_WM_CM_S<screen>` (one would composite the frames itself).
fn automatic_frame_redirect_available<C: Connection>(conn: &C, screen_num: usize) -> bool {
    use x11rb::protocol::composite::ConnectionExt as _;
    let composite = conn
        .composite_query_version(0, 4)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some_and(|version| (version.major_version, version.minor_version) >= (0, 2));
    if !composite {
        return false;
    }
    let name = format!("_NET_WM_CM_S{screen_num}");
    let owner = flamewm_x11_desktop::atoms::intern(conn, true, name.as_bytes())
        .ok()
        .filter(|&atom| atom != x11rb::NONE)
        .and_then(|atom| conn.get_selection_owner(atom).ok())
        .and_then(|cookie| cookie.reply().ok())
        .map_or(x11rb::NONE, |reply| reply.owner);
    owner == x11rb::NONE
}

fn pointer_grab_target(requested: Window, resources: FrameResources) -> bool {
    requested == resources.frame || resources.children().contains(&requested)
}

impl<C: Connection> Drop for Wm<'_, C> {
    fn drop(&mut self) {
        self.snap_preview.hide(self.conn);
        crate::display_off::restore_on_exit(self.conn);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod controller_geometry_tests;

#[cfg(test)]
mod transition_fix_tests;

/// `_NET_WM_MOVERESIZE` direction (EWMH 0 = top-left, clockwise) to frame edges.
/// Whether an input child is mapped for `decoration`. A Flame frame maps all of them. A
/// client-drawn (GTK CSD) frame maps only its eight resize handles, so edges and corners
/// still resize; title drag and controls stay with the client.
fn input_child_mapped(
    decoration: Decoration,
    region: Option<FrameRegion>,
    titlebars: bool,
    fullscreen: bool,
    maximized: bool,
) -> bool {
    match decoration {
        // A fullscreen client has no chrome: no grip or control may sit over the output corners
        // and edges, or it swallows presses meant for the client.
        _ if fullscreen => false,
        // A maximized client cannot be resized from its edges (KWin and FlameWM both pin it to the
        // work area), so the resize strips and corner grips are not real handles and would swallow
        // the edge pixels of the client. The title controls stay mapped.
        _ if maximized && matches!(region, Some(FrameRegion::Resize(_))) => false,
        // With the titlebar hidden only the resize strips keep their input children;
        // the title-drag body and the three control cells must not be mapped.
        Decoration::Server if !titlebars => matches!(region, Some(FrameRegion::Resize(_))),
        Decoration::Server => true,
        Decoration::ClientSide => matches!(region, Some(FrameRegion::Resize(_))),
        Decoration::None => false,
    }
}

#[cfg(test)]
mod input_child_mapped_tests {
    use super::{Decoration, FrameRegion, input_child_mapped};
    use crate::frame::model::{FrameControl, ResizeEdges};

    #[test]
    fn fullscreen_maps_no_input_child_for_any_decoration() {
        let resize = Some(FrameRegion::Resize(ResizeEdges::top_left()));
        for decoration in [Decoration::Server, Decoration::ClientSide, Decoration::None] {
            for region in [resize, Some(FrameRegion::Client), None] {
                assert!(!input_child_mapped(decoration, region, true, true, false));
                assert!(!input_child_mapped(decoration, region, false, true, false));
            }
        }
    }

    #[test]
    fn windowed_corner_grip_stays_mapped() {
        let resize = Some(FrameRegion::Resize(ResizeEdges::top_left()));
        assert!(input_child_mapped(
            Decoration::Server,
            resize,
            true,
            false,
            false
        ));
        assert!(input_child_mapped(
            Decoration::ClientSide,
            resize,
            true,
            false,
            false
        ));
        assert!(!input_child_mapped(
            Decoration::None,
            resize,
            true,
            false,
            false
        ));
    }

    #[test]
    fn maximized_drops_resize_strips_but_keeps_title_controls() {
        let resize = Some(FrameRegion::Resize(ResizeEdges::top_left()));
        let control = Some(FrameRegion::Control(FrameControl::Close));
        assert!(!input_child_mapped(
            Decoration::Server,
            resize,
            true,
            false,
            true
        ));
        assert!(!input_child_mapped(
            Decoration::ClientSide,
            resize,
            true,
            false,
            true
        ));
        assert!(input_child_mapped(
            Decoration::Server,
            control,
            true,
            false,
            true
        ));
    }
}

fn resize_edges_for_direction(direction: u32) -> ResizeEdges {
    match direction {
        0 => ResizeEdges::top_left(),
        1 => ResizeEdges::top(),
        2 => ResizeEdges::top_right(),
        3 => ResizeEdges::right(),
        4 => ResizeEdges::bottom_right(),
        5 => ResizeEdges::bottom(),
        6 => ResizeEdges::bottom_left(),
        _ => ResizeEdges::left(),
    }
}

#[cfg(test)]
mod csd_direction_tests;

#[cfg(test)]
mod frame_extents_publish_tests;
