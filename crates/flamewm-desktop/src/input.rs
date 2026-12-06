use super::drop_confirm;
use super::*;
use flamewm_ui_x11::{DropPayload, UiDragAction, UiDragEvent};

/// Desktop keyboard actions are delivered as typed key events, not `keyboard.input`
/// action strings. Suppress Delete in rename/sticky editors and modifier chords.
pub(crate) fn handle_desktop_key(
    key: &UiKeyEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Ctrl+V pastes files from the system clipboard into the Desktop folder.
    if key.phase == UiKeyPhase::Press
        && key.key.eq_ignore_ascii_case("v")
        && key.modifiers.len() == 1
        && key.modifiers.iter().any(|m| m.eq_ignore_ascii_case("ctrl"))
        && state.rename.is_none()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
    {
        paste_clipboard_files(state.directory.clone());
        return Ok(());
    }
    // F2 starts inline rename of the sole selected item; Enter commits and Escape cancels through
    // the rename editor's existing paths.
    if key.phase == UiKeyPhase::Press
        && key.key == "F2"
        && key.modifiers.is_empty()
        && state.rename.is_none()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
    {
        return match rename_target_for_f2(state) {
            Some(id) => open_rename_item(document, state, id),
            None => Ok(()),
        };
    }
    // Escape clears the desktop selection when nothing else is editing.
    if key.phase == UiKeyPhase::Press
        && key.key == "Escape"
        && key.modifiers.is_empty()
        && state.rename.is_none()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
        && !state.selection.selected().is_empty()
    {
        state.selection.clear();
        return sync_selection_visuals(document, state);
    }
    if key.phase != UiKeyPhase::Press
        || key.key != "Delete"
        || !key.modifiers.is_empty()
        || state.rename.is_some()
        || sticky::is_editing(state)
        || state.widgets.is_editing()
    {
        return Ok(());
    }
    let paths = selected_deletable_paths(state);
    if paths.is_empty() {
        return Ok(());
    }
    state.pending_delete = Some(paths);
    state.menu = None;
    hide_menus(document, state)?;
    show_confirm(document, state)
}

/// Reads files from the system clipboard on a worker thread and copies or moves them into `directory`.
/// Cut sources are removed only after each copy succeeds; the desktop watcher shows the new entries.
pub(crate) fn paste_clipboard_files(directory: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("flamewm-paste".to_owned())
        .spawn(move || {
            let _ = flamewm_session_core::diagnostics::guard("desktop-paste", move || {
                let read = flamewm_clipboard::Clipboard::connect()
                    .and_then(|clipboard| clipboard.get_files());
                match read {
                    Ok(Some((paths, op))) => {
                        let cut = matches!(op, flamewm_clipboard::FileOp::Cut);
                        paste_paths_now(&directory, &paths, cut);
                    }
                    Ok(None) => {}
                    Err(error) => report_action_failure("read clipboard files", error),
                }
            });
        });
    if let Err(error) = spawned {
        report_action_failure("start paste", error.to_string());
    }
}

/// Copies or moves `paths` into `directory` on the calling (worker) thread, reporting each failure.
fn paste_paths_now(directory: &Path, paths: &[PathBuf], cut: bool) {
    for outcome in flamewm_desktop_core::paste::paste_into(directory, paths, cut) {
        if let Err(error) = outcome {
            report_action_failure("paste file", error);
        }
    }
}

/// Files dropped from another application (XDND) land in the Desktop folder. A move request
/// (`DropAction::Move`) opens the Move/Copy/Cancel dialog and touches nothing until it is
/// answered; a copy runs at once on a worker; a link request is ignored.
pub(crate) fn handle_desktop_drag(
    drag: &UiDragEvent,
    state: &mut DesktopState,
) -> Result<(), String> {
    if let UiDragEvent::Drop {
        paths,
        action,
        payload: DropPayload::Uris,
        x,
        y,
    } = drag
        && !paths.is_empty()
    {
        let action = match action {
            UiDragAction::Copy => drop_confirm::DropAction::Copy,
            UiDragAction::Move => drop_confirm::DropAction::Move,
            UiDragAction::Link => drop_confirm::DropAction::Link,
        };
        let anchor = flamewm_api::Point::new(x.round() as i32, y.round() as i32);
        if let Err(error) = drop_dialog::on_drop(state, action, paths.clone(), anchor) {
            report_action_failure("start drop", error);
        }
    }
    Ok(())
}

pub(crate) fn wheel_bounds(state: &DesktopState) -> Option<Rect> {
    let menu = state
        .menu
        .as_ref()
        .filter(|menu| menu.kind == MenuKind::ConvertWheel)?;
    Some(clamp_menu_anchor(
        grid_for_output(state, &menu.output).work_area,
        Rect::new(menu.anchor.x, menu.anchor.y, 328, 328),
        (328, 328),
    ))
}

pub(crate) fn wheel_hit_at(state: &DesktopState, x: f32, y: f32) -> Option<usize> {
    let bounds = wheel_bounds(state)?;
    let index = convert_wheel::sector_at(x - bounds.x as f32, y - bounds.y as f32)?;
    let path = state
        .menu
        .as_ref()?
        .selected_id
        .as_ref()
        .and_then(|id| state.model.items().find(|item| &item.id == id))
        .map(|item| &item.path)?;
    (index < wheel_slot_count(state.wheel_mode, Some(path))).then_some(index)
}

/// Number of live segments without building any label string; hover hit tests use this.
pub(crate) fn wheel_slot_count(mode: WheelMode, path: Option<&Path>) -> usize {
    match (mode, path) {
        (WheelMode::Actions, _) => WheelAction::ALL.len(),
        (_, None) => 0,
        (WheelMode::Convert, Some(path)) => offered_formats(path).len(),
        (WheelMode::Tools, Some(path)) => offered_tools(path).len(),
    }
}

