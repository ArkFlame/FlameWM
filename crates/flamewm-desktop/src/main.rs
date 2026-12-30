use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flamewm_api::applications::ApplicationLaunchOptions;
use flamewm_api::settings::{SettingValue, SettingsChange, SettingsSnapshot, SettingsTransaction};
use flamewm_api::workspace::WorkspaceSnapshot;
use flamewm_api::{OutputId, Point, Rect};
use flamewm_applications::DesktopEntry;
use flamewm_control_core::{ControlRequest, ControlResponse};
use flamewm_control_dbus::{ControlClient, ControlSignalClient, MutationDispatcher};
use flamewm_conversion_core::conversion::{
    active_conversions, cancel_conversions, convert_file, offered_formats, offered_tools, run_tool,
};
use flamewm_dbus_reactor::BusKind;
use flamewm_desktop_core::device_space::device_scale_changed;
use flamewm_desktop_core::file_actions::{
    CommandIntent, EntryMenuAction, LauncherOpen, create_new_folder, entry_context_menu,
    launcher_open_kind, open_terminal, rename_entry_no_replace, shortcut_destination,
    terminal_program, validate_rename_name,
};
use flamewm_desktop_core::layout::{
    Cell, DragItem, GridConfig, drag_cell_delta, group_drag_transaction, threshold_passed,
};
use flamewm_desktop_core::model::{
    DesktopDirResolver, DesktopItemKind, DesktopModel, StoredPosition,
};
use flamewm_desktop_core::persistence::LayoutStore;
use flamewm_desktop_core::presentation::{
    BlankDesktopAction, blank_context_menu, blank_menu_parts, clamp_menu_anchor,
    confirm_menu_parts, context_menu_size, entry_menu_parts, sticky_menu_parts,
};
use flamewm_desktop_core::selection::{
    SelectionModel, blank_press_clears, blank_release_keeps_selection, double_click_opens,
    rubber_visible, secondary_keeps_group,
};
use flamewm_desktop_core::sticky_persistence;
use flamewm_desktop_core::trash::{Trash, TrashLocation, TrashScope};
use flamewm_desktop_core::watcher::{WatchBatch, WatchEvent, WatchEventKind, reduce};
use flamewm_integrations_linux::icons::IconKey;
use flamewm_profiler::{CounterPoint, MemoryGauge, ProfilePoint, report_window};
use flamewm_reactor::{FdAction, Reactor, WakeDeadline};
use flamewm_ui_x11::PointerButton;
use flamewm_ui_x11::{
    RawPress, RawPressWatch, RuntimeImage, UiActionEvent, UiActionPhase, UiColor,
    UiControllerEvent, UiDocumentAccess, UiKeyEvent, UiKeyPhase, UiWindowConfig, UiWindowRole,
    WindowGeometry, WindowGeometrySlot, decode_document, from_x, from_x_u, pointer_button_from_raw,
    root_geometry, run_with_controller_events_role_with_presses_and_reactor_geometry, to_x_u,
};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::low_level::pipe;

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
/// live in flamewm-shell/src/startup.rs; the two crates cannot share a helper.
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

macro_rules! cached {
    ($ty:ident, $name:expr) => {{
        static CELL: ::std::sync::OnceLock<$ty> = ::std::sync::OnceLock::new();
        CELL.get_or_init(|| $ty::new($name))
    }};
}

macro_rules! point_fn {
    ($name:ident, $ty:ident, $key:expr) => {
        pub(crate) fn $name() -> &'static $ty {
            cached!($ty, $key)
        }
    };
}

mod convert_wheel;
use convert_wheel::{WheelAction, WheelMode};
mod desktop_watch;
mod downloads;
mod drag;
mod drop_confirm;
mod drop_dialog;
mod icon_names;
mod icon_raster;
use flamewm_debug::log_limit;
mod output_layout;
mod projection;
mod rubber;
mod settings_values;
mod slots;
mod sticky;
#[path = "../ui_contract.rs"]
mod ui_contract;
mod wallpaper_fit;
#[allow(clippy::duplicate_mod)]
mod wallpaper_loader;
mod wallpaper_mean;
mod wallpaper_stamp;
mod widgets;
mod workspace_sync;

use drag::{commit_item_drag, hide_drag_ghost, sync_drag_ghost};
#[cfg(test)]
use output_layout::PROJECTED_CELLS_CALLS;
use output_layout::{
    ProjectedCellsCache, desktop_surface_rect, grid_for_output, live_output, pointer_on_output,
    projected_cells, resolve_output_layout, surface_after_root_resize,
};
#[cfg(test)]
use output_layout::{
    grids_for_outputs, normalize_outputs, output_at_in, pointer_point_for_grid,
    subtract_panel_strip,
};
use rubber::{
    RubberItem, apply_rubber_hits, drop_missing_selected, end_rubber_gesture, monitor_bounds,
    normalized_selection_rect, rubber_bounds, rubber_snapshot, set_selection_overlay,
    sync_selection_visuals, take_due_point,
};
#[cfg(test)]
use settings_values::{ACCENT_TOKEN_ALPHAS, accent_token_values};
use settings_values::{
    SHOW_DESKTOP_ICONS, accent_color, desktop_entry_scale, desktop_visual_settings_changed,
    icon_theme_changed, project_accent_tokens, resolved_icon_theme, setting_bool, setting_text,
    wallpaper_settings_changed,
};
use slots::{SlotInputs, apply_pending_icon_results, apply_ready_icons, project_slots};

mod profiling;
use profiling::*;
/// The log line for a failed settings-bus read, or None when the read succeeded.
fn settings_sync_failure_line(result: &flamewm_api::FlameResult<usize>) -> Option<String> {
    result.as_ref().err().map(|error| {
        format!(
            "desktop: settings sync read failed: {}; settings stop following the session",
            error.message
        )
    })
}

fn report_action_failure(context: &str, error: String) {
    action_failure_counter().increment();
    flamewm_api::diag_eprintln!("desktop: {context} failed: {error}; keeping event loop alive");
}

