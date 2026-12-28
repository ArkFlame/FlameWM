use super::*;

pub(crate) fn open_rename(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let selected = selected_menu_id(state);
    let Some(id) = selected else {
        state.menu = None;
        return sync_menu(document, state);
    };
    open_rename_item(document, state, id)
}

/// Opens the inline rename editor on one item. Shared by the context menu and the F2 key.
pub(crate) fn open_rename_item(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    id: String,
) -> Result<(), String> {
    let source = state.model.items().find(|item| item.id == id).map(|item| {
        (
            item.id.clone(),
            item.path.clone(),
            item.display_name.clone(),
        )
    });
    let Some((item_id, source_path, buffer)) = source else {
        state.menu = None;
        return sync_menu(document, state);
    };
    state.menu = None;
    hide_menus(document, state)?;
    rename_open_counter().increment();
    state.rename = Some(RenameState {
        item_id,
        source_path,
        buffer,
    });
    sync_rename_editor(document, state)
}

/// The one item F2 renames: exactly one renamable candidate among the selected items. The trash
/// pseudo-item is never renamable, so it never blocks a single real selection. `None` otherwise.
/// Precedent: xfdesktop and Plasma desktop (F2 on the sole selected icon), KDE Dolphin (F2 renames
/// the current item only when one item is selected).
pub(crate) fn sole_renamable(
    candidates: impl IntoIterator<Item = (String, bool)>,
) -> Option<String> {
    let mut renamable = candidates
        .into_iter()
        .filter(|(_, renamable)| *renamable)
        .map(|(id, _)| id);
    let first = renamable.next()?;
    renamable.next().is_none().then_some(first)
}

/// F2 target from the desktop selection model.
pub(crate) fn rename_target_for_f2(state: &DesktopState) -> Option<String> {
    sole_renamable(
        state
            .model
            .items()
            .filter(|item| state.selection.selected().contains(&item.id))
            .map(|item| (item.id.clone(), item.kind != DesktopItemKind::TrashPseudo)),
    )
}

pub(crate) fn sync_rename_editor(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(rename) = state.rename.as_ref() else {
        if hidden_write_due(state.rename_hidden_written) {
            state.rename_hidden_written = true;
            let _ = document.visible("desktop-rename", false);
        }
        return Ok(());
    };
    state.rename_hidden_written = false;
    let cells = projected_cells(state);
    // One model scan for both the anchor cell and the work area; each keystroke used to walk
    // the item list twice.
    let (mut anchor, mut bounds) = (state.grid.work_area.origin(), state.grid.work_area);
    if let Some((slot, item)) = state
        .model
        .items()
        .enumerate()
        .find(|(_, item)| item.id == rename.item_id)
    {
        if let Some((output, cell)) = cells.get(slot) {
            anchor = grid_for_output(state, output).cell_to_pixel(*cell);
        }
        bounds = grid_for_output(state, &item.output).work_area;
    }
    // Value plus OK/Cancel on one row.
    let width = 300;
    let height = 44;
    let placed = clamp_menu_anchor(
        bounds,
        Rect::new(anchor.x, anchor.y + 84, width, height),
        (width, height),
    );
    document.position("desktop-rename", placed.x as f32, placed.y as f32)?;
    document.size("desktop-rename", placed.width as f32, placed.height as f32)?;
    document.text_ref("desktop-rename-value", &rename.buffer)?;
    document.visible("desktop-rename", true)?;
    Ok(())
}

/// Longest file name (bytes) the rename editor accepts: the Linux `NAME_MAX`, so a pasted blob cannot
/// grow the buffer (and its per-key redraw) past what any filesystem would take.
const MAX_NAME_BYTES: usize = 255;

pub(crate) fn handle_rename_input(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Borrow the action text: this runs per keystroke and the old clone copied the whole
    // inserted string just to compare and iterate it.
    let text = action.text.as_deref().unwrap_or_default();
    if text == "\n" || text == "\r" {
        return confirm_rename(document, state);
    }
    let Some(rename) = state.rename.as_mut() else {
        return Ok(());
    };
    if text == "\u{8}" || text == "\u{7f}" {
        rename.buffer.pop();
    } else {
        for ch in text.chars() {
            if !ch.is_control() && rename.buffer.len() + ch.len_utf8() <= MAX_NAME_BYTES {
                rename.buffer.push(ch);
            }
        }
    }
    sync_rename_editor(document, state)
}

pub(crate) fn confirm_rename(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(rename) = state.rename.clone() else {
        return Ok(());
    };
    let validated = match validate_rename_name(&rename.buffer) {
        Ok(name) => name,
        Err(error) => {
            rename_failure_counter().increment();
            flamewm_api::diag_eprintln!("desktop: rename rejected: {error:?}; keeping editor open");
            return Ok(());
        }
    };
    // Enter on an unchanged name is a cancel, not a failure: close the editor quietly.
    if rename
        .source_path
        .file_name()
        .and_then(|name| name.to_str())
        == Some(validated.as_str())
    {
        state.rename = None;
        return sync_document(document, state);
    }
    let target = rename
        .source_path
        .parent()
        .map(|parent| parent.join(&validated));
    let Some(target) = target else {
        rename_failure_counter().increment();
        flamewm_api::diag_eprintln!("desktop: rename rejected: no parent; keeping editor open");
        return Ok(());
    };
    if let Err(error) = rename_entry_no_replace(&rename.source_path, &target) {
        rename_failure_counter().increment();
        flamewm_api::diag_eprintln!("desktop: rename failed: {error:?}; keeping editor open");
        return Ok(());
    }
    // The file is renamed on disk from here on. The editor must close whatever the follow-up steps
    // do: keeping it open would leave `source_path` pointing at a file that no longer exists, so a
    // retry could only fail. Follow-up failures are reported, not retried through the editor.
    state.model.migrate_rename(&rename.source_path, &target);
    state.rename = None;
    let mut complete = true;
    if let Err(error) = rescan_desktop(state) {
        complete = false;
        rename_failure_counter().increment();
        flamewm_api::diag_eprintln!(
            "desktop: rename rescan failed: {error:?}; the file was renamed"
        );
    }
    // `sync_document` below repaints every projection, so the launcher-changed flag is not needed.
    let _ = refresh_launchers(state);
    if let Err(error) = LayoutStore::persist(&state.layout_path, state.model.positions()) {
        complete = false;
        rename_failure_counter().increment();
        flamewm_api::diag_eprintln!(
            "desktop: rename persist failed: {error:?}; the file was renamed"
        );
    }
    if complete {
        rename_success_counter().increment();
    }
    state.selection.clear();
    state
        .selection
        .select(target.to_string_lossy().into_owned());
    sync_document(document, state)
}
