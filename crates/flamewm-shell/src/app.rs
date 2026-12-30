use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local};
use flamewm_api::settings::{SettingValue, SettingsSnapshot, SettingsTransaction};
use flamewm_control_core::ControlRequest;
use flamewm_platform::panel::TaskbarFrame;
use flamewm_shell::async_projection::{self, StartFlyoutNote, StartViewNote};
use flamewm_shell::icon_loader::{DependentSurface, IconLoader, IconTarget};
use flamewm_shell::quick_controls::protocol::OpenResult;
use flamewm_shell::start::StartCategory;
use flamewm_shell::taskbar::tasks::icon_geometry::{
    self, IconGeometrySink, IconGeometryTracker, IconRect,
};
use flamewm_shell::{projection, ShellControl, ShellRuntime, ShellSnapshot, ShellSurfaces};
use flamewm_shell_core::clock::ClockDateTracker;
use flamewm_shell_core::popup::PopupRefusal;
use flamewm_shell_core::status::{AudioSettings, AudioTab, NetworkQuery};
use flamewm_ui_x11::{SurfaceRuntime, UiBackendError};

use crate::taskbar::popup_machine::quick_popup_group;

/// Minimum gap between clock-driven heap trims; churn is handed back at most this often.
const CLOCK_HEAP_TRIM_INTERVAL: Duration = Duration::from_secs(600);

thread_local! {
    /// When the last clock-driven heap trim ran (UI thread only).
    static LAST_CLOCK_HEAP_TRIM: std::cell::Cell<Option<Instant>> =
        const { std::cell::Cell::new(None) };
}

/// C07 stage helper: open a static profiler span. Static labels only.
macro_rules! shell_stage {
    ($label:expr) => {{
        let __point = flamewm_profiler::ProfilePoint::new($label);
        __point.start()
    }};
}

mod bluetooth_session;
mod clipboard_session;
mod control;
mod dock;
mod helpers;
mod icons;
mod input;
mod ipc;
mod launcher_session;
mod panels;
mod polkit_session;
mod popups;
mod quick_popups;
mod settings;
mod slow_op;
mod start_session;
mod start_view;
pub(crate) use start_view::SessionRow;
mod taskbar_tip;
mod timers;
mod tray;
mod usage;
mod weather;

use helpers::{
    clear_transient_state_fields, earliest_wake, end_start_session_fields,
    interaction_target_is_current, media_popup_must_close, media_system_request,
    pager_cell_window_rect, panel_projection_needed, resolve_control_output, resolve_start_output,
    start_icon_refresh_due, take_context_menu_for_popup, taskbar_enabled, taskbar_frame,
    RuntimeIconGeometrySink, ZONE_SETTLE,
};
use quick_popups::{
    apply_quick_open_result, is_quick_popup_kind, quick_popup_kind, QuickOpenResolution,
};
pub(crate) use slow_op::{is_popup_refusal, shell_slow_note};
use start_session::{
    start_launch_session_matches, start_toggle_action, StartLaunchContext, StartToggleAction,
};

