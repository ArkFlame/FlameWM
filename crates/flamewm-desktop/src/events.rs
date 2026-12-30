use super::menu_popup::with_popup_document;
use super::*;

// Opt-in wall-clock timings for the selection handler only; rendering runs separately.
fn selection_trace_start() -> Option<Instant> {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ENABLED
        .get_or_init(|| std::env::var_os("FLAMEWM_SELECTION_TRACE").is_some())
        .then(Instant::now)
}

/// False for actions that carry no pointer position: `keyboard.*` events, and keyboard focus
/// activations, which ui-x11 `keyboard_focus.rs` emits with x = y = 0. A real pointer event at
/// exactly (0, 0) is skipped as well; the next motion event restores the tracked output.
fn carries_pointer_position(action: &UiActionEvent) -> bool {
    !action.action.starts_with("keyboard.") && (action.x != 0.0 || action.y != 0.0)
}

pub(crate) fn handle_event(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    mutation_dispatcher: Option<&Arc<MutationDispatcher>>,
) -> Result<(), String> {
    if carries_pointer_position(action) {
        state.pointer_output = pointer_on_output(state, action.x, action.y).0;
    }
    if sticky::owns_active_move_event(action, &state.sticky) {
        return sticky::handle_action(action, document, state);
    }
    // The full annular sector is clickable, not just the format's text box.
    // An empty part of the wheel receives the root action; its polar hit test
    // shares geometry with the painted hover sector. Child buttons use the
    // same test, preventing rectangular hit-box spill into neighbouring slices.
    if state
        .menu
        .as_ref()
        .is_some_and(|menu| menu.kind == MenuKind::ConvertWheel)
    {
        // The background is itself a pointer action. Consume its press so the
        // desktop selection code cannot treat it as a click on empty space.
        if action.action == "desktop.convert.surface" && action.phase == UiActionPhase::Press {
            return Ok(());
        }
        // All descendants (including the hub, labels and highlight) resolve the
        // same local polar geometry. Hover and click cannot disagree because a
        // retained rectangular label happens to sit above a different sector.
        // Keyboard: Tab cycles the mode and digits 1-8 pick a segment. Escape falls through.
        if action.action == "keyboard.input" {
            match action.text.as_deref() {
                Some("\t") => {
                    let next = state.wheel_mode.next();
                    return with_popup_document(state, |popup, state| {
                        set_wheel_mode(popup, state, next)
                    });
                }
                Some(text) => {
                    let index = text
                        .parse::<usize>()
                        .ok()
                        .filter(|number| (1..=8).contains(number))
                        .map(|number| number - 1);
                    if let Some(index) = index {
                        let count =
                            wheel_slot_count(state.wheel_mode, wheel_path(state).as_deref());
                        if index < count {
                            return handle_menu_action(
                                &format!("convert.slot.{index}"),
                                document,
                                state,
                                mutation_dispatcher,
                            );
                        }
                    }
                }
                None => {}
            }
        }
        if matches!(action.phase, UiActionPhase::Hover | UiActionPhase::Motion) {
            let alt = action.modifiers & (1 << 3) != 0;
            if let Some(mode) =
                WheelMode::from_modifiers(action.shift_down(), action.ctrl_down(), alt)
                && mode != state.wheel_mode
            {
                with_popup_document(state, |popup, state| set_wheel_mode(popup, state, mode))?;
            }
            let sector = wheel_hit_at(state, action.x, action.y);
            with_popup_document(state, |popup, state| {
                update_wheel_hover(popup, state, sector)
            })?;
        }
        if action.phase == UiActionPhase::Release
            && pointer_button(action) == PointerButton::Primary
            && wheel_bounds(state).is_some_and(|bounds| {
                action.x >= bounds.x as f32
                    && action.y >= bounds.y as f32
                    && action.x < bounds.right() as f32
                    && action.y < bounds.bottom() as f32
            })
        {
            if let Some(index) = wheel_hit_at(state, action.x, action.y) {
                return handle_menu_action(
                    &format!("convert.slot.{index}"),
                    document,
                    state,
                    mutation_dispatcher,
                );
            }
            if let Some((local_x, local_y)) =
                wheel_bounds(state).map(|bounds| wheel_local(state, bounds, action.x, action.y))
                && convert_wheel::in_hub(local_x, local_y)
            {
                let next = state.wheel_mode.next();
                return with_popup_document(state, |popup, state| {
                    set_wheel_mode(popup, state, next)
                });
            }
            return Ok(());
        }
    }
    if action.action == "keyboard.input" {
        if action.text.as_deref() == Some("") {
            // Escape also stops file conversions and tools that are still running.
            if active_conversions() > 0 {
                cancel_conversions();
            }
            return cancel_transient(document, state);
        }
        if state.rename.is_some() {
            return handle_rename_input(action, document, state);
        }
        if sticky::is_editing(state) {
            return sticky::handle_text_input(action, document, state);
        }
        if state.widgets.is_editing() {
            return widgets::handle_text_input(action, document, state);
        }
        if action.text.as_deref() == Some("\u{7f}") && state.pending_delete.is_none() {
            let paths = selected_deletable_paths(state);
            if !paths.is_empty() {
                state.pending_open_batch = None;
                state.pending_delete = Some(paths);
                state.menu = None;
                hide_menus(document, state)?;
                return show_confirm(document, state);
            }
        }
    }
    if action.action == "keyboard.confirm" && state.rename.is_some() {
        return confirm_rename(document, state);
    }
    if widgets::is_widget_action(&action.action) {
        return widgets::handle_action(action, document, state);
    }
    if action.phase == UiActionPhase::Release
        && action.inside
        && pointer_button(action) == PointerButton::Primary
        && is_menu_action(&action.action)
    {
        context_action_counter().increment();
        return handle_menu_action(&action.action, document, state, mutation_dispatcher);
    }
    if matches!(
        action.action.as_str(),
        "desktop.menu.surface"
            | "desktop.entry-menu.surface"
            | "desktop-convert-wheel"
            | "desktop.confirm.surface"
    ) {
        return Ok(());
    }
    if action.action == "desktop.rename.surface" {
        return Ok(());
    }
    if action.action == "desktop.surface"
        && pointer_button(action) == PointerButton::Primary
        && matches!(action.phase, UiActionPhase::Motion | UiActionPhase::Release)
    {
        let anchor_index = state.item_drag.as_ref().map(|drag| drag.anchor_index);
        if let Some(index) = anchor_index {
            return handle_item(action, document, state, index);
        }
    }
    if action.action == "desktop.surface" {
        return handle_surface(action, document, state);
    }
    if action.action == "downloads.notice.ok" {
        return document.visible("downloads-notice", false);
    }
    if action.action.starts_with("sticky.") {
        return sticky::handle_action(action, document, state);
    }
    if let Some(raw) = action.action.strip_prefix("desktop.item.")
        && let Ok(index) = raw.parse::<usize>()
    {
        return handle_item(action, document, state, index);
    }
    Ok(())
}