/// Labels for the eight segments of the current mode. Actions need no file.
pub(crate) fn wheel_slot_labels(mode: WheelMode, path: Option<&Path>) -> Vec<String> {
    match (mode, path) {
        (WheelMode::Actions, _) => WheelAction::ALL
            .iter()
            .map(|action| action.label().to_owned())
            .collect(),
        (_, None) => Vec::new(),
        (WheelMode::Convert, Some(path)) => offered_formats(path)
            .iter()
            .map(|format| format.to_ascii_uppercase())
            .collect(),
        (WheelMode::Tools, Some(path)) => offered_tools(path)
            .iter()
            .map(|tool| tool.label().to_owned())
            .collect(),
    }
}

pub(crate) fn set_wheel_slot_labels(
    document: &mut impl UiDocumentAccess,
    mode: WheelMode,
    path: Option<&Path>,
) -> Result<(), String> {
    let labels = wheel_slot_labels(mode, path);
    for slot in 0..8 {
        let id = format!("convert-slot-{slot}");
        let label = labels.get(slot);
        document.visible(&id, label.is_some())?;
        if let Some(label) = label {
            document.text_ref(&id, label)?;
        }
    }
    Ok(())
}

pub(crate) fn wheel_path(state: &DesktopState) -> Option<PathBuf> {
    state
        .menu
        .as_ref()?
        .selected_id
        .as_ref()
        .and_then(|id| state.model.items().find(|item| &item.id == id))
        .map(|item| item.path.clone())
}

/// Switches the open wheel's mode: relabels every segment and clears the hover.
pub(crate) fn set_wheel_mode(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    mode: WheelMode,
) -> Result<(), String> {
    state.wheel_mode = mode;
    state.wheel_hover = None;
    document.visible("convert-wheel-highlight", false)?;
    let path = wheel_path(state);
    set_wheel_slot_labels(document, mode, path.as_deref())?;
    document.text_ref("convert-wheel-hub-text", mode.label())
}

/// Runs a Tools or Actions segment. Convert segments are handled by the caller.
pub(crate) fn run_wheel_slot(
    slot: usize,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    mutation_dispatcher: Option<&Arc<MutationDispatcher>>,
) -> Result<(), String> {
    let Some(path) = wheel_path(state) else {
        return Ok(());
    };
    match state.wheel_mode {
        WheelMode::Convert => Ok(()),
        WheelMode::Tools => {
            let Some(tool) = offered_tools(&path).get(slot).copied() else {
                return Ok(());
            };
            state.menu = None;
            sync_menu(document, state)?;
            // Tools write beside the source; the desktop picks up the new file
            // through its file watcher. The worker never touches UI state.
            let spawned = std::thread::Builder::new()
                .name("flamewm-tool".to_owned())
                .spawn(move || {
                    let _ = flamewm_session_core::diagnostics::guard("desktop-tool", move || {
                        if let Err(error) = run_tool(&path, tool) {
                            report_action_failure("file tool", error);
                        }
                    });
                });
            if let Err(error) = spawned {
                report_action_failure("start file tool", error.to_string());
            }
            Ok(())
        }
        WheelMode::Actions => {
            let Some(action) = WheelAction::ALL.get(slot).copied() else {
                return Ok(());
            };
            match action {
                WheelAction::Open => {
                    let selected = state
                        .menu
                        .as_ref()
                        .and_then(|menu| menu.selected_id.clone());
                    let index = state
                        .model
                        .items()
                        .position(|item| Some(&item.id) == selected.as_ref());
                    state.menu = None;
                    sync_menu(document, state)?;
                    if let Some(index) = index {
                        open_item(state, index)?;
                    }
                    Ok(())
                }
                WheelAction::Reveal => {
                    let parent = path.parent().map(Path::to_path_buf);
                    state.menu = None;
                    sync_menu(document, state)?;
                    if let Some(parent) = parent
                        && let Err(error) = flamewm_applications::open_directory(&parent)
                    {
                        report_action_failure("reveal item", format!("{error:?}"));
                    }
                    Ok(())
                }
                WheelAction::Rename => {
                    handle_menu_action("entry.rename", document, state, mutation_dispatcher)
                }
                WheelAction::Shortcut => {
                    handle_menu_action("entry.shortcut", document, state, mutation_dispatcher)
                }
                WheelAction::Trash => {
                    handle_menu_action("entry.delete", document, state, mutation_dispatcher)
                }
            }
        }
    }
}

pub(crate) fn update_wheel_hover(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    sector: Option<usize>,
) -> Result<(), String> {
    if state.wheel_hover == sector {
        return Ok(());
    }
    state.wheel_hover = sector;
    if let Some(index) = sector {
        let accent = accent_color(&state.settings);
        let accent_rgb = [accent.r, accent.g, accent.b];
        // The raster is a full 328x328 layer: upload it only when the sector or accent changed.
        if state.wheel_highlight != Some((index, accent_rgb)) {
            document.image_rgba8(
                "convert-wheel-highlight",
                RuntimeImage {
                    source: format!("convert-wheel-sector-{index}"),
                    width: convert_wheel::WHEEL_SIZE,
                    height: convert_wheel::WHEEL_SIZE,
                    pixels: convert_wheel::highlight_pixels(index, accent_rgb),
                },
            )?;
            state.wheel_highlight = Some((index, accent_rgb));
        }
        document.visible("convert-wheel-highlight", true)?;
    } else {
        // Drop the cached raster: a later reopen may target a rebuilt document.
        state.wheel_highlight = None;
        document.visible("convert-wheel-highlight", false)?;
    }
    Ok(())
}