pub(crate) struct ShellLoop {
    pub(crate) shell: ShellRuntime,
    pub(crate) surfaces: ShellSurfaces,
    pub(crate) start_model: flamewm_shell_core::StartModel,
    pub(crate) dispatcher: Option<std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
    pub(crate) start_category: StartCategory,
    pub(crate) start_query: String,
    /// `start.showAllProgramsButton`: All Programs / Back to categories row.
    pub(crate) start_show_all_programs_button: bool,
    /// `start.startInAllPrograms`: open directly in the flat application list.
    pub(crate) start_in_all_programs: bool,
    /// `start.showSearchBox`: keep the search field visible before typing.
    pub(crate) start_show_search_box: bool,
    /// `start.confirmSessionActions`: Log Out, Restart and Shut Down wait for the confirm strip.
    pub(crate) start_confirm_session_actions: bool,
    pub(crate) start_selection: flamewm_shell_core::selection::ListSelection,
    /// Highlighted Start row last painted, so a hover repaints only the two changed rows.
    pub(crate) start_highlight: Option<usize>,
    /// Whether `start_highlight` was painted in the rail (search mode) instead of the flyout.
    pub(crate) start_highlight_in_rail: bool,
    /// Hovered Start session row (lock/logout/…), painted by projection.
    pub(crate) start_session_highlight: Option<start_view::SessionHighlight>,
    /// Session highlight last painted into the flyout document, for the paint delta.
    pub(crate) start_session_painted: Option<start_view::SessionHighlight>,
    /// Category last painted into the rail's open-category fill, for the paint delta.
    /// `None` until the first fill write and after a Start session ends, so the next
    /// projection repaints instead of trusting a fill from a closed session.
    pub(crate) painted_start_category: Option<StartCategory>,
    /// First visible Start application row (rows, not pixels); clamped at use.
    pub(crate) start_scroll: usize,
    pub(crate) desktop_hidden: Vec<flamewm_api::WindowRef>,
    pub(crate) launcher: flamewm_shell::launcher::LauncherState,
    /// Launcher lease sequence recorded on the row press that began a click. A release
    /// claims only the session this press saw, so a stale release queued by an earlier
    /// session cannot consume the session that happens to be open when it arrives.
    pub(crate) launcher_press_generation: Option<u64>,
    pub(crate) clipboard: flamewm_shell::clipboard_list::ClipboardList,
    pub(crate) task_drag: Option<flamewm_shell::taskbar::tasks::drag::TaskDrag>,
    pub(crate) task_press_target: Option<(usize, flamewm_shell::runtime::TaskSlotTarget)>,
    /// Last task insertion marker written (panel, target, vertical). A drag motion that
    /// resolves to the same marker skips the redundant document rewrite.
    pub(crate) task_insert_marker: Option<(flamewm_ui_x11::SurfaceHandle, Option<usize>, bool)>,
    /// Slot count of the armed task drag, resolved once on the first dragging motion.
    /// Every later motion and the release reuse it instead of rebuilding the task states.
    pub(crate) task_drag_slot_count: Option<usize>,
    /// File drag held over a taskbar entry (a task slot or a pager cell): the hold timer, the
    /// taskbar output it lives on, and the instant the armed hold fires (feeds the shared wake).
    pub(crate) drag_hover: flamewm_shell::taskbar::drag_hover::DragHoverTimer<
        flamewm_shell::taskbar::drag_hover::HoverEntry,
    >,
    pub(crate) drag_hover_output: Option<flamewm_api::OutputId>,
    /// Taskbar surface the hold was armed on; the hold cancels once that surface goes away.
    pub(crate) drag_hover_surface: Option<flamewm_ui_x11::SurfaceHandle>,
    pub(crate) drag_hover_at: Option<Instant>,
    pub(crate) start_drag: Option<crate::entry::event_router::StartAppDrag>,
    /// Desktop-shortcut copies finished on background workers, drained by the shell tick.
    #[allow(clippy::type_complexity)] // the channel pair of (name, copy result) messages
    pub(crate) shortcut_results: (
        std::sync::mpsc::Sender<(String, Result<std::path::PathBuf, String>)>,
        std::sync::mpsc::Receiver<(String, Result<std::path::PathBuf, String>)>,
    ),
    pub(crate) start_open: bool,
    /// Start error line for a failed launch; cleared on success or reopen.
    pub(crate) start_error: Option<String>,
    /// Invocation currently owned by the visible Start-menu session.
    pub(crate) active_start_launch: Option<StartLaunchContext>,
    pub(crate) context_menu: Option<flamewm_shell::ContextMenuState>,
    /// Keyboard-highlighted row of the open row menu. `None` until a navigation key moves it, so no
    /// row looks active when the menu opens; a pointer hover is styled by the menu's `:hover` rule.
    pub(crate) overflow_row: Option<usize>,
    /// Desktop shown at the last panel reconcile; tells a switch from an occupancy change.
    pub(crate) popup_workspace: Option<usize>,
    /// Typed Wi-Fi password; its buffer is wiped on clear, pop and drop.
    pub(crate) network_secret: flamewm_shell::quick_controls::host::NetworkSecret,
    pub(crate) network_secret_request_id: Option<u64>,
    /// Polkit prompts in arrival order; the card shows the active one.
    pub(crate) polkit_dialog:
        std::rc::Rc<std::cell::RefCell<flamewm_shell::polkit_dialog::PolkitDialog>>,
    /// Session agent that answers prompts. Set only when the agent registers.
    pub(crate) polkit_agent: Option<
        std::rc::Rc<std::cell::RefCell<flamewm_integrations_linux::polkit_agent::PolkitAgent>>,
    >,
    /// Reactor that runs the helper pipes. Set with `polkit_agent`.
    pub(crate) polkit_reactor: Option<flamewm_reactor::ReactorHandle>,
    /// Prompts and display notices of the Bluetooth pairing card, with the typed value.
    pub(crate) bluetooth_dialog:
        std::rc::Rc<std::cell::RefCell<flamewm_shell::bluetooth_dialog::BluetoothDialog>>,
    /// Pairing agent that answers `BlueZ`. Set only when the agent registers.
    pub(crate) bluetooth_agent: Option<
        std::rc::Rc<
            std::cell::RefCell<flamewm_integrations_linux::bluetooth_agent::BluetoothAgent>,
        >,
    >,
    pub(crate) date_tracker: ClockDateTracker,
    /// True once the pager cell rects were published on the X panels. Later
    /// publishes happen only when panels or workspaces change, so a tray- or
    /// clock-only system tick does not rewrite the property and flush X.
    pub(crate) pager_cells_published: bool,
    /// Instant the panel clock must next repaint, or `None` while the taskbar clock
    /// item is hidden. Seconds mode arms every second, otherwise every minute.
    pub(crate) clock_next_at: Option<Instant>,
    /// Settings revision and cache presence the clock cadence was armed for.
    pub(crate) clock_settings_key: Option<(u64, bool)>,
    /// Epoch second of the last panel clock projection; one wall second is painted once even
    /// when the reactor minute timer and the shell deadline land on the same second.
    pub(crate) clock_projected_sec: Option<i64>,
    /// Last clock text written to the panel documents; a tick that formats the same
    /// minute or second writes no document node and shapes no glyphs again.
    pub(crate) clock_text_cache: flamewm_shell::effect_deps::TextCache,
    /// Root-content generation shared by every translucent shell surface. Bumped only
    /// when root children change, never by pointer motion or a dock slide.
    pub(crate) effect_generation: u64,
    /// Surface and popup backdrop percents last installed; the same surface and
    /// material are not registered twice.
    pub(crate) popup_backdrop_percents: Option<(flamewm_ui_x11::SurfaceHandle, (u8, u8))>,
    pub(crate) audio_tab: AudioTab,
    pub(crate) audio_settings: AudioSettings,
    cursor_theme: flamewm_shell::cursor_theme::CursorThemeSync,
    pub(crate) network_query: NetworkQuery,
    pub(crate) settings_revision: u64,
    pub(crate) settings_cache: Option<SettingsSnapshot>,
    pub(crate) dock_surface: Option<flamewm_ui_x11::SurfaceHandle>,
    pub(crate) dock_stage: dock::DockStage,
    pub(crate) taskbar_tip: taskbar_tip::TaskbarTipStage,
    pub(crate) dock_entries: Vec<flamewm_shell_core::dock::DockEntry>,
    /// Stored pins cut by the slot capacity; written back after the visible pins on every edit.
    pub(crate) dock_hidden_pins: Vec<String>,
    pub(crate) dock_hover: Option<usize>,
    pub(crate) dock_last: Option<dock::DockSync>,
    /// Settings revision and whether a snapshot was present when the current dock layout was
    /// built; an unchanged key plus no changed domain lets an idle turn skip the whole rebuild.
    pub(crate) dock_settings_key: Option<(u64, bool)>,
    /// Trash folder has items, as last read on a dock rebuild or reveal.
    pub(crate) dock_trash_full: bool,
    /// Pending launch hop: the dock slot index and its bounce state.
    pub(crate) dock_bounce: Option<(usize, flamewm_shell_core::dock::LaunchBounce)>,
    /// Focus captured when a dock slot was pressed: `(slot, focused window before the click)`.
    /// The release decides minimise/restore from this, so a dock click cannot first focus the app
    /// and then see it as focused (and so a multi-window app minimises the exact pressed window).
    pub(crate) dock_press_focus: Option<(usize, Option<flamewm_api::WindowRef>)>,
    pub(crate) dock_drag: Option<dock::DockDrag>,
    pub(crate) dock_menu: Option<flamewm_ui_x11::SurfaceHandle>,
    pub(crate) dock_menu_slot: Option<usize>,
    pub(crate) dock_menu_items: Vec<flamewm_shell_core::dock::DockMenuAction>,
    /// Hover window preview popup surface, created on first use and hidden otherwise.
    pub(crate) dock_preview: Option<flamewm_ui_x11::SurfaceHandle>,
    /// Dock slot index whose window preview popup is currently shown.
    pub(crate) dock_preview_entry: Option<usize>,
    /// Window references shown by the open preview cards, in card order.
    pub(crate) dock_preview_windows: Vec<flamewm_api::WindowRef>,
    pub(crate) settings_projection_pending: bool,
    /// A real settings snapshot changed the accent/theme the task slots render with, so the
    /// next settings projection must reproject every slot. A domain-only refresh reuses the
    /// slots it just projected and only needs the style pass.
    pub(crate) settings_full_reprojection: bool,
    /// A verbatim duplicate of the applied snapshot already triggered its one
    /// reprojection; further identical rebroadcasts are no-ops until a differing
    /// snapshot is applied.
    pub(crate) settings_duplicate_reprojected: std::cell::Cell<bool>,
    pub(crate) icon_loader: Option<IconLoader>,
    /// Earliest instant the next `IconLoader::spawn` attempt may run after a failed spawn.
    pub(crate) icon_loader_retry_at: Option<Instant>,
    pub(crate) task_icon_caches:
        std::collections::HashMap<flamewm_ui_x11::SurfaceHandle, async_projection::TaskIconCache>,
    pub(crate) loader_root: std::path::PathBuf,
    pub(crate) start_view: StartViewNote,
    /// Flyout projection/mapping identity: a stale mapped flyout is unmapped before the next
    /// projection and only a projection matching the live Start state may be presented.
    pub(crate) start_flyout_note: StartFlyoutNote,
    pub(crate) quick_control: flamewm_shell::quick_controls::QuickControlSupervisor,
    pub(crate) popup_session: flamewm_shell_core::popup_session::PopupSession,
    job_view_provider: Option<flamewm_integrations_linux::job_view::KioJobViewProvider>,
    launcher_entry_provider:
        Option<flamewm_integrations_linux::launcher_entry::LauncherEntryProvider>,
    task_progress: Vec<flamewm_api::panels::TaskProgressEntry>,
    task_progress_pending: bool,
    /// Shell-side record that the audio popup was last opened and not yet
    /// closed by the shell. Drives the tray-volume toggle decision.
    pub(crate) quick_audio_open: bool,
    /// Kind of the quick-control popup currently open, if any.
    pub(crate) quick_kind_open: Option<flamewm_shell::quick_controls::QuickControlKind>,
    /// Retry deadline for a quick-control CLOSE2 the helper pipe refused. The lease stays held
    /// until the close lands, and nothing else sends it, so this timer is the only retry.
    pub(crate) quick_close_retry_at: Option<std::time::Instant>,
    /// Unmute gate for wheel ticks on a muted default sink (the slider's one-per-second rule).
    pub(crate) wheel_unmute_sent: Option<(String, Instant)>,
    /// Sole owner of taskbar popup transition state: the dismiss latch and repeat-press decisions.
    pub(crate) popup_machine: flamewm_shell::taskbar::popup_machine::PopupMachine,
    /// One-shot: task-slot icons re-requested once the loader exists.
    pub(crate) task_icon_prime_armed: bool,
    /// Game mode: a focused fullscreen window suspends weather, usage and seconds-clock work.
    pub(crate) game_mode: flamewm_shell::game_mode::GameMode,
    /// `StatusNotifier` tray host; `None` when another watcher owns the bus name.
    pub(crate) tray: Option<std::rc::Rc<std::cell::RefCell<flamewm_shell::tray_host::TrayHost>>>,
    /// Last `_NET_WM_ICON_GEOMETRY` written per task client window. Per shell
    /// run: a restart starts empty.
    pub(crate) icon_geometry: IconGeometryTracker,
    /// Volume OSD: one retained overlay, driven by the audio snapshot.
    pub(crate) osd: flamewm_shell::osd::OsdController,
    /// True once the OSD controller has observed its first level baseline; idle turns then
    /// skip the sink/brightness reads until a system change or the hide deadline.
    pub(crate) osd_primed: bool,
    pub(crate) switcher: flamewm_shell::switcher::SwitcherController,
    /// Weather scheduler: the only owner of weather fetches. Pushes its feed to the popup host.
    pub(crate) weather: flamewm_shell::weather_host::WeatherHost,
    /// Set when the tray or the popup host must receive the current weather feed.
    pub(crate) weather_feed_pending: bool,
    /// Deadline for the next attempt at a refused feed. Set by a `WouldBlock` refusal, cleared when
    /// the feed sends; `publish_wake` reads it rather than recomputing it.
    pub(crate) weather_feed_retry_at: Option<std::time::Instant>,
    /// Consecutive refusals of the feed; sets the retry spacing and clears on a sent feed.
    pub(crate) weather_feed_refusals: u8,
    /// Bounded retry for a tray projection that keeps failing (see `weather::WeatherTrayRetry`).
    pub(crate) weather_tray_retry: weather::WeatherTrayRetry,
    /// AI usage scheduler: fetches enabled providers on a timer and feeds the card.
    pub(crate) usage: flamewm_shell::usage_host::UsageHost,
    /// Token of the widget probe only; fetch workers get their own tokens from `usage`.
    usage_cancellation: Option<flamewm_shell::usage_host::UsageCancellation>,
    usage_close_pending: bool,
    /// When the open usage card was last projected; drives the one-minute countdown refresh.
    pub(crate) usage_projected_at: Option<std::time::Instant>,
    /// Last credentials probe for the tray widget (`app::usage::probe_usage_widget`).
    pub(crate) usage_probed_at: Option<std::time::Instant>,
    /// Widget probe running on a worker (`app::usage::probe_usage_widget`); its visibility is applied on arrival.
    pub(crate) usage_probe_inflight: Option<std::sync::mpsc::Receiver<bool>>,
    /// Settings revision and whether a snapshot was present when the usage providers were last
    /// configured; only a settings snapshot can change them, so idle turns skip the rebuild.
    pub(crate) usage_settings_key: Option<(u64, bool)>,
    /// Focused transport stop of the open media card (`None` when unfocused); cleared when it closes.
    pub(crate) media_focus: Option<usize>,
    /// Automatic location lookup cadence (opt-in via `autoLocationEnabled`).
    pub(crate) auto_lookup: flamewm_shell::weather_auto::AutoLookup,
    /// Settings revision and whether a snapshot was present when `autoLocationEnabled` was last
    /// read; while the cached flag is off an idle turn does no lookup work at all.
    pub(crate) auto_location_key: Option<(u64, bool)>,
    pub(crate) auto_location_enabled: bool,
    /// Completion wake shared by the weather and IP-lookup workers; the reactor watches its reader.
    pub(crate) result_wake: flamewm_shell::weather_host::ResultWake,
    /// The reactor's single shared wake slot; the tick publishes the earliest pending deadline.
    pub(crate) wake: Option<flamewm_reactor::WakeDeadline>,
    /// Zone this process applied from the automatic time zone; `None` means the system zone.
    pub(crate) auto_time_zone_applied: Option<String>,
    /// Set when the process zone changed; the clock and date are re-projected on the next turn.
    pub(crate) time_zone_changed: bool,
    /// Second clock projection after a zone change: chrono may still serve the old zone
    /// for up to a second, so the first projection can be stale.
    pub(crate) zone_settle_at: Option<std::time::Instant>,
    /// Set when the icon theme changed: open Start re-projects, and the next
    /// Start open re-requests its icons under the new theme.
    pub(crate) start_icons_stale: bool,
    pointer_position: Option<(i32, i32)>,
}