mod refresh;
use refresh::*;
mod state;
use state::*;
pub fn main() -> Result<(), String> {
    // Before any thread starts: one malloc arena for the whole process (see the helper docs).
    flamewm_ui_x11::return_large_frees_to_system();
    flamewm_profiler::init_process("flamewm-desktop");
    flamewm_debug::init_process("desktop");
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?);
    // Repairs owner-blocked folders the user owns and names the entries another account owns (a root-run
    // first launch), so the log says what to fix instead of the session failing silently later.
    let tree = flamewm_api::user_dirs::check_user_trees(
        &flamewm_api::user_dirs::flamewm_user_roots(),
        3,
        4096,
    );
    for (path, owner) in &tree.foreign {
        flamewm_api::diag_eprintln!(
            "flamewm-desktop: {}",
            flamewm_api::user_dirs::foreign_message(path, *owner)
        );
    }
    let user_dirs = files::read_user_dirs(&home.join(".config/user-dirs.dirs"));
    let directory = DesktopDirResolver::resolve(&home, user_dirs.as_deref());
    fs::create_dir_all(&directory)
        .map_err(|error| format!("create desktop directory {}: {error}", directory.display()))?;

    let (root_width, root_height) = root_pixels()?;
    let surface = desktop_surface_rect(root_width, root_height);
    let startup_client = startup_control_client();
    let settings = query_settings_on(&startup_client);
    let entry_scale_percent = desktop_entry_scale(&settings);
    let (output_geometries, output_grids, default_output) =
        resolve_output_layout(surface, entry_scale_percent);
    let grid = output_grids
        .get(&default_output)
        .copied()
        .unwrap_or_else(|| GridConfig::compute_with_entry_scale(surface, 100, entry_scale_percent));
    let mut wallpaper_loader = wallpaper_loader::WallpaperLoader::new(
        surface.width as u32,
        surface.height as u32,
        flamewm_api::paths::workspace_packaged_root(),
    )?;
    request_wallpaper(
        &mut wallpaper_loader,
        &settings,
        &monitor_rects(&output_geometries),
    )
    .map_err(|_| "wallpaper loader closed during startup".to_owned())?;
    let mut model = DesktopModel::default();
    {
        let _span = scan_point().start();
        model
            .rescan_with_grids(&directory, &default_output, &output_grids, grid)
            .map_err(|error| format!("{error:?}"))?;
    }
    let layout_path = state_path("desktop-layout.state")?;
    // A corrupt layout or sticky file is quarantined, not fatal: the desktop starts with the
    // default placement / empty notes, exactly like the widget store below.
    let positions = flamewm_api::safe_config::load_or_default(
        &layout_path,
        LayoutStore::parse,
        "icons start at their default grid cells",
    );
    if !positions.is_empty() {
        for (path, position) in positions {
            model.set_position(path, position);
        }
        model
            .rescan_with_grids(&directory, &default_output, &output_grids, grid)
            .map_err(|error| format!("{error:?}"))?;
    }
    let sticky_path = sticky_persistence::state_path().map_err(|error| format!("{error:?}"))?;
    let sticky = flamewm_api::safe_config::load_or_default(
        &sticky_path,
        sticky_persistence::parse,
        "sticky notes start empty",
    );
    let widget_path =
        flamewm_widgets_core::widgets::state_path().map_err(|error| format!("{error:?}"))?;
    // A fresh profile starts with an empty desktop: widgets are opt-in through Add Widgets.
    let widget_store = flamewm_widgets_core::widgets::load(&widget_path).unwrap_or_else(|error| {
        flamewm_api::diag_eprintln!("desktop: widget state unreadable, starting empty: {error:?}");
        flamewm_widgets_core::widgets::WidgetStore::default()
    });
    let dirty = Arc::new(AtomicBool::new(false));
    let changed = Arc::new(ChangedPaths::default());
    let icons_pending = Arc::new(AtomicBool::new(false));
    let downloads_dir = flamewm_downloads_core::downloads_dir(&home, user_dirs.as_deref());
    let mut downloads = downloads::Organizer::new(
        downloads_dir,
        state_path("flamewm-downloads-organizer.state")?,
    )
    .map_err(|error| format!("init downloads organizer: {error}"))?;
    downloads.set_enabled(setting_bool(&settings, "organizeDownloads", false));
    model.set_hidden(!setting_bool(&settings, SHOW_DESKTOP_ICONS, true));
    let inotify = inotify::Inotify::init().map_err(|error| format!("init inotify: {error}"))?;
    let desktop_wd = inotify
        .watches()
        .add(&directory, desktop_watch::watch_mask())
        .map_err(|error| format!("watch desktop directory: {error}"))?;
    let desktop_watch_state: desktop_watch::SharedWatch =
        std::rc::Rc::new(std::cell::RefCell::new(desktop_watch::DesktopWatch::new(
            inotify.watches(),
            directory.clone(),
            desktop_wd,
        )));
    let workspace = query_workspaces_on(&startup_client);
    let weather = query_weather_feed_on(&startup_client);
    let game_mode = query_game_mode_on(&startup_client, &settings);
    drop(startup_client);
    let drop_destination = directory.clone();
    let state_cell = std::rc::Rc::new(std::cell::RefCell::new({
        let mut state = DesktopState {
            directory,
            model,
            grid,
            output_grids,
            entry_scale_percent,
            output_geometries,
            surface,
            pointer_output: default_output.clone(),
            default_output,
            icons: projection::ParallelIconService::spawn(
                flamewm_api::paths::workspace_packaged_root(),
            ),
            icon_slots: vec![None; SLOT_COUNT],
            slot_inputs: vec![None; SLOT_COUNT],
            projected_cache: None,
            slots_primed: false,
            layout_path,
            sticky: sticky::StickyState::new(
                sticky,
                sticky_path,
                setting_bool(&settings, "stickyNotesEnabled", true),
            ),
            widgets: widgets::WidgetState::new(widget_store, widget_path),
            selection: SelectionModel::default(),
            selection_visuals: None,
            selection_start: None,
            rubber_pending: None,
            selection_output: None,
            rubber_items: Vec::new(),
            rubber_layout_key: None,
            selection_overlay: None,
            marquee: Default::default(),
            item_drag: None,
            drag_pending: None,
            launchers: BTreeMap::new(),
            launcher_jobs: LauncherJobs::new()?,
            launcher_pending: BTreeMap::new(),
            launcher_generation: 0,
            launcher_link_recheck: None,
            deferred_opens: std::collections::VecDeque::new(),
            menu: None,
            menu_rects: Vec::new(),
            layout_device_scale: flamewm_ui_x11::device_scale(),
            menu_popup: Some(menu_popup::MenuPopup::new()?),
            wheel_hover: None,
            wheel_highlight: None,
            wheel_mode: WheelMode::default(),
            pending_delete: None,
            pending_open_batch: None,
            last_click: None,
            dirty: Arc::clone(&dirty),
            changed: Arc::clone(&changed),
            icons_pending: Arc::clone(&icons_pending),
            rename: None,
            drag_ghost: None,
            rename_hidden_written: false,
            drag_ghost_hidden_written: false,
            conversion_preview: None,
            workspace: workspace_sync::WorkspaceAuthority::new(workspace),
            workspace_visual_dirty: false,
            workspace_present_pending: false,
            workspace_present_span: None,
            settings,
            settings_visual_dirty: false,
            weather,
            weather_visual_dirty: true,
            downloads,
            trash: TrashJobs::new()?,
            drop_dialog: drop_dialog::DropDialog::new(
                drop_destination,
                home.clone(),
                Some(drop_dialog::DropWindow::new()?),
            ),
            drop_jobs: drop_dialog::DropJobs::new()?,
            applied_cursor_theme: None,
            cursor_theme_failure: None,
            icon_theme: String::new(),
            icon_theme_pending: false,
            wallpaper_loader,
            mutations: None,
            wallpaper_mean_generation: None,
            published_wallpaper_mean: None,
            listing_projection_stale: false,
        };
        // Seed the shell game-mode fact so widgets start suspended when a fullscreen game already
        // has focus; the suspend edge runs on the first turn.
        let seeded = GameFacts {
            scheduler: None,
            window_scan: game_mode,
        };
        let suspends = game_mode_suspends(&state.settings, seeded);
        widgets::set_game_mode_flag(&mut state, suspends);
        refresh_launchers(&mut state);
        update_gauges(&state);
        state
    }));

    let document = initial_document(&state_cell)?;
    let mut reactor = Reactor::new().map_err(|error| format!("create reactor: {error}"))?;
    if flamewm_profiler::enabled() {
        reactor
            .register_timer(
                Duration::from_secs(flamewm_profiler::profile_interval_secs()),
                true,
                || {
                    let report = report_window();
                    if !report.is_empty() {
                        flamewm_api::diag_eprintln!("{report}");
                    }
                },
            )
            .map_err(|error| format!("register profiler timer: {error}"))?;
    }
    reactor
        .register_timer(
            STARTUP_HEAP_TRIM_DELAY,
            false,
            flamewm_ui_x11::release_free_heap,
        )
        .map_err(|error| format!("register startup heap trim: {error}"))?;
    sticky::attach_persist_wake(&mut state_cell.borrow_mut().sticky, &mut reactor);
    // Shared handle: the flush turn clamps this slot while the widget pass is paced by a live drag.
    let widgets_wake = reactor.owned_wake_deadline();
    {
        let mut state = state_cell.borrow_mut();
        state.widgets.attach_wake(widgets_wake.clone());
        let metrics = widgets::widget_metrics(&state);
        state.widgets.store.layout_grid(metrics);
        sticky::clamp_notes_to_work_area(&mut state);
    }
    register_media_widget(&mut reactor, &state_cell);
    let panels_dirty = std::rc::Rc::new(std::cell::Cell::new(false));
    let panel_gate = std::rc::Rc::new(std::cell::RefCell::new(
        output_layout::PanelLayoutGate::default(),
    ));
    let game_facts = std::rc::Rc::new(std::cell::Cell::new(GameFacts {
        scheduler: None,
        window_scan: game_mode,
    }));
    register_workspace_signals(
        &mut reactor,
        &state_cell,
        &panels_dirty,
        &panel_gate,
        &game_facts,
    );
    let workspace_mutations = match MutationDispatcher::start(BusKind::Session, 16) {
        Ok(dispatcher) => Some(dispatcher),
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "desktop: degraded workspace mutation dispatcher: {}",
                error.message
            );
            None
        }
    };
    state_cell
        .borrow_mut()
        .mutations
        .clone_from(&workspace_mutations);
    if let Some(dispatcher) = workspace_mutations.as_ref() {
        let dispatcher = Arc::clone(dispatcher);
        let wake_reader = clone_wake_reader(dispatcher.wake_fd());
        let mean_state = std::rc::Rc::clone(&state_cell);
        let registration = reactor.register_raw_fd_with_action(
            dispatcher.wake_fd(),
            calloop::Interest::READ,
            move |_, _| {
                // Byte-per-result accounting: one wake byte per queued result is the
                // steady state, but a leftover byte (an interrupted drain, a shutdown
                // remnant) can outlive its result and keep this level-triggered fd
                // readable forever. Read one byte only after the result queue drained
                // empty, and drain again after every byte, so a result pushed in
                // between is still consumed here instead of losing its wake.
                let mut slack = WAKE_DRAIN_SLACK;
                loop {
                    let Some(result) = dispatcher.try_recv_result() else {
                        if slack == 0 {
                            break;
                        }
                        match read_wake_byte(wake_reader.as_ref()) {
                            WakeByte::Byte => slack -= 1,
                            WakeByte::Empty | WakeByte::Closed => break,
                        }
                        continue;
                    };
                    {
                        let mut state = mean_state.borrow_mut();
                        let state = &mut *state;
                        note_wallpaper_mean_result(
                            &mut state.published_wallpaper_mean,
                            &mut state.wallpaper_mean_generation,
                            &result.outcome,
                        );
                    }
                    if let Err(error) = result.outcome {
                        flamewm_api::diag_eprintln!(
                            "desktop: workspace mutation failed: {}",
                            error.message,
                        );
                    }
                }
                FdAction::Continue
            },
        );
        warn_degraded("workspace mutation", registration);
    }
    register_inotify(&mut reactor, inotify, desktop_watch_state, dirty, changed)?;
    let downloads_wake = register_downloads(&mut reactor, &state_cell)?;
    register_icon_and_wallpaper_wakes(&mut reactor, &state_cell, &icons_pending);
    register_menu_popup_wake(&mut reactor, &state_cell);
    register_trash_wake(&mut reactor, &state_cell);
    register_launcher_wake(&mut reactor, &state_cell);
    register_drop_dialog_wakes(&mut reactor, &state_cell);
    // Deferred rubber tile step: the flush turn arms this slot with `MarqueeLink::next_wake`, so the
    // loop wakes exactly when the deferred step is due.
    let marquee_wake = reactor.owned_wake_deadline();
    // Symlinked launchers: the flush turn arms this slot with `LINKED_LAUNCHER_RECHECK`, so an idle
    // desktop wakes for the recheck only while a linked launcher is cached.
    let launcher_link_wake = reactor.owned_wake_deadline();
    let geometry_slot = WindowGeometrySlot::default();
    let geometry_flush = std::rc::Rc::clone(&geometry_slot);
    // Armed while a menu or the delete confirm is open: root presses reach the close path.
    let press_watch = RawPressWatch::default();
    // Logout and supervisor stops arrive as SIGTERM. The handler ends the loop through its close
    // path, so the exit flush after it runs; the default disposition would end the process first.
    let shutdown_requested = std::rc::Rc::new(std::cell::Cell::new(false));
    if let Err(error) = register_shutdown_signals(&mut reactor, &shutdown_requested) {
        flamewm_api::diag_eprintln!("desktop: shutdown signal handling unavailable: {error}");
    }
    let run_result = run_with_controller_events_role_with_presses_and_reactor_geometry(
        document,
        UiWindowConfig {
            width: from_x_u(surface.width as u32),
            height: from_x_u(surface.height as u32),
            x: from_x(surface.x),
            y: from_x(surface.y),
            title: "FlameWM Desktop".to_owned(),
            identity: None,
        },
        UiWindowRole::Desktop,
        &mut reactor,
        std::rc::Rc::clone(&geometry_slot),
        std::rc::Rc::clone(&press_watch),
        {
            let press_cell = std::rc::Rc::clone(&state_cell);
            move |press: &RawPress, document| {
                let mut guard = press_cell.borrow_mut();
                let state = &mut *guard;
                if let Err(error) = drop_dialog::on_outside_press(state, press.x, press.y) {
                    flamewm_api::diag_eprintln!(
                        "desktop: drop dialog dismiss failed (continuing): {error}"
                    );
                }
                let closed = close_menus_on_outside_press(
                    press,
                    document,
                    &mut state.menu_rects,
                    &mut state.menu,
                    &mut state.pending_delete,
                    &mut state.menu_popup,
                );
                // An outside press that closed the confirm also dismisses a held multi-open batch.
                if state.menu_rects.is_empty() {
                    state.pending_open_batch = None;
                }
                closed
            }
        },
        {
            let event_cell = std::rc::Rc::clone(&state_cell);
            let event_watch = std::rc::Rc::clone(&press_watch);
            let mutation_dispatcher = workspace_mutations.clone();
            let marquee_wake = marquee_wake.clone();
            move |event, document| {
                let state_cell = &event_cell;
                let mut state = state_cell.borrow_mut();
                // Pointer hover arrives at input rate and every handler ignores it except the
                // convert-wheel sector, which dedupes itself. A full refresh per motion event is
                // pure cost, so hover skips it. Motion actions (selection rubber, item and widget
                // drags) only stage pending state for the flush turn, and external XDND drag
                // events only stage a drop, so they skip the pre-refresh too. Resize and
                // visibility do not read the model and the flush pass refreshes later in the same
                // turn, so they skip the pre-refresh instead of projecting twice. A fully
                // obscured desktop defers every projection until the uncover flush.
                let transient = matches!(
                    event,
                    UiControllerEvent::Action(action)
                        if matches!(action.phase, UiActionPhase::Hover | UiActionPhase::Motion)
                );
                let handled_by_flush = matches!(
                    event,
                    UiControllerEvent::Resized { .. }
                        | UiControllerEvent::Visibility { .. }
                        | UiControllerEvent::Drag(_)
                );
                if !transient
                    && !handled_by_flush
                    && !widgets::is_obscured(&state)
                    && let Err(error) = refresh_all(document, &mut state)
                {
                    flamewm_api::diag_eprintln!("desktop: refresh failed (continuing): {error}");
                }
                let result = match event {
                    UiControllerEvent::Action(action) => {
                        handle_event(action, document, &mut state, mutation_dispatcher.as_ref())
                    }
                    UiControllerEvent::Key(key) => handle_desktop_key(key, document, &mut state),
                    UiControllerEvent::Resized { .. } => Ok(()),
                    UiControllerEvent::Drag(drag) => handle_desktop_drag(drag, &mut state),
                    UiControllerEvent::FocusLost | UiControllerEvent::FocusGained => Ok(()),
                    UiControllerEvent::Visibility { obscured } => {
                        if *obscured {
                            state.downloads.suspend_wake();
                            marquee_wake.set(None);
                        } else {
                            state.downloads.resume_wake();
                        }
                        widgets::set_covered(document, &mut state, *obscured)
                    }
                };
                event_watch.set(menus_open(&state.menu_rects));
                // A failed handler must not tear down the loop: the desktop would stop answering clicks.
                if let Err(error) = result {
                    flamewm_api::diag_eprintln!(
                        "desktop: event handler failed (continuing): {error}"
                    );
                }
                Ok(())
            }
        },
        {
            let flush_cell = std::rc::Rc::clone(&state_cell);
            let widgets_wake = widgets_wake.clone();
            let downloads_wake = downloads_wake.clone();
            let background_pace = std::rc::Rc::new(std::cell::Cell::new(None::<Instant>));
            let marquee_wake = marquee_wake.clone();
            let launcher_link_wake = launcher_link_wake.clone();
            let panels_flag = std::rc::Rc::clone(&panels_dirty);
            let reactor_watch = std::rc::Rc::clone(&press_watch);
            let popup_dispatcher = workspace_mutations.clone();
            let shutdown_flag = std::rc::Rc::clone(&shutdown_requested);
            let mut readiness_reported = false;
            move |document| {
                if shutdown_flag.get() {
                    // Returns the window loop through its close path; the exit flush runs after it.
                    document.request_close();
                    return Ok(());
                }
                if !readiness_reported {
                    readiness_reported = true;
                    if let Err(error) = flamewm_session_core::component_reload::report_ready() {
                        flamewm_api::diag_eprintln!("desktop: component readiness: {error}");
                    }
                }
                // A scale-only change of _FLAMEWM_DEVICE_SCALE moves every output rect without a
                // display signal, so compare the live scale with the one the layout used.
                let device_now = flamewm_ui_x11::device_scale();
                let scale_changed =
                    device_scale_changed(flush_cell.borrow().layout_device_scale, device_now);
                if !widgets::is_obscured(&flush_cell.borrow())
                    && (panels_flag.replace(false) || scale_changed)
                {
                    let mut state = flush_cell.borrow_mut();
                    state.layout_device_scale = device_now;
                    // A RandR change arrives as a coalesced display/panel signal on the reactor.
                    // Read the live root extent once per burst instead of polling: a stale root
                    // leaves the window, wallpaper canvas and grid at the old size.
                    let (root_width, root_height) = root_pixels().unwrap_or_else(|error| {
                        flamewm_api::diag_eprintln!(
                            "desktop: root size read failed: {error}; keeping {}x{}",
                            state.surface.width,
                            state.surface.height
                        );
                        (state.surface.width as u32, state.surface.height as u32)
                    });
                    let root_changed =
                        surface_after_root_resize(state.surface, root_width, root_height);
                    if let Some(next) = root_changed {
                        state.surface = next;
                        geometry_flush.set(Some(WindowGeometry {
                            x: from_x(next.x),
                            y: from_x(next.y),
                            width: from_x_u(next.width as u32),
                            height: from_x_u(next.height as u32),
                        }));
                        // The old canvas's composed raster is invalid now. Retarget the worker
                        // (dropping its memo) so the re-request below decodes once at the new
                        // extent instead of scaling the previous canvas.
                        state
                            .wallpaper_loader
                            .resize(next.width as u32, next.height as u32);
                    }
                    let (next_outputs, next_grids, next_default) =
                        resolve_output_layout(state.surface, state.entry_scale_percent);
                    if root_changed.is_some()
                        || next_outputs != state.output_geometries
                        || next_grids != state.output_grids
                        || next_default != state.default_output
                    {
                        state.output_geometries = next_outputs;
                        state.output_grids = next_grids;
                        state.default_output = next_default;
                        state.grid = grid_for_output(&state, &state.default_output);
                        let metrics = widgets::widget_metrics(&state);
                        state.widgets.store.layout_grid(metrics);
                        sticky::clamp_notes_to_work_area(&mut state);
                        let monitors = monitor_rects(&state.output_geometries);
                        let DesktopState {
                            wallpaper_loader,
                            settings,
                            ..
                        } = &mut *state;
                        if let Err(error) = request_wallpaper(wallpaper_loader, settings, &monitors)
                        {
                            flamewm_api::diag_eprintln!(
                                "desktop: wallpaper topology refresh failed: {error:?}"
                            );
                        }
                        if let Err(error) = rescan_desktop(&mut state) {
                            flamewm_api::diag_eprintln!(
                                "desktop: output layout refresh failed: {error}"
                            );
                        }
                        sync_document(document, &mut state)?;
                        state.settings_visual_dirty = true;
                    }
                }
                let state_cell = &flush_cell;
                let mut state = state_cell.borrow_mut();
                // Game mode arrives on the control signal, not as a UI event: fold it into the suspend
                // edge here. A no-op unless the combined coverage/game verdict changed.
                if let Err(error) = widgets::apply_suspend_sources(document, &mut state) {
                    flamewm_api::diag_eprintln!(
                        "desktop: widget suspend failed (continuing): {error}"
                    );
                }
                // Menu-popup actions arrive from their own connection; run them like window events.
                if let Some(popup) = state.menu_popup.as_mut()
                    && let Err(error) = popup.pump_if_live_due()
                {
                    flamewm_api::diag_eprintln!(
                        "desktop: live menu refresh failed (continuing): {error}"
                    );
                }
                let popup_actions = state
                    .menu_popup
                    .as_mut()
                    .map(menu_popup::MenuPopup::take_actions)
                    .unwrap_or_default();
                if !popup_actions.is_empty()
                    && let Err(error) = refresh_all(document, &mut state)
                {
                    flamewm_api::diag_eprintln!("desktop: refresh failed (continuing): {error}");
                }
                for action in &popup_actions {
                    if let Err(error) =
                        handle_event(action, document, &mut state, popup_dispatcher.as_ref())
                    {
                        flamewm_api::diag_eprintln!(
                            "desktop: menu popup action failed (continuing): {error}"
                        );
                    }
                }
                if let Err(error) = drop_dialog::poll(&mut state) {
                    flamewm_api::diag_eprintln!(
                        "desktop: drop dialog progress failed (continuing): {error}"
                    );
                }
                // Apply the gated tile/overlay step, then arm the loop wake for the deferred tile
                // step (None clears the slot). A motion inside the frame interval is applied on
                // the wake, so the last position always lands.
                if !widgets::is_obscured(&state) {
                    if state.rubber_pending.is_some()
                        && let Err(error) = apply_pending_rubber(document, &mut state)
                    {
                        flamewm_api::diag_eprintln!(
                            "desktop: rubber update failed (continuing): {error}"
                        );
                    }
                    let rubber_live =
                        state.rubber_pending.is_some() && state.selection_start.is_some();
                    marquee_wake.set(state.marquee.next_wake(rubber_live));
                    if let Err(error) = drag::apply_pending_motion(document, &mut state) {
                        flamewm_api::diag_eprintln!(
                            "desktop: drag ghost update failed (continuing): {error}"
                        );
                    }
                    if let Err(error) = sticky::apply_pending_gesture(document, &mut state) {
                        flamewm_api::diag_eprintln!(
                            "desktop: sticky gesture update failed (continuing): {error}"
                        );
                    }
                    if let Err(error) = widgets::apply_pending_drag(document, &mut state) {
                        flamewm_api::diag_eprintln!(
                            "desktop: widget drag update failed (continuing): {error}"
                        );
                    }
                }
                reactor_watch.set(menus_open(&state.menu_rects));
                // Live toggle: the setting snapshot is the authority; watch add/remove follows it.
                let obscured = widgets::is_obscured(&state);
                // Game mode suspends without a visibility event, so the Visibility handler never
                // clears these slots. A deadline left armed in the past makes every dispatch a
                // zero-wait spin, so the organizer and marquee slots follow the suspend verdict
                // each turn. The organizer's `armed` deadline is kept and restored on resume.
                if obscured {
                    state.downloads.suspend_wake();
                    marquee_wake.set(None);
                } else {
                    state.downloads.resume_wake();
                }
                if !obscured {
                    let organize_wanted = setting_bool(&state.settings, "organizeDownloads", false);
                    state.downloads.set_enabled(organize_wanted);
                }
                // Only an enabled organizer can act; its own early return also needs a clock read,
                // so the common disabled flush (the default) pays neither.
                // Pointer first: while a marquee drag is live, background work (downloads organizer,
                // widget refresh) runs at most once per POINTER_BUSY_SERVICE_FLOOR so the drag keeps
                // most cycles; skipped passes clamp their wake slots (see pointer_busy_service_due),
                // and the pass resumes on release at its own due time.
                let pointer_busy = state.selection_start.is_some();
                let background_due = !pointer_busy
                    || pointer_busy_service_due(
                        &background_pace,
                        &[&downloads_wake, &widgets_wake],
                    );
                if background_due && !obscured && state.downloads.is_enabled() {
                    state.downloads.tick(std::time::Instant::now());
                }
                if state.downloads.take_notice()
                    && let Err(error) = show_downloads_notice(document, &mut state)
                {
                    flamewm_api::diag_eprintln!("desktop: downloads notice failed: {error}");
                }
                // A symlinked launcher's target lives outside the folder, so no watch event names it.
                // Once the recheck is due, its name goes to this turn's refresh; the reactor wakes at
                // the deadline even when nothing else is pending.
                recheck_linked_launchers(&mut state, std::time::Instant::now());
                launcher_link_wake.set(state.launcher_link_recheck);
                if obscured {
                    // Fully covered: the compositor shows nothing, so defer every projection and
                    // keep the dirty flags armed for the uncover flush. Only completed icon
                    // results are applied, so the bounded result cache cannot back up while the
                    // desktop is covered.
                    if let Err(error) = apply_pending_icon_results(document, &mut state) {
                        flamewm_api::diag_eprintln!(
                            "desktop: icon apply failed (continuing): {error}"
                        );
                    }
                } else if let Err(error) = refresh_all(document, &mut state) {
                    flamewm_api::diag_eprintln!("desktop: refresh failed (continuing): {error}");
                }
                if background_due && let Err(error) = widgets::poll(document, &mut state) {
                    flamewm_api::diag_eprintln!("desktop: widget refresh failed: {error}");
                }
                let result = sticky::flush_persist_if_due(document, &mut state);
                match result {
                    Ok(()) => {
                        if state.workspace_present_pending {
                            state.workspace_present_pending = false;
                            // The projection applied this turn completes the present the workspace
                            // signal started. Ending the span here times the turn itself; leaving it
                            // for the next flush would add however long the desktop sat idle.
                            state.workspace_present_span = None;
                        }
                    }
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "desktop: sticky persist flush failed: {error}; retry stays armed"
                        );
                    }
                }
                Ok(())
            }
        },
    );
    // Layout saves are deferred to the background flusher, and statics are never dropped, so the
    // final layout is committed here. This runs even when the loop returned an error.
    sticky::flush_now(&mut state_cell.borrow_mut());
    // Queued sticky and widget saves land before exit. Bounded, so a hung disk cannot block it.
    flamewm_api::disk_io::wait_idle(std::time::Duration::from_secs(2));
    if let Err(error) = LayoutStore::flush_pending() {
        flamewm_api::diag_eprintln!("desktop: layout flush at exit failed: {error:?}");
    }
    run_result?;
    Ok(())
}

