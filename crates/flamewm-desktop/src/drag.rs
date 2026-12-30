use super::*;

/// Applies the latest coalesced item-drag pointer once per flush. Motion events only stage the
/// position, so a fast drag never reprojects the ghost chrome per input event.
pub(super) fn apply_pending_motion(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some((x, y)) = state.drag_pending.take() else {
        return Ok(());
    };
    show_drag_ghost(document, state, x, y)
}

pub(super) fn show_drag_ghost(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    x: f32,
    y: f32,
) -> Result<(), String> {
    // Read the scale through a shared borrow: cloning the ghost's output id here allocated once per
    // pointer flush for the whole drag.
    let Some(scale) = state
        .drag_ghost
        .as_ref()
        .map(|ghost| grid_for_output(state, &ghost.output).visual_scale_percent())
    else {
        return Ok(());
    };
    let Some(ghost) = state.drag_ghost.as_mut() else {
        return Ok(());
    };
    let factor = f32::from(scale) / 100.0;
    let first_show = !ghost.chrome_projected;
    let gx = x - ghost.offset_x;
    let gy = y - ghost.offset_y;
    ghost.visible = true;
    state.drag_ghost_hidden_written = false;
    document.position("desktop-drag-ghost", gx, gy)?;
    if !first_show {
        drag_ghost_motion_counter().increment();
        return Ok(());
    }
    drag_ghost_show_counter().increment();
    let kind = ghost.kind;
    let count = ghost.count.max(1);
    document.position("desktop-drag-ghost-icon", 18.0 * factor, 5.0 * factor)?;
    document.size("desktop-drag-ghost-icon", 44.0 * factor, 44.0 * factor)?;
    let [line1, line2] = flamewm_desktop_core::presentation::desktop_label_lines(
        &ghost.label,
        76.0 * factor,
        13.0 * factor,
    );
    document.size(
        "desktop-drag-ghost",
        projection::DESKTOP_TILE_WIDTH * factor,
        projection::DESKTOP_TILE_HEIGHT * factor,
    )?;
    document.position("desktop-drag-ghost-label", 2.0 * factor, 52.0 * factor)?;
    document.size("desktop-drag-ghost-label", 76.0 * factor, 30.0 * factor)?;
    for id in ["desktop-drag-ghost-label-1", "desktop-drag-ghost-label-2"] {
        document.size(id, 76.0 * factor, 15.0 * factor)?;
        document.font_size(id, 13.0 * factor)?;
    }
    document.size("desktop-drag-ghost-count", 18.0 * factor, 18.0 * factor)?;
    document.font_size("desktop-drag-ghost-count", 11.0 * factor)?;
    document.text("desktop-drag-ghost-label-1", line1)?;
    document.text("desktop-drag-ghost-label-2", line2)?;
    document.text("desktop-drag-ghost-count", format!("{count}"))?;
    document.visible("desktop-drag-ghost-count", ghost.count > 1)?;
    document.visible("desktop-drag-ghost", true)?;
    // During a drag the *single* visible item follows the pointer. The
    // originals retain their model/layout slots and are restored on release;
    // leaving them painted makes the drag appear frozen at its start cell.
    // Hiding is a one-time transition: repeated flushes keep them hidden.
    set_source_tiles_visible(document, state.model.items(), &ghost.source_ids, false)?;
    ghost.sources_hidden = true;
    ghost.chrome_projected = true;
    // Resolve the icon from the warm cache once; a miss stays on the fallback
    // and `sync_drag_ghost` swaps in the drained raster later.
    let resolved = projection::project_drag_ghost_icon_scaled(
        document,
        &mut state.icons,
        kind,
        ghost.icon_override.as_deref(),
        scale,
    )?;
    ghost.icon_resolved = resolved;
    Ok(())
}

pub(super) fn sync_drag_ghost(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(ghost) = state.drag_ghost.as_ref().filter(|ghost| ghost.visible) else {
        if !hidden_write_due(state.drag_ghost_hidden_written) {
            return Ok(());
        }
        state.drag_ghost_hidden_written = true;
        return document.visible("desktop-drag-ghost", false);
    };
    // Keep source tiles hidden for every visible ghost, including while its icon is still
    // unresolved: a slot sync (theme change, mid-drag re-projection) may have re-shown them.
    // The hide is one-shot per ghost; a steady drag does not rewrite every slot on each flush.
    let (hide_due, idle) = (
        hidden_write_due(ghost.sources_hidden),
        !ghost.chrome_projected || ghost.icon_resolved,
    );
    if hide_due {
        set_source_tiles_visible(document, state.model.items(), &ghost.source_ids, false)?;
        if let Some(ghost) = state.drag_ghost.as_mut() {
            ghost.sources_hidden = true;
        }
    }
    if idle {
        // Nothing left to project (or the chrome was not fully shown).
        return Ok(());
    }
    let Some(scale) = state
        .drag_ghost
        .as_ref()
        .map(|ghost| grid_for_output(state, &ghost.output).visual_scale_percent())
    else {
        return Ok(());
    };
    let Some(ghost) = state.drag_ghost.as_mut() else {
        return Ok(());
    };
    let kind = ghost.kind;
    // Only one swap is possible per raster, and a miss must stay free: re-running the fade and
    // upload every flush made an unresolvable drag icon (unknown theme name) cost an RGBA upload
    // per frame for the whole drag. Wait for the drained raster instead.
    let key = projection::ParallelIconService::icon_key_scaled(
        kind,
        ghost.icon_override.as_deref(),
        scale,
    );
    if state.icons.cached(&key).is_some() {
        ghost.icon_resolved = projection::project_drag_ghost_icon_scaled(
            document,
            &mut state.icons,
            kind,
            ghost.icon_override.as_deref(),
            scale,
        )?;
    }
    Ok(())
}