pub(crate) fn is_menu_action(action: &str) -> bool {
    matches!(
        action,
        "menu.terminal"
            | "menu.folder"
            | "menu.note"
            | "menu.widgets"
            | "menu.desktop"
            | "menu.icons"
            | "menu.settings"
            | "entry.empty-trash"
            | "entry.rename"
            | "rename.confirm"
            | "rename.cancel"
            | "entry.shortcut"
            | "entry.convert"
            | "entry.properties"
            | "entry.delete"
            | "confirm.trash"
            | "confirm.cancel"
            | "convert.slot.0"
            | "convert.slot.1"
            | "convert.slot.2"
            | "convert.slot.3"
            | "convert.slot.4"
            | "convert.slot.5"
            | "convert.slot.6"
            | "convert.slot.7"
            | "sticky.menu.yellow"
            | "sticky.menu.green"
            | "sticky.menu.pink"
            | "sticky.menu.blue"
            | "sticky.menu.bold"
            | "sticky.menu.delete"
    )
}

pub(crate) fn cancel_transient(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    end_rubber_gesture(state);
    state.item_drag = None;
    state.last_click = None;
    state.menu = None;
    state.pending_delete = None;
    state.rename = None;
    sticky::cancel_edit_and_gesture(&mut state.sticky);
    widgets::cancel_transient(state);
    hide_drag_ghost(document, state)?;
    set_selection_overlay(document, state, None)?;
    hide_menus(document, state)?;
    hide_confirm(document, &mut state.menu_rects)?;
    sync_selection_visuals(document, state)?;
    sync_rename_editor(document, state)?;
    sticky::sync_sticky(document, state)?;
    widgets::sync_widgets(document, state)
}