/// Desktop game-mode inputs: the WM's `ResourceStatusChanged` verdict (`None` while unavailable) and
/// the last focused-fullscreen window scan. Widgets suspend on `verdict`, which prefers the verdict.
#[derive(Clone, Copy, Debug)]
struct GameFacts {
    scheduler: Option<bool>,
    window_scan: bool,
}

impl GameFacts {
    fn verdict(self) -> bool {
        self.scheduler.unwrap_or(self.window_scan)
    }
}

/// A focused fullscreen window counts as game mode unless its app is in `gameModeExclusions`, the
/// same window fact the shell's game-mode scan uses.
fn is_game_window(
    settings: &SettingsSnapshot,
    window: &flamewm_api::window::WindowSnapshot,
) -> bool {
    window.focused
        && window.state == flamewm_api::window::WindowState::Fullscreen
        && !flamewm_api::settings::game_mode_excluded(settings, window.app_id.as_str())
}

/// What the desktop suspends widgets for: the verdict, gated by the Performance "Fullscreen game
/// mode" switch the shell applies to its own game-mode edge.
fn game_mode_suspends(settings: &SettingsSnapshot, facts: GameFacts) -> bool {
    setting_bool(settings, "fullscreenGameModeEnabled", true) && facts.verdict()
}

/// Startup read of the focused-fullscreen verdict that `WindowsSnapshotChanged` carries, so a game
/// already focused at launch suspends widgets without waiting for the next window change. An
/// unreachable shell leaves the flag clear, which is the previous default.
fn query_game_mode_on(client: &Result<ControlClient, String>, settings: &SettingsSnapshot) -> bool {
    const STARTUP_WINDOWS_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
    let Ok(client) = client else {
        return false;
    };
    match client.call_with_timeout(&ControlRequest::GetWindows, STARTUP_WINDOWS_TIMEOUT) {
        Ok(ControlResponse::Windows(windows)) => windows
            .iter()
            .any(|window| is_game_window(settings, window)),
        Ok(response) => {
            flamewm_api::diag_eprintln!(
                "desktop: startup GetWindows returned {response:?}; game mode clear"
            );
            false
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("desktop: startup GetWindows failed: {}", error.message);
            false
        }
    }
}