/// Hides or restores the tiles that are being dragged, keyed by item id.
fn set_source_tiles_visible<'a>(
    document: &mut impl UiDocumentAccess,
    items: impl Iterator<Item = &'a flamewm_desktop_core::model::DesktopItem>,
    source_ids: &[String],
    visible: bool,
) -> Result<(), String> {
    // One set lookup per item instead of a linear scan of the source ids for every slot; this
    // runs on each flush while a dragged icon is unresolved.
    let sources: BTreeSet<&str> = source_ids.iter().map(String::as_str).collect();
    for (index, item) in items.take(SLOT_COUNT).enumerate() {
        if sources.contains(item.id.as_str()) {
            document.visible(projection::item_slot_id(index), visible)?;
        }
    }
    Ok(())
}

pub(super) fn hide_drag_ghost(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    state.drag_pending = None;
    if let Some(ghost) = state.drag_ghost.take() {
        set_source_tiles_visible(document, state.model.items(), &ghost.source_ids, true)?;
    }
    // Best effort: count node may not exist in the compiled
    // document; the ghost id itself is authoritative for visibility.
    let _ = document.visible("desktop-drag-ghost-count", false);
    document.visible("desktop-drag-ghost", false)
}

pub(super) fn commit_item_drag(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    drag: &ItemDrag,
    x: f32,
    y: f32,
) -> Result<(), String> {
    let selected_ids = drag
        .originals
        .iter()
        .map(|item| item.id.as_str())
        .collect::<BTreeSet<_>>();
    let anchor = drag
        .originals
        .iter()
        .find(|item| item.id == drag.anchor_id)
        .ok_or_else(|| "drag anchor disappeared".to_owned())?;
    let anchor_output = live_output(state, &anchor.output);
    let anchor_grid = grid_for_output(state, &anchor_output);
    let delta = drag_cell_delta(
        x - drag.start_x,
        y - drag.start_y,
        anchor_grid.cell_width,
        anchor_grid.cell_height,
    );
    let mut updates = BTreeMap::new();
    let projected = projected_cells(state);
    // Resolve each item's live output once. The old loops re-resolved (and cloned) it for
    // every original per output and for every model item per output.
    let original_outputs = drag
        .originals
        .iter()
        .map(|item| live_output(state, &item.output))
        .collect::<Vec<_>>();
    let item_outputs = state
        .model
        .items()
        .map(|item| live_output(state, &item.output))
        .collect::<Vec<_>>();
    let drag_outputs = original_outputs.iter().cloned().collect::<BTreeSet<_>>();
    for output in drag_outputs {
        let selected = drag
            .originals
            .iter()
            .zip(&original_outputs)
            .filter(|(_, item_output)| **item_output == output)
            .map(|(item, _)| DragItem {
                id: item.id.clone(),
                cell: item.drag_cell,
            })
            .collect::<Vec<_>>();
        let occupied = state
            .model
            .items()
            .enumerate()
            .filter(|(_, item)| !selected_ids.contains(item.id.as_str()))
            .filter(|(slot, _)| item_outputs[*slot] == output)
            .map(|(slot, _)| projected[slot].1)
            .collect::<BTreeSet<_>>();
        if let Ok(output_updates) =
            group_drag_transaction(&selected, &occupied, delta, grid_for_output(state, &output))
        {
            updates.extend(output_updates);
        } else {
            sync_document(document, state)?;
            return Ok(());
        }
    }

    for original in &drag.originals {
        if let Some(cell) = updates.get(&original.id).copied() {
            state.model.set_position(
                original.path.clone(),
                StoredPosition {
                    output: live_output(state, &original.output),
                    cell,
                },
            );
        }
    }
    // A drop only moves stored positions, so place the held listing again instead of rereading the
    // directory; the watcher owns filesystem changes.
    state.model.reposition(
        &state.directory,
        &state.default_output,
        &state.output_grids,
        state.grid,
    );
    refresh_launchers(state);
    if let Err(error) = LayoutStore::persist(&state.layout_path, state.model.positions()) {
        let restore_error = restore_original_positions(state, drag).err();
        sync_document(document, state)?;
        return Err(match restore_error {
            Some(restore_error) => format!("{error:?}; restore failed: {restore_error}"),
            None => format!("{error:?}"),
        });
    }
    sync_document(document, state)
}

fn restore_original_positions(state: &mut DesktopState, drag: &ItemDrag) -> Result<(), String> {
    for original in &drag.originals {
        state.model.set_position(
            original.path.clone(),
            StoredPosition {
                output: original.output.clone(),
                cell: original.cell,
            },
        );
    }
    rescan_desktop(state)
}