pub(crate) fn handle_surface(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let button = pointer_button(action);
    // Right-click never starts a selection drag: the blank desktop menu only
    // opens on Secondary release at the pointer.
    if button == PointerButton::Secondary {
        if action.phase != UiActionPhase::Release {
            return Ok(());
        }
        context_secondary_counter().increment();
        let (output, anchor) = pointer_on_output(state, action.x, action.y);
        sticky::commit_edit(state);
        state.menu = Some(MenuState {
            kind: MenuKind::Blank,
            anchor,
            output,
            selected_id: None,
        });
        state.pending_delete = None;
        hide_confirm(document, &mut state.menu_rects)?;
        end_rubber_gesture(state);
        set_selection_overlay(document, state, None)?;
        state.selection.clear();
        sync_selection_visuals(document, state)?;
        return sync_menu(document, state);
    }
    if button != PointerButton::Primary {
        return Ok(());
    }
    match action.phase {
        UiActionPhase::Press => {
            let selection_trace = selection_trace_start();
            let selected_before = state.selection.selected().len();
            // Dismiss both the presentation and its semantic owner. Otherwise
            // a later document re-projection can resurrect an invisible menu.
            state.menu = None;
            hide_menus(document, state)?;
            hide_confirm(document, &mut state.menu_rects)?;
            state.pending_delete = None;
            state.last_click = None;
            sticky::commit_edit(state);
            let (output, start) = pointer_on_output(state, action.x, action.y);
            let bounds = monitor_bounds(state, &output);
            state.item_drag = None;
            state.selection_output = Some(output);
            state.selection_start = Some(start);
            selection_begin_counter().increment();
            if blank_press_clears(action.ctrl_down(), action.shift_down()) {
                state.selection.clear();
            }
            state
                .selection
                .set_rubber(normalized_selection_rect(start, start, bounds));
            state.rubber_items = rubber_snapshot(state);
            state.rubber_layout_key = Some(RubberLayoutKey::capture(state));
            // Start the compositor band probe at press (worker thread, never awaited here). Cached, in
            // flight or inside backoff, this returns at once; the answer is picked up on a later change.
            state.marquee.ensure_capable();
            state.marquee.note_press();
            set_selection_overlay(document, state, None)?;
            sync_selection_visuals(document, state)?;
            if let Some(started) = selection_trace {
                eprintln!(
                    "FLAMEWM_SELECTION stage=press wall_us={} selected_before={} selected_after={}",
                    started.elapsed().as_micros(),
                    selected_before,
                    state.selection.selected().len()
                );
            }
        }
        UiActionPhase::Motion => {
            if state.selection_start.is_some() {
                let bounds = rubber_bounds(state);
                state.rubber_pending = Some(pointer_point(action, bounds));
            }
        }
        UiActionPhase::Release => {
            // A slow release is reported in the session log, to find a stall that reading cannot.
            let release_started = std::time::Instant::now();
            state.rubber_pending = None;
            if let Some(start) = state.selection_start {
                let bounds = rubber_bounds(state);
                let point = pointer_point(action, bounds);
                let rect = normalized_selection_rect(start, point, bounds);
                // `apply_rubber_hits` sets the rect and rescans only when it actually changes.
                let moved = rect.width > 0 || rect.height > 0;
                if !blank_release_keeps_selection(action.ctrl_down(), action.shift_down(), moved)
                    && let Err(error) = apply_rubber_hits(document, state, rect)
                {
                    end_rubber_gesture(state);
                    let _ = set_selection_overlay(document, state, None);
                    return Err(error);
                }
            }
            end_rubber_gesture(state);
            selection_end_counter().increment();
            set_selection_overlay(document, state, None)?;
            let took = release_started.elapsed();
            if took >= std::time::Duration::from_millis(30) {
                flamewm_api::diag_eprintln!("desktop: selection release took {took:?}");
            }
        }
        UiActionPhase::Hover => {}
    }
    Ok(())
}