fn register_media_widget(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) {
    match flamewm_integrations_linux::MprisProvider::connect() {
        Ok(mut provider) => match provider.start() {
            Ok(()) => {
                let media_cell = std::rc::Rc::clone(state_cell);
                let live_cell = std::rc::Rc::clone(state_cell);
                // The provider lives in the desktop state, which the live closure reads on each
                // turn. A busy state keeps the current registration for that turn.
                let registration = reactor.register_bus_fd(
                    provider.watch().into(),
                    move || {
                        let state = live_cell.try_borrow().ok()?;
                        state.widgets.mpris.as_ref().map(|p| p.watch().into())
                    },
                    move |_, _| {
                        widgets::refresh_media(&mut media_cell.borrow_mut());
                        FdAction::Continue
                    },
                );
                warn_degraded("media widget", registration);
                let mut state = state_cell.borrow_mut();
                state.widgets.mpris = Some(provider);
                widgets::refresh_media(&mut state);
            }
            Err(error) => {
                flamewm_api::diag_eprintln!("desktop: media widget unavailable: {}", error.message)
            }
        },
        Err(error) => {
            flamewm_api::diag_eprintln!("desktop: media widget unavailable: {}", error.message)
        }
    }
}

/// Control signals the desktop reads. The bus queues every broadcast for each matching peer, so a
/// match-all rule charged the desktop for system and topology snapshots its handler never reads.
const DESKTOP_CONTROL_SIGNAL_RULES: &[(&str, &str)] = &[
    (
        flamewm_control_core::IFACE_SETTINGS,
        "SettingsSnapshotChanged",
    ),
    (
        flamewm_control_core::IFACE_WORKSPACES,
        "WorkspacesSnapshotChanged",
    ),
    (flamewm_control_core::IFACE_PANELS, "PanelsSnapshotChanged"),
    (flamewm_control_core::IFACE_PANELS, "PanelsChanged"),
    (
        flamewm_control_core::IFACE_DISPLAYS,
        "DisplaysSnapshotChanged",
    ),
    (
        flamewm_control_core::IFACE_DISPLAYS,
        "DisplayTransactionChanged",
    ),
    (flamewm_control_core::IFACE_WEATHER, "FeedChanged"),
    (
        flamewm_control_core::IFACE_WINDOWS,
        "WindowsSnapshotChanged",
    ),
    (
        flamewm_control_core::IFACE_RESOURCE_SCHEDULER,
        "StatusChanged",
    ),
];