impl ShellLoop {
    pub(crate) fn new(
        shell: ShellRuntime,
        surfaces: ShellSurfaces,
        start_model: flamewm_shell_core::StartModel,
        dispatcher: Option<std::sync::Arc<flamewm_control_dbus::MutationDispatcher>>,
        loader_root: std::path::PathBuf,
        quick_program: String,
    ) -> Result<Self, String> {
        // A missing wake pipe is a startup failure, not a panic: report it to the caller.
        let result_wake = flamewm_shell::weather_host::ResultWake::new()
            .map_err(|error| format!("create result wake pair: {error}"))?;
        let quick_control =
            flamewm_shell::quick_controls::QuickControlSupervisor::new(quick_program);
        Ok(Self {
            shell,
            surfaces,
            start_model,
            dispatcher,
            start_category: StartCategory::All,
            start_query: String::new(),
            start_show_all_programs_button: false,
            start_in_all_programs: false,
            start_show_search_box: false,
            start_confirm_session_actions: true,
            start_selection: flamewm_shell_core::selection::ListSelection::default(),
            start_highlight: None,
            start_highlight_in_rail: false,
            start_session_highlight: None,
            start_session_painted: None,
            painted_start_category: None,
            start_scroll: 0,
            desktop_hidden: Vec::new(),
            launcher: Default::default(),
            launcher_press_generation: None,
            clipboard: Default::default(),
            task_drag: None,
            drag_hover: Default::default(),
            drag_hover_output: None,
            drag_hover_surface: None,
            drag_hover_at: None,
            task_press_target: None,
            task_insert_marker: None,
            task_drag_slot_count: None,
            start_drag: None,
            shortcut_results: std::sync::mpsc::channel(),
            start_open: false,
            start_error: None,
            active_start_launch: None,
            quick_audio_open: false,
            quick_kind_open: None,
            quick_close_retry_at: None,
            popup_machine: Default::default(),
            context_menu: None,
            overflow_row: None,
            popup_workspace: None,
            network_secret: flamewm_shell::quick_controls::host::NetworkSecret::default(),
            network_secret_request_id: None,
            polkit_dialog: Default::default(),
            polkit_agent: None,
            polkit_reactor: None,
            bluetooth_dialog: Default::default(),
            bluetooth_agent: None,
            date_tracker: ClockDateTracker::new(projection::local_date()),
            pager_cells_published: false,
            clock_next_at: None,
            clock_settings_key: None,
            clock_projected_sec: None,
            clock_text_cache: flamewm_shell::effect_deps::TextCache::default(),
            effect_generation: 0,
            popup_backdrop_percents: None,
            audio_tab: AudioTab::default(),
            audio_settings: AudioSettings::default(),
            cursor_theme: flamewm_shell::cursor_theme::CursorThemeSync::default(),
            network_query: NetworkQuery::default(),
            settings_revision: 0,
            settings_cache: None,
            dock_surface: None,
            dock_stage: dock::DockStage::default(),
            taskbar_tip: taskbar_tip::TaskbarTipStage::default(),
            dock_entries: Vec::new(),
            dock_hidden_pins: Vec::new(),
            dock_hover: None,
            dock_last: None,
            dock_settings_key: None,
            dock_trash_full: false,
            dock_bounce: None,
            dock_press_focus: None,
            dock_drag: None,
            dock_menu: None,
            dock_menu_slot: None,
            dock_menu_items: Vec::new(),
            dock_preview: None,
            dock_preview_entry: None,
            dock_preview_windows: Vec::new(),
            settings_projection_pending: false,
            settings_full_reprojection: false,
            settings_duplicate_reprojected: std::cell::Cell::new(false),
            icon_loader: None,
            icon_loader_retry_at: None,
            task_icon_caches: Default::default(),
            loader_root,
            start_view: StartViewNote::default(),
            start_flyout_note: StartFlyoutNote::default(),
            quick_control,
            popup_session: flamewm_shell_core::popup_session::PopupSession::default(),
            job_view_provider: None,
            launcher_entry_provider: None,
            task_progress: Vec::new(),
            task_progress_pending: false,
            task_icon_prime_armed: true,
            wheel_unmute_sent: None,
            game_mode: flamewm_shell::game_mode::GameMode::default(),
            tray: None,
            icon_geometry: IconGeometryTracker::default(),
            osd: flamewm_shell::osd::OsdController::default(),
            osd_primed: false,
            switcher: flamewm_shell::switcher::SwitcherController::default(),
            weather: flamewm_shell::weather_host::WeatherHost::new(),
            weather_feed_pending: true,
            weather_feed_retry_at: None,
            weather_feed_refusals: 0,
            weather_tray_retry: weather::WeatherTrayRetry::default(),
            usage: flamewm_shell::usage_host::UsageHost::default(),
            usage_cancellation: None,
            usage_close_pending: false,
            usage_projected_at: None,
            usage_probed_at: None,
            usage_probe_inflight: None,
            usage_settings_key: None,
            media_focus: None,
            auto_lookup: flamewm_shell::weather_auto::AutoLookup::default(),
            auto_location_key: None,
            auto_location_enabled: false,
            result_wake,
            wake: None,
            auto_time_zone_applied: None,
            time_zone_changed: false,
            zone_settle_at: None,
            start_icons_stale: false,
            pointer_position: None,
        })
    }

    /// One shared root-content generation for every backdrop consumer. The flag is
    /// consumed at most once per real change; later consumers in the same turn see
    /// the same generation and skip their blur work.
    pub(super) fn take_effect_generation(&mut self, runtime: &mut SurfaceRuntime) -> u64 {
        if runtime.take_root_changed() {
            self.effect_generation = self.effect_generation.wrapping_add(1);
        }
        self.effect_generation
    }

    /// Installs popup backdrop percents only when they actually changed. Native
    /// `set_popup_backdrop` is an unconditional assignment, so a hover or a
    /// settings pass with the same material used to touch every popup surface.
    pub(super) fn set_popup_backdrop_cached(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: flamewm_ui_x11::SurfaceHandle,
        percents: (u8, u8),
    ) -> Result<(), UiBackendError> {
        if self.popup_backdrop_percents == Some((surface, percents)) {
            return Ok(());
        }
        runtime.set_popup_backdrop(surface, Some(percents))?;
        self.popup_backdrop_percents = Some((surface, percents));
        Ok(())
    }
}