/// Right-click selection rule: a secondary press on an already selected entry keeps the whole
/// group (the menu acts on it); on an unselected entry it selects that entry alone.
pub(crate) fn apply_secondary_selection(selection: &mut SelectionModel, item_id: &str) {
    if !secondary_keeps_group(selection.selected().contains(item_id)) {
        selection.select_exclusive(item_id.to_owned());
    }
}

pub(crate) fn handle_item(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    index: usize,
) -> Result<(), String> {
    let button = pointer_button(action);
    // Entry Secondary only opens the entry menu on release after selecting
    // the target; it never enters the open/double-click or drag paths.
    if button == PointerButton::Secondary {
        if action.phase != UiActionPhase::Release {
            return Ok(());
        }
        context_secondary_counter().increment();
        let Some(item) = state.model.items().nth(index) else {
            return Ok(());
        };
        let item_id = item.id.clone();
        let output = live_output(state, &item.output);
        apply_secondary_selection(&mut state.selection, &item_id);
        sticky::commit_edit(state);
        state.item_drag = None;
        state.selection_start = None;
        state.selection.clear_rubber();
        set_selection_overlay(document, state, None)?;
        state.last_click = None;
        state.menu = Some(MenuState {
            kind: MenuKind::Entry,
            anchor: pointer_point(action, grid_for_output(state, &output).work_area),
            output,
            selected_id: Some(item_id),
        });
        state.pending_delete = None;
        hide_confirm(document, &mut state.menu_rects)?;
        sync_selection_visuals(document, state)?;
        return sync_menu(document, state);
    }
    if button != PointerButton::Primary {
        return Ok(());
    }
    match action.phase {
        UiActionPhase::Press => {
            let Some(item) = state.model.items().nth(index) else {
                return Ok(());
            };
            let item_id = item.id.clone();
            // Dismiss both the presentation and its semantic owner. Otherwise
            // a later document re-projection can resurrect an invisible menu.
            state.menu = None;
            hide_menus(document, state)?;
            hide_confirm(document, &mut state.menu_rects)?;
            state.pending_delete = None;
            sticky::commit_edit(state);
            if !state.selection.selected().contains(&item_id) {
                state.selection.clear();
                state.selection.select(item_id.clone());
            }
            if double_click_pressed(state, &item_id, action.x, action.y) {
                state.last_click = None;
                state.item_drag = None;
                sync_selection_visuals(document, state)?;
                return open_item(state, index);
            }
            state.last_click = Some(ClickRecord {
                id: item_id.clone(),
                x: action.x,
                y: action.y,
                at: Instant::now(),
            });
            // Drag anchors only need each selected item's projected cell: reuse the per-sync
            // layout when it still matches instead of projecting the whole model again.
            let projected = ProjectedCellsCache::cells_current(state);
            let originals = state
                .model
                .items()
                .enumerate()
                .filter(|(_, candidate)| state.selection.selected().contains(&candidate.id))
                .filter_map(|(slot, candidate)| {
                    Some(OriginalItem {
                        id: candidate.id.clone(),
                        path: candidate.path.clone(),
                        output: candidate.output.clone(),
                        cell: candidate.cell,
                        drag_cell: projected.get(slot)?.1,
                    })
                })
                .collect();
            state.item_drag = Some(ItemDrag {
                anchor_index: index,
                anchor_id: item_id,
                start_x: action.x,
                start_y: action.y,
                originals,
                moved: false,
            });
            state.selection_start = None;
            state.selection_output = None;
            sync_selection_visuals(document, state)?;
        }
        UiActionPhase::Motion => {
            // The drag anchors are checked before touching the model: a plain hover over an
            // item walked the item list up to `index` with no drag to apply.
            let Some(drag) = state.item_drag.as_ref() else {
                return Ok(());
            };
            if drag.anchor_index != index {
                return Ok(());
            }
            let Some(item) = state.model.items().nth(index) else {
                return Ok(());
            };
            if drag.anchor_id != item.id {
                return Ok(());
            }
            if !drag.moved && !threshold_passed(action.x - drag.start_x, action.y - drag.start_y) {
                return Ok(());
            }
            // Over another window the icon drag becomes an XDND drag of the files.
            if !cfg!(test) && flamewm_ui_x11::pointer_over_foreign_window() {
                let paths: Vec<_> = drag
                    .originals
                    .iter()
                    .map(|original| original.path.clone())
                    .filter(|path| path.is_absolute())
                    .collect();
                if !paths.is_empty() {
                    state.item_drag = None;
                    state.last_click = None;
                    hide_drag_ghost(document, state)?;
                    return document.begin_file_drag(paths);
                }
            }
            // Threshold transition: capture icon+label once, then project the
            // ghost; canonical desktop-item-N nodes stay untouched.
            if state.drag_ghost.is_none() {
                // Reuse the per-sync projection when it still matches instead of projecting the
                // whole model again for one cell.
                let cells = ProjectedCellsCache::cells_current(state);
                let (output, cell) = (&*cells)[index].clone();
                let origin = grid_for_output(state, &output).cell_to_pixel(cell);
                let icon_override =
                    launcher_icon(state, item.kind, &item.path).map(std::borrow::Cow::into_owned);
                state.drag_ghost = Some(DragGhost {
                    output,
                    source_ids: drag.originals.iter().map(|item| item.id.clone()).collect(),
                    kind: item.kind,
                    icon_override,
                    label: desktop_item_label(state, item).to_owned(),
                    offset_x: drag.start_x - origin.x as f32,
                    offset_y: drag.start_y - origin.y as f32,
                    count: drag.originals.len(),
                    visible: false,
                    chrome_projected: false,
                    icon_resolved: false,
                    sources_hidden: false,
                });
            }
            if let Some(drag_state) = state.item_drag.as_mut() {
                drag_state.moved = true;
            }
            state.last_click = None;
            // Coalesced: only the latest pointer position is applied, once per flush.
            state.drag_pending = Some((action.x, action.y));
        }
        UiActionPhase::Release => {
            let Some(drag) = state.item_drag.take() else {
                hide_drag_ghost(document, state)?;
                return Ok(());
            };
            if drag.anchor_index != index {
                state.item_drag = Some(drag);
                return Ok(());
            }
            let moved =
                drag.moved || threshold_passed(action.x - drag.start_x, action.y - drag.start_y);
            hide_drag_ghost(document, state)?;
            if moved {
                commit_item_drag(document, state, &drag, action.x, action.y)?;
            }
        }
        UiActionPhase::Hover => {}
    }
    Ok(())
}