fn register_workspace_signals(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
    panels_dirty: &std::rc::Rc<std::cell::Cell<bool>>,
    panel_gate: &std::rc::Rc<std::cell::RefCell<output_layout::PanelLayoutGate>>,
    game_facts: &std::rc::Rc<std::cell::Cell<GameFacts>>,
) {
    // Panel strut changes arrive as control signals. The signal handler only
    // sets this flag; the reactor tick re-resolves the work area once per burst.
    // Best-effort workspace signal subscription: startup query already ran.
    // WorkspacesSnapshotChanged is the live workspace authority; the legacy
    // revision-only signal is intentionally not a fetch trigger.
    match ControlSignalClient::connect_scoped_signals(
        BusKind::Session,
        DESKTOP_CONTROL_SIGNAL_RULES,
    ) {
        Ok(client) => {
            let client: &'static ControlSignalClient = Box::leak(Box::new(client));
            let workspace_cell = std::rc::Rc::clone(state_cell);
            let panels_signal_flag = std::rc::Rc::clone(panels_dirty);
            let panel_gate_cell = std::rc::Rc::clone(panel_gate);
            let facts_cell = std::rc::Rc::clone(game_facts);
            // Interest follows the live connection: write interest only while output is queued.
            let registration = reactor.register_bus_fd(
                client.watch().into(),
                move || Some(client.watch().into()),
                {
                    move |_, _| {
                        let state_cell = &workspace_cell;
                        let panels_flag = &panels_signal_flag;
                        let gate = &panel_gate_cell;
                        let facts = &facts_cell;
                        let ready = client.on_ready(|signal| {
                            match signal {
                            flamewm_control_wire::ControlSignal::SettingsSnapshotChanged {
                                snapshot,
                            } => {
                                let mut state = state_cell.borrow_mut();
                                // Slider motion re-sends the whole snapshot; only a change to a key
                                // the desktop consumes re-requests the wallpaper or repaints.
                                let wallpaper_changed =
                                    wallpaper_settings_changed(&state.settings, &snapshot);
                                let visual_changed =
                                    desktop_visual_settings_changed(&state.settings, &snapshot);
                                if wallpaper_changed {
                                    let monitors = monitor_rects(&state.output_geometries);
                                    if let Err(error) = request_wallpaper(
                                        &mut state.wallpaper_loader,
                                        &snapshot,
                                        &monitors,
                                    ) {
                                        flamewm_api::diag_eprintln!(
                                            "desktop: wallpaper settings request failed: {error:?}"
                                        );
                                    }
                                }
                                state.settings = snapshot;
                                // The Performance switch and the exclusions ride in this snapshot.
                                let suspends = game_mode_suspends(&state.settings, facts.get());
                                widgets::set_game_mode_flag(&mut state, suspends);
                                if visual_changed {
                                    state.settings_visual_dirty = true;
                                }
                            }
                            flamewm_control_wire::ControlSignal::WorkspacesSnapshotChanged {
                                snapshot,
                            } => {
                                let _signal = workspace_signal_point().start();
                                workspace_snapshot_received_counter().increment();
                                let mut state = state_cell.borrow_mut();
                                // Authoritative apply consumes snapshot.active_index directly.
                                let active_changed = {
                                    let _apply = workspace_apply_point().start();
                                    state.workspace.apply_snapshot(snapshot)
                                };
                                if active_changed {
                                    workspace_change_counter().increment();
                                    state.workspace_visual_dirty = true;
                                    // Starts when the change arrives, so the present measures the whole wait.
                                    if state.workspace_present_span.is_none() {
                                        state.workspace_present_span =
                                            Some(workspace_present_point().start());
                                    }
                                }
                            }
                            signal if workspace_sync::is_legacy_workspace_signal(&signal) => {
                                workspace_legacy_ignored_counter().increment();
                            }
                            flamewm_control_wire::ControlSignal::PanelsSnapshotChanged {
                                snapshot,
                            } => {
                                // Task-strip churn (focus, titles) keeps the layout key equal and
                                // must not trigger the synchronous output-layout resolve.
                                if gate.borrow_mut().observe(&snapshot) {
                                    panels_flag.set(true);
                                }
                            }
                            flamewm_control_wire::ControlSignal::PanelsChanged { .. }
                            | flamewm_control_wire::ControlSignal::DisplaysSnapshotChanged {
                                ..
                            }
                            | flamewm_control_wire::ControlSignal::DisplayTransactionChanged {
                                ..
                            } => {
                                panels_flag.set(true);
                            }
                            flamewm_control_wire::ControlSignal::WeatherFeedChanged {
                                snapshot,
                            } => {
                                let mut state = state_cell.borrow_mut();
                                state.weather = snapshot;
                                state.weather_visual_dirty = true;
                            }
                            flamewm_control_wire::ControlSignal::WindowsSnapshotChanged {
                                windows,
                                ..
                            } => {
                                // Same fact as the shell's game_mode::focused_fullscreen: a focused
                                // fullscreen window. Every snapshot is complete, so the scan is
                                // replaced, never accumulated; the WM verdict still wins when cached.
                                let mut facts_now = facts.get();
                                let mut state = state_cell.borrow_mut();
                                let settings = &state.settings;
                                facts_now.window_scan = windows
                                    .iter()
                                    .any(|window| is_game_window(settings, window));
                                facts.set(facts_now);
                                let suspends = game_mode_suspends(&state.settings, facts_now);
                                widgets::set_game_mode_flag(&mut state, suspends);
                            }
                            flamewm_control_wire::ControlSignal::ResourceStatusChanged {
                                fullscreen_active,
                            } => {
                                // The WM's presentation verdict; `None` (unavailable) reverts to the
                                // window scan so an exit can never strand the widgets suspended.
                                let mut facts_now = facts.get();
                                facts_now.scheduler = fullscreen_active;
                                facts.set(facts_now);
                                let mut state = state_cell.borrow_mut();
                                let suspends = game_mode_suspends(&state.settings, facts_now);
                                widgets::set_game_mode_flag(&mut state, suspends);
                            }
                            _ => {}
                        }
                            // The next UI turn projects sync_sticky and sync_menu only;
                            // workspace signals never enter filesystem refresh.
                        });
                        if let Some(line) = settings_sync_failure_line(&ready) {
                            log_limit::emit("desktop.settings_sync", format_args!("{line}"));
                        }
                        let dead = ready.is_err() || !client.is_connected();
                        if dead {
                            // The signal source is gone, so the WM verdict can no longer be refreshed:
                            // drop it and fall back to the window scan, or a latched `Some(true)`
                            // keeps every widget suspended for the rest of the session.
                            let mut facts_now = facts.get();
                            if facts_now.scheduler.take().is_some() {
                                facts.set(facts_now);
                                let mut state = state_cell.borrow_mut();
                                let suspends = game_mode_suspends(&state.settings, facts_now);
                                widgets::set_game_mode_flag(&mut state, suspends);
                            }
                            // A dead connection stays readable, so keeping this registration would
                            // wake the desktop reactor on every turn. Stop watching it.
                            return FdAction::Remove;
                        }
                        FdAction::Continue
                    }
                },
            );
            warn_degraded("workspaces signal", registration);
            // ControlSignalClient is Box::leaked above; it lives for the process
            // lifetime and owns the pump fd.
        }
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "desktop: degraded workspaces signal subscription: {error:?}"
            );
        }
    }
}

/// Native event to the shared watcher contract. Overflow and watch invalidation carry no path;
/// move cookies survive so the reducer can keep a rename as one pair.
fn watch_event(event: &inotify::Event<&OsStr>) -> Option<WatchEvent> {
    let kind = if event.mask.intersects(inotify::EventMask::Q_OVERFLOW) {
        WatchEventKind::Overflow
    } else if event.mask.intersects(
        inotify::EventMask::IGNORED
            | inotify::EventMask::DELETE_SELF
            | inotify::EventMask::MOVE_SELF,
    ) {
        WatchEventKind::Invalidated
    } else if event.mask.intersects(inotify::EventMask::MOVED_FROM) {
        WatchEventKind::MoveFrom
    } else if event.mask.intersects(inotify::EventMask::MOVED_TO) {
        WatchEventKind::MoveTo
    } else if event.mask.intersects(inotify::EventMask::CREATE) {
        WatchEventKind::Create
    } else if event.mask.intersects(inotify::EventMask::DELETE) {
        WatchEventKind::Delete
    } else if event.mask.intersects(
        inotify::EventMask::MODIFY | inotify::EventMask::CLOSE_WRITE | inotify::EventMask::ATTRIB,
    ) {
        WatchEventKind::Modify
    } else {
        return None;
    };
    Some(WatchEvent {
        kind,
        path: event.name.map(PathBuf::from).unwrap_or_default(),
        cookie: event.cookie,
    })
}

fn note_watch_path(path: &Path, note: impl Fn(&OsStr)) {
    if let Some(name) = path.file_name() {
        note(name);
    }
}

/// A full re-check discards the capped `touched` set: the model rescan is the authority for final
/// filesystem state, and launcher metadata restats every entry once `overflow` is noted. Without a
/// rescan, only the touched names and both ends of paired renames are handed to the cache.
fn apply_watch_batch(
    batch: WatchBatch,
    note: impl Fn(&OsStr),
    full_rescan: impl FnOnce(),
    dirty: &AtomicBool,
) {
    if batch.requires_rescan || batch.watcher_invalidated {
        full_rescan();
    } else {
        for (from, to) in batch.renames {
            note_watch_path(&from, &note);
            note_watch_path(&to, &note);
        }
        for path in batch.touched {
            note_watch_path(&path, &note);
        }
    }
    dirty.store(true, Ordering::Release);
}

/// Reads per wakeup (each fills at most the 4 KiB buffer). The inotify fd is level-triggered, so events
/// left in the kernel queue wake the next turn at once; the cap only stops a bulk copy into the
/// desktop folder from holding the UI thread inside one drain.
const MAX_READS_PER_WAKE: usize = 32;