/// Single click selects only. A second press on the same item within the
/// Mouse double-click time and 4px opens; any drag cancels the chain. No single-click timer.
pub(crate) fn double_click_pressed(state: &DesktopState, id: &str, x: f32, y: f32) -> bool {
    let Some(previous) = state.last_click.as_ref() else {
        return false;
    };
    let delta_ms = previous.at.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let timeout_ms = flamewm_api::pointer_controls::double_click_ms(&state.settings);
    double_click_opens(
        &previous.id,
        previous.x,
        previous.y,
        0,
        id,
        x,
        y,
        delta_ms,
        timeout_ms,
    )
}

pub(crate) fn open_item(state: &mut DesktopState, index: usize) -> Result<(), String> {
    let Some((kind, path)) = state
        .model
        .items()
        .nth(index)
        .map(|item| (item.kind, item.path.clone()))
    else {
        return Ok(());
    };
    open_batch(state, vec![(kind, path)])
}

/// Opens resolved items in the order given, through the same rules for one double-click or for a
/// multi-select. The batch arrives already resolved, so no per-item index lookup runs. Every item
/// that is ready starts on one worker, so a large batch cannot start a thread per item.
pub(crate) fn open_batch(
    state: &mut DesktopState,
    items: Vec<(DesktopItemKind, PathBuf)>,
) -> Result<(), String> {
    let mut ready = Vec::with_capacity(items.len());
    for (kind, path) in items {
        if let Some(item) = prepare_open(state, kind, path) {
            ready.push(item);
        }
    }
    if let Err(error) = spawn_open_worker(ready) {
        report_open_failure(error);
    }
    Ok(())
}