/// Routes SIGTERM, SIGINT and SIGHUP (logout, a supervisor stop) into the reactor. The signal
/// handler only writes to a self-pipe. The reactor callback marks shutdown as requested, and the
/// next reactor turn returns the window loop through its close path, so the exit flush in `run`
/// runs. Nothing is saved from the signal context.
fn register_shutdown_signals(
    reactor: &mut Reactor,
    requested: &std::rc::Rc<std::cell::Cell<bool>>,
) -> std::io::Result<()> {
    use std::io::Read;
    use std::os::fd::AsRawFd;

    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    for signal in [SIGTERM, SIGINT, SIGHUP] {
        pipe::register(signal, writer.try_clone()?)?;
    }
    let requested = std::rc::Rc::clone(requested);
    let fd = reader.as_raw_fd();
    let registration =
        reactor.register_raw_fd_with_action(fd, calloop::Interest::READ, move |_, _| {
            let mut buffer = [0_u8; 16];
            let mut signalled = false;
            loop {
                match (&reader).read(&mut buffer) {
                    Ok(0) => break,
                    Ok(_) => signalled = true,
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if signalled && !requested.get() {
                requested.set(true);
                flamewm_api::diag_eprintln!(
                    "desktop: shutdown signal received; flushing layout and sticky notes"
                );
            }
            FdAction::Continue
        });
    warn_degraded("shutdown signal", registration);
    Ok(())
}

fn register_inotify(
    reactor: &mut Reactor,
    inotify: inotify::Inotify,
    watch: desktop_watch::SharedWatch,
    dirty: Arc<AtomicBool>,
    changed_paths: Arc<ChangedPaths>,
) -> Result<(), String> {
    let handle = reactor.handle();
    // A re-armed watch missed the events of the gap, so the folder gets the same full pass as overflow.
    let on_armed: std::rc::Rc<dyn Fn()> = {
        let armed_paths = Arc::clone(&changed_paths);
        let armed_dirty = Arc::clone(&dirty);
        std::rc::Rc::new(move || {
            armed_paths.note_overflow();
            armed_dirty.store(true, Ordering::Release);
        })
    };
    reactor
        .register_fd_with_source_action(inotify, calloop::Interest::READ, move |_, source, _| {
            let mut buffer = [0u8; 4096];
            let mut events = Vec::new();
            inotify_wakeup_counter().increment();
            for _ in 0..MAX_READS_PER_WAKE {
                match source.read_events(&mut buffer) {
                    Ok(batch) => {
                        let mut read_any = false;
                        for event in batch {
                            read_any = true;
                            // Events from a dropped or moved-away watch describe another inode. An
                            // overflow carries no descriptor, and it must still force the rescan.
                            let overflow = event.mask.intersects(inotify::EventMask::Q_OVERFLOW);
                            if !overflow && !watch.borrow().is_live(&event.wd) {
                                continue;
                            }
                            if let Some(typed) = watch_event(&event) {
                                events.push(typed);
                            }
                        }
                        if !read_any {
                            break;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
            if !events.is_empty() {
                // One reduce per drained burst: a rename split across 4 KiB buffers still pairs by
                // cookie, and the dirty flag keeps one model rescan per burst.
                let batch = reduce(&events);
                let invalidated = batch.watcher_invalidated;
                let note_paths = Arc::clone(&changed_paths);
                apply_watch_batch(
                    batch,
                    move |name| note_paths.note(name),
                    || changed_paths.note_overflow(),
                    &dirty,
                );
                if invalidated {
                    desktop_watch::rearm(&watch, &handle, &on_armed, desktop_watch::REARM_RETRY);
                }
            }
            // Rearm until fd close/IGNORE/Q_OVERFLOW self-delete; level trigger keeps one
            // authoritative rescan per burst.
            FdAction::Continue
        })
        .map_err(|error| format!("register inotify: {error}"))?;
    Ok(())
}

fn register_trash_wake(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) {
    // Trash moves run off the UI turn; a completion only reports failures and arms one rescan.
    let fd = state_cell.borrow().trash.wake_fd();
    let trash_cell = std::rc::Rc::clone(state_cell);
    let registration =
        reactor.register_raw_fd_with_action(fd, calloop::Interest::READ, move |_, _| {
            let mut state = trash_cell.borrow_mut();
            let outcomes = state.trash.drain();
            for outcome in outcomes {
                match outcome {
                    // The directory watch usually rescans first; this guarantees the moves apply.
                    Ok(()) => state.dirty.store(true, Ordering::Release),
                    // A failed move keeps the entry in place; never fall back to deletion.
                    Err(error) => report_action_failure("move to trash", error),
                }
            }
            FdAction::Continue
        });
    warn_degraded("trash completion", registration);
}

/// Launcher reads: a completion only drains the wake bytes. The flush turn takes and applies the
/// finished reads (`refresh_launcher_results`), so the loop never reads the file system here.
fn register_launcher_wake(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) {
    let fd = state_cell.borrow().launcher_jobs.wake_fd();
    let launcher_cell = std::rc::Rc::clone(state_cell);
    let registration =
        reactor.register_raw_fd_with_action(fd, calloop::Interest::READ, move |_, _| {
            launcher_cell.borrow().launcher_jobs.wake_drain();
            FdAction::Continue
        });
    warn_degraded("launcher completion", registration);
}

/// Drop dialog: its popup connection (button presses and keyboard text), the worker completion
/// fd, and the reactor slot that wakes the loop when the progress delay is due.
fn register_drop_dialog_wakes(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) {
    let (window_fd, jobs_fd) = {
        let mut state = state_cell.borrow_mut();
        state.drop_dialog.wake = reactor.owned_wake_deadline();
        (state.drop_dialog.window_fd(), state.drop_jobs.wake_fd())
    };
    if let Some(fd) = window_fd {
        let window_cell = std::rc::Rc::clone(state_cell);
        let registration =
            reactor.register_raw_fd_with_action(fd, calloop::Interest::READ, move |_, _| {
                let mut state = window_cell.borrow_mut();
                if let Err(error) = drop_dialog::on_window_event(&mut state) {
                    flamewm_api::diag_eprintln!(
                        "desktop: drop dialog event failed (continuing): {error}"
                    );
                }
                FdAction::Continue
            });
        warn_degraded("drop dialog", registration);
    }
    let jobs_cell = std::rc::Rc::clone(state_cell);
    let registration =
        reactor.register_raw_fd_with_action(jobs_fd, calloop::Interest::READ, move |_, _| {
            let mut state = jobs_cell.borrow_mut();
            if let Err(error) = drop_dialog::on_jobs_done(&mut state) {
                flamewm_api::diag_eprintln!(
                    "desktop: drop completion failed (continuing): {error}"
                );
            }
            FdAction::Continue
        });
    warn_degraded("drop completion", registration);
}

/// Coarsest cadence for deferred background passes (widget clock and sampling, downloads settle)
/// while a marquee drag is live. Human-visible clocks still tick at their own rate; only the
/// drag turns are paced.
const POINTER_BUSY_SERVICE_FLOOR: Duration = Duration::from_millis(100);

/// Decides whether a pointer-gated background pass may run this flush turn. The first turn of a
/// drag, and any turn at least one floor after the last run, return true and record the run.
/// Otherwise every skipped slot that is already past is clamped to the next run instant. A slot
/// left in the past would make the reactor compute a zero dispatch timeout from a deadline this
/// turn refused to service, which spins the desktop for the whole drag.
fn pointer_busy_service_due(
    last_run: &std::cell::Cell<Option<Instant>>,
    skipped: &[&WakeDeadline],
) -> bool {
    let now = Instant::now();
    if let Some(last) = last_run.get() {
        let next = last + POINTER_BUSY_SERVICE_FLOOR;
        if now < next {
            for slot in skipped {
                if slot.get().is_some_and(|at| at <= now) {
                    slot.set(Some(next));
                }
            }
            return false;
        }
    }
    last_run.set(Some(now));
    true
}

fn register_downloads(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) -> Result<WakeDeadline, String> {
    // Downloads organizer: the same reactor owns its watch fd; the wake slot is its own, so the
    // settle deadline can never overwrite (or clear) sticky persistence's deadline. The returned
    // handle shares that slot so the flush turn can clamp it while the organizer is paced.
    let wake = reactor.owned_wake_deadline();
    let downloads_source = {
        let mut state = state_cell.borrow_mut();
        state.downloads.attach_wake(wake.clone());
        state.downloads.take_source()
    };
    // Copy moves run on a worker and ping the reactor when they end. The turn itself does the work:
    // the flush calls `tick`, which applies the finished result, so the callback has nothing to do.
    let move_ping = reactor
        .register_ping(|| {})
        .map_err(|error| format!("register downloads move wake: {error}"))?;
    state_cell
        .borrow_mut()
        .downloads
        .attach_move_ping(move_ping);
    if let Some(source) = downloads_source {
        let downloads_queue = state_cell.borrow().downloads.queue();
        reactor
            .register_fd_with_source_action(source, calloop::Interest::READ, move |_, source, _| {
                downloads::read_events(source, &downloads_queue);
                FdAction::Continue
            })
            .map_err(|error| format!("register downloads organizer: {error}"))?;
    }
    Ok(wake)
}

/// The menu popup has its own X connection. Its events are pumped here and queued; the desktop
/// flush turn (which owns the desktop document) runs the queued actions.
fn register_menu_popup_wake(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) {
    let live_wake = reactor.owned_wake_deadline();
    if let Some(popup) = state_cell.borrow_mut().menu_popup.as_mut() {
        popup.attach_live_wake(live_wake);
    }
    let Some(fd) = state_cell
        .borrow()
        .menu_popup
        .as_ref()
        .map(menu_popup::MenuPopup::fd)
    else {
        return;
    };
    let popup_cell = std::rc::Rc::clone(state_cell);
    let registration =
        reactor.register_raw_fd_with_action(fd, calloop::Interest::READ, move |_, _| {
            let mut state = popup_cell.borrow_mut();
            if let Some(popup) = state.menu_popup.as_mut()
                && let Err(error) = popup.pump()
            {
                flamewm_api::diag_eprintln!(
                    "desktop: menu popup pump failed (continuing): {error}"
                );
            }
            FdAction::Continue
        });
    warn_degraded("menu popup", registration);
}

fn register_icon_and_wallpaper_wakes(
    reactor: &mut Reactor,
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
    icons_pending: &Arc<AtomicBool>,
) {
    // IconService wake FD: worker completions only set the pending flag;
    // the next event/flush tick drains and repaints affected tiles.
    if let Some(icon_fd) = state_cell.borrow().icons.wake_fd() {
        let icon_cell = std::rc::Rc::clone(state_cell);
        let icon_pending = Arc::clone(icons_pending);
        let registration =
            reactor.register_raw_fd_with_action(icon_fd, calloop::Interest::READ, move |_, _| {
                icon_cell.borrow_mut().icons.wake_drain();
                icon_pending.store(true, Ordering::Release);
                FdAction::Continue
            });
        warn_degraded("icon completion", registration);
    }
    let wallpaper_fd = state_cell.borrow().wallpaper_loader.wake_fd();
    let wallpaper_cell = std::rc::Rc::clone(state_cell);
    let registration =
        reactor.register_raw_fd_with_action(wallpaper_fd, calloop::Interest::READ, move |_, _| {
            let mut state = wallpaper_cell.borrow_mut();
            state.wallpaper_loader.wake_drain();
            // Admit the completion here so a wake that carries nothing new (a stale generation
            // superseded by a newer request, or an already-drained wake) does not arm the full
            // settings projection pass. Only an applied image or a new diagnostic repaints.
            let outcome = state.wallpaper_loader.poll();
            // This poll consumes the completion, so the later settings projection pass sees
            // Idle and cannot report it. Record the one failure here instead of losing it.
            if let wallpaper_loader::PollOutcome::Failed { generation } = &outcome
                && let Some(diagnostic) = &state.wallpaper_loader.state().diagnostic
            {
                flamewm_api::diag_eprintln!(
                    "desktop: wallpaper generation {generation} failed for {}: {}",
                    diagnostic.path.display(),
                    diagnostic.message
                );
            }
            if !matches!(
                outcome,
                wallpaper_loader::PollOutcome::Idle
                    | wallpaper_loader::PollOutcome::Stale { .. }
                    | wallpaper_loader::PollOutcome::Unchanged { .. }
            ) {
                state.settings_visual_dirty = true;
            }
            FdAction::Continue
        });
    warn_degraded("wallpaper completion", registration);
}

fn initial_document(
    state_cell: &std::rc::Rc<std::cell::RefCell<DesktopState>>,
) -> Result<flamewm_ui_x11::UiDocument, String> {
    // Opted into XDND so files dragged from other applications land in the Desktop folder.
    let mut document = decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))?
    .with_file_drop_target();
    ui_contract::require_desktop_nodes(|id| document.has_node(id))?;
    {
        let state = state_cell.borrow();
        projection::project_global_font_defaults(&mut document, &state.settings)?;
        projection::project_background(
            &mut document,
            &state.wallpaper_loader.state().presentation,
        )?;
    }
    flamewm_ui_x11::apply_render_acceleration(&state_cell.borrow().settings);
    projection::assign_document_layers(&mut document)?;
    widgets::assign_layers(&mut document)?;
    projection::initialize_transient_visibility(&mut document)?;
    {
        let _span = sync_point().start();
        sync_document(&mut document, &mut state_cell.borrow_mut())?;
    }
    update_gauges(&state_cell.borrow());
    Ok(document)
}

#[cfg(test)]
#[path = "tests/cursor_reload_tests.rs"]
mod cursor_reload_tests;

#[cfg(test)]
#[path = "tests/accent_token_tests.rs"]
mod accent_token_tests;

mod input;
use input::*;
mod events;
use events::*;
mod menu_actions;
use menu_actions::*;
mod rename;
use rename::*;
mod files;
mod launcher_jobs;
use files::*;
use launcher_jobs::*;
mod menus;
use menus::*;
mod menu_popup;
#[cfg(test)]
#[path = "tests/work_area_tests.rs"]
mod work_area_tests;

#[cfg(test)]
#[path = "tests/general_settings_tests.rs"]
mod general_settings_tests;

#[cfg(test)]
#[path = "tests/icon_theme_tests.rs"]
mod icon_theme_tests;

#[cfg(test)]
#[path = "tests/convert_wheel_popup_tests.rs"]
mod convert_wheel_popup_tests;
#[cfg(test)]
#[path = "tests/entry_menu_tests.rs"]
mod entry_menu_tests;
#[cfg(test)]
#[path = "tests/outside_press_tests.rs"]
mod outside_press_tests;
#[cfg(test)]
#[path = "tests/sticky_menu_tests.rs"]
mod sticky_menu_tests;
#[cfg(test)]
#[path = "tests/widget_menu_popup_tests.rs"]
mod widget_menu_popup_tests;

#[cfg(test)]
#[path = "tests/rename_button_tests.rs"]
mod rename_button_tests;

#[cfg(test)]
#[path = "tests/workspace_menu_lifetime_tests.rs"]
mod workspace_menu_lifetime_tests;

#[cfg(test)]
mod watcher_reduce_tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::atomic::AtomicUsize;

    fn apply(events: &[WatchEvent]) -> (usize, Vec<OsString>, bool) {
        let dirty = AtomicBool::new(false);
        let names = Mutex::new(Vec::new());
        let full = AtomicUsize::new(0);
        apply_watch_batch(
            reduce(events),
            |name| names.lock().unwrap().push(name.to_os_string()),
            || {
                full.fetch_add(1, Ordering::Relaxed);
            },
            &dirty,
        );
        (
            full.load(Ordering::Relaxed),
            names.into_inner().unwrap(),
            dirty.load(Ordering::Acquire),
        )
    }

    #[test]
    fn capped_burst_forces_one_full_rescan_and_ignores_touched() {
        let events: Vec<_> = (0..512)
            .map(|index| WatchEvent {
                kind: WatchEventKind::Create,
                path: PathBuf::from(format!("new/{index}")),
                cookie: 0,
            })
            .collect();
        let (full, names, dirty) = apply(&events);
        assert_eq!(full, 1, "one authoritative recheck for the capped burst");
        assert!(names.is_empty(), "touched must be ignored after a rescan");
        assert!(dirty, "the model still rescans once for the burst");
    }

    #[test]
    fn paired_rename_notes_both_ends_without_full_rescan() {
        let events = [
            WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from("old.desktop"),
                cookie: 11,
            },
            WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: PathBuf::from("new.desktop"),
                cookie: 11,
            },
        ];
        let (full, names, dirty) = apply(&events);
        assert_eq!(full, 0);
        assert_eq!(
            names,
            vec![OsString::from("old.desktop"), OsString::from("new.desktop")]
        );
        assert!(dirty);
    }

    #[test]
    fn overflow_event_forces_authoritative_recheck() {
        let events = [WatchEvent {
            kind: WatchEventKind::Overflow,
            path: PathBuf::new(),
            cookie: 0,
        }];
        let (full, names, dirty) = apply(&events);
        assert_eq!(full, 1);
        assert_eq!(names, Vec::<OsString>::new());
        assert!(dirty);
    }

    #[test]
    fn invalidated_and_mixed_rename_burst_discards_stale_notes_with_one_rescan() {
        let events = [
            WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from("old.desktop"),
                cookie: 3,
            },
            WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: PathBuf::from("new.desktop"),
                cookie: 3,
            },
            WatchEvent {
                kind: WatchEventKind::Invalidated,
                path: PathBuf::new(),
                cookie: 0,
            },
            WatchEvent {
                kind: WatchEventKind::Create,
                path: PathBuf::from("extra.desktop"),
                cookie: 0,
            },
        ];
        let (full, names, dirty) = apply(&events);
        assert_eq!(full, 1, "watch invalidation is one authoritative recheck");
        assert_eq!(
            names,
            Vec::<OsString>::new(),
            "stale rename/touched notes must be dropped"
        );
        assert!(dirty);

        let mut overflowed = events.to_vec();
        overflowed[2].kind = WatchEventKind::Overflow;
        let (full, names, dirty) = apply(&overflowed);
        assert_eq!(full, 1);
        assert_eq!(names, Vec::<OsString>::new());
        assert!(dirty);
    }

    #[test]
    fn unmatched_moves_across_wakeups_fall_back_to_both_endpoints() {
        let dirty = AtomicBool::new(false);
        let names = Mutex::new(Vec::new());
        let full = AtomicUsize::new(0);
        let note = |name: &OsStr| names.lock().unwrap().push(name.to_os_string());
        let full_inc = || {
            full.fetch_add(1, Ordering::Relaxed);
        };
        apply_watch_batch(
            reduce(&[WatchEvent {
                kind: WatchEventKind::MoveFrom,
                path: PathBuf::from("old.desktop"),
                cookie: 5,
            }]),
            note,
            full_inc,
            &dirty,
        );
        apply_watch_batch(
            reduce(&[WatchEvent {
                kind: WatchEventKind::MoveTo,
                path: PathBuf::from("new.desktop"),
                cookie: 5,
            }]),
            note,
            full_inc,
            &dirty,
        );
        assert_eq!(full.load(Ordering::Relaxed), 0);
        assert_eq!(
            names.into_inner().unwrap(),
            vec![OsString::from("old.desktop"), OsString::from("new.desktop")]
        );
        assert!(dirty.load(Ordering::Acquire));
    }
}

#[cfg(test)]
mod game_mode_gate_tests {
    use super::*;

    fn snapshot(switch: Option<bool>) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot {
            revision: 1,
            values: BTreeMap::new(),
        };
        if let Some(on) = switch {
            snapshot.values.insert(
                "fullscreenGameModeEnabled".into(),
                SettingValue::Boolean(on),
            );
        }
        snapshot
    }

    #[test]
    fn the_performance_switch_gates_the_fullscreen_verdict() {
        let scan_only = GameFacts {
            scheduler: None,
            window_scan: true,
        };
        assert!(game_mode_suspends(&snapshot(Some(true)), scan_only));
        assert!(
            !game_mode_suspends(&snapshot(Some(false)), scan_only),
            "switch off: no suspend"
        );
        assert!(
            game_mode_suspends(&snapshot(None), scan_only),
            "a missing switch defaults on"
        );

        let wm_clear = GameFacts {
            scheduler: Some(false),
            window_scan: true,
        };
        assert!(
            !game_mode_suspends(&snapshot(None), wm_clear),
            "the WM verdict wins over the scan"
        );
        let wm_fullscreen = GameFacts {
            scheduler: Some(true),
            window_scan: false,
        };
        assert!(game_mode_suspends(&snapshot(None), wm_fullscreen));
        assert!(
            !game_mode_suspends(&snapshot(Some(false)), wm_fullscreen),
            "switch off gates the WM verdict"
        );
    }
}

/// Root size in device px, the unit the desktop document, pointer events and monitor bounds use.
/// `root_geometry` reports logical px, which at 125% covers only the top-left 80% of the screen.
fn root_pixels() -> Result<(u32, u32), String> {
    root_geometry().map(|(width, height)| (to_x_u(width), to_x_u(height)))
}