/// The UI-turn part of one open. A launcher whose first read is still on the launcher worker has
/// no cache entry yet, so its click joins the deferred queue and runs when that read lands
/// (`refresh_launcher_results`). Returns the item when it is ready to start.
fn prepare_open(
    state: &mut DesktopState,
    kind: DesktopItemKind,
    path: PathBuf,
) -> Option<(DesktopItemKind, PathBuf)> {
    if open_waits_for_parse(
        kind == DesktopItemKind::DesktopLauncher,
        state.launchers.contains_key(&path),
        state.launcher_pending.contains_key(&path),
    ) {
        if !hold_deferred_open(&mut state.deferred_opens, &path, Instant::now()) {
            report_open_failure(format!(
                "too many launchers are still being read, not opened: {}",
                path.display()
            ));
        }
        return None;
    }
    if let Err(error) = check_open_ready(state, kind, &path) {
        report_open_failure(error);
        return None;
    }
    Some((kind, path))
}

/// The UI-turn check for one open: it reads only the in-memory launcher cache, so a `.desktop`
/// entry the cache calls invalid is refused here, as before.
pub(crate) fn check_open_ready(
    state: &DesktopState,
    kind: DesktopItemKind,
    path: &Path,
) -> Result<(), String> {
    if launcher_open_kind(kind == DesktopItemKind::DesktopLauncher) == LauncherOpen::DesktopEntry {
        let launchable = state.launchers.get(path).is_some_and(|meta| meta.valid);
        if !launchable {
            return Err(format!(
                "desktop entry is not launchable: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Starts the given opens on one worker thread, one after another in the order given. The trust
/// check, symlink resolution, `.desktop` parsing, and the opener all touch the file system (a dead
/// network mount can block any of them), so none of them runs on the UI turn. The browser secret
/// probe sleeps and makes blocking D-Bus calls before the spawn, which is another reason the event
/// thread must stay live. One thread per batch keeps a large selection from forking a thread per
/// item, at the cost that a blocked item delays the rest of its batch. The worker gets owned copies
/// captured at the double-click, so a refresh before it runs cannot retarget an open to another row.
/// It writes no desktop state, so it needs no generation tag.
pub(crate) fn spawn_open_worker(items: Vec<(DesktopItemKind, PathBuf)>) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let spawned = std::thread::Builder::new()
        .name("flamewm-desktop-open".to_owned())
        .spawn(move || {
            for (kind, target) in items {
                // A panic must be counted like a failed spawn, not dropped with the record.
                let outcome = flamewm_session_core::diagnostics::guard("desktop-open", move || {
                    run_open_item(kind, &target)
                })
                .unwrap_or_else(|record| Err(format!("panicked: {}", record.cause)));
                if let Err(error) = outcome {
                    report_open_failure(error);
                }
            }
        });
    spawned
        .map(|_| ())
        .map_err(|error| format!("start open item: {error}"))
}

/// Worker body of one open from [`spawn_open_worker`]. The UI turn already ran [`check_open_ready`].
fn run_open_item(kind: DesktopItemKind, path: &Path) -> Result<(), String> {
    match launcher_open_kind(kind == DesktopItemKind::DesktopLauncher) {
        LauncherOpen::DesktopEntry => {
            if !flamewm_applications::desktop_file_is_trusted(path) {
                return Err(format!(
                    "desktop entry is not marked executable (run chmod +x to trust it): {}",
                    path.display()
                ));
            }
            // Derive the catalog's canonical id before parsing, so coalescing keys on the
            // same identity a WM or catalog launch uses instead of a bare file name.
            let id = flamewm_applications::desktop_id_for_path(path);
            let entry = DesktopEntry::from_placed_file_with_id(path, id.clone())
                .map_err(|error| error.message)?
                .ok_or_else(|| format!("desktop entry is not launchable: {}", path.display()))?;
            // Same process-wide in-flight owner as the other launch paths, keyed by the canonical
            // desktop id and this entry's path, so a duplicate activation of the same entry is
            // coalesced while a different entry stays independent.
            flamewm_applications::shared_application_catalog()
                .launch_coalesced_target(&entry.application.id, path, || {
                    entry.launch(&ApplicationLaunchOptions::default())
                })
                .unwrap_or(Ok(()))
                .map_err(|error| error.message)
        }
        LauncherOpen::RegularFile if kind == DesktopItemKind::Directory => {
            flamewm_applications::open_directory(path).map_err(|error| error.message)
        }
        LauncherOpen::RegularFile => {
            // The listing can predate a retarget: a link that now names a desktop entry must
            // take the launcher path, never the plain-file opener.
            if resolves_to_desktop_entry(std::fs::canonicalize(path)) {
                return Err(format!(
                    "desktop entry must be opened from its launcher: {}",
                    path.display()
                ));
            }
            flamewm_applications::open_target(path.as_os_str()).map_err(|error| error.message)
        }
    }
}

/// True when a resolved path names a `.desktop` entry. A path that cannot be resolved is not one.
fn resolves_to_desktop_entry(resolved: std::io::Result<PathBuf>) -> bool {
    resolved.is_ok_and(|target| flamewm_desktop_core::model::is_desktop_entry_path(&target))
}

/// Longest text shown in an open-failure notification, in characters. Longer text ends in an ellipsis.
const NOTIFICATION_TEXT_CHARS: usize = 240;

/// Format and bidi-control characters that can hide or reorder text in a notification.
fn is_hidden_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Makes text safe to put in notification markup: control and hidden format characters are
/// dropped, the markup characters are escaped, and the length is capped.
fn notification_text(text: &str) -> String {
    let visible: Vec<char> = text
        .chars()
        .filter(|&ch| !ch.is_control() && !is_hidden_format_char(ch))
        .collect();
    let mut out = String::new();
    for &ch in visible.iter().take(NOTIFICATION_TEXT_CHARS) {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    if visible.len() > NOTIFICATION_TEXT_CHARS {
        out.push('…');
    }
    out
}

/// Reports an open that did not start: the log, the failure counter, and a desktop notification,
/// so a click that did nothing says why. Callable from the UI turn and from the open worker.
pub(crate) fn report_open_failure(error: String) {
    let body = notification_text(&error);
    report_action_failure("open item", error);
    spawn_failure_counter().increment();
    let mut command = std::process::Command::new("notify-send");
    command
        .arg("--app-name=FlameWM Desktop")
        .arg("--")
        .arg("Could not open item")
        .arg(body);
    if let Err(notify_error) = flamewm_applications::spawn_reaped(&mut command) {
        flamewm_api::diag_eprintln!("desktop: notification unavailable: {notify_error}");
    }
}

/// General settings: the settings app's default page, with no `--page` deep link.
pub(crate) fn general_settings() -> CommandIntent {
    CommandIntent {
        program: "flamewm-settings".to_owned(),
        argv: Vec::new(),
        cwd: None,
    }
}

pub(crate) fn spawn_intent(intent: &CommandIntent) -> Result<(), String> {
    flamewm_applications::launch_command(&intent.program, &intent.argv, intent.cwd.as_deref())
        .map_err(|error| format!("spawn {}: {error:?}", intent.program))
}

/// Raw X button translated once at the event boundary (ui-x11 helper).
pub(crate) fn pointer_button(action: &UiActionEvent) -> PointerButton {
    pointer_button_from_raw(action.button)
}

/// Applies the coalesced rubber position at most once per frame interval: hit diff, overlay and
/// root publish. A motion inside the interval stays pending for the trailing wake (see `RubberGate`).
/// Release applies its own exact rect and never goes through this gate.
pub(crate) fn apply_pending_rubber(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(point) = take_due_point(
        &mut state.rubber_pending,
        &mut state.marquee.tile_gate,
        std::time::Instant::now(),
    ) else {
        rubber_scan_hit();
        return Ok(());
    };
    let Some(start) = state.selection_start else {
        rubber_scan_hit();
        return Ok(());
    };
    let trace = selection_trace_start();
    let selected_before = state.selection.selected().len();
    let rect = normalized_selection_rect(start, point, rubber_bounds(state));
    // Equal-rect no-op lives in `apply_rubber_hits`, so release and motion share one guard.
    apply_rubber_hits(document, state, rect)?;
    let visible = rubber_visible(
        point.x as f32 - start.x as f32,
        point.y as f32 - start.y as f32,
    );
    if visible {
        selection_visible_counter().increment();
    }
    set_selection_overlay(document, state, visible.then_some(rect))?;
    if let Some(started) = trace {
        eprintln!(
            "FLAMEWM_SELECTION stage=motion_apply wall_us={} selected_before={} selected_after={}",
            started.elapsed().as_micros(),
            selected_before,
            state.selection.selected().len()
        );
    }
    Ok(())
}

pub(crate) fn pointer_point(action: &UiActionEvent, bounds: Rect) -> Point {
    let max_x = bounds.right().saturating_sub(1).max(bounds.x);
    let max_y = bounds.bottom().saturating_sub(1).max(bounds.y);
    Point::new(
        (action.x.round() as i32).clamp(bounds.x, max_x),
        (action.y.round() as i32).clamp(bounds.y, max_y),
    )
}

#[cfg(test)]
mod open_tests {
    use super::*;

    #[test]
    fn retarget_check_names_only_desktop_entries() {
        let entry = PathBuf::from("/apps/app.desktop");
        let notes = PathBuf::from("/docs/notes.txt");
        assert!(resolves_to_desktop_entry(Ok(entry)));
        assert!(!resolves_to_desktop_entry(Ok(notes)));
        assert!(!resolves_to_desktop_entry(Err(
            std::io::ErrorKind::NotFound.into()
        )));
    }

    #[test]
    fn failure_notice_drops_controls_escapes_markup_and_caps_length() {
        assert_eq!(
            notification_text("a<b>&c\u{7}d\u{202E}"),
            "a&lt;b&gt;&amp;cd"
        );
        let long = "x".repeat(NOTIFICATION_TEXT_CHARS + 5);
        let shown = notification_text(&long);
        assert_eq!(shown.chars().count(), NOTIFICATION_TEXT_CHARS + 1);
        assert!(shown.ends_with('…'));
    }
}
