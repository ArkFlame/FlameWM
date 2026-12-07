use super::*;
use crate::entry::settings_values::{accent_color, percent_alpha, setting_percent};

/// One model item's rubber target, frozen at gesture start. `slot` is the visual node id
/// (`desktop-item-{index}`), formatted once here instead of on every toggle.
pub(super) struct RubberItem {
    slot: &'static str,
    id: String,
    rect: Rect,
}

/// Projects every item once; the rubber gesture then tests against these frozen rects.
pub(super) fn rubber_snapshot(state: &DesktopState) -> Vec<RubberItem> {
    let cells = projected_cells(state);
    let mut items = Vec::with_capacity(cells.len());
    // Items are laid out output by output; resolve the grid once per run instead of once
    // per item.
    let mut last_output: Option<OutputId> = None;
    let mut last_grid = state.grid;
    for (index, (item, (output, cell))) in state.model.items().zip(&cells).enumerate() {
        let grid = if last_output.as_ref() == Some(output) {
            last_grid
        } else {
            let grid = grid_for_output(state, output);
            last_output = Some(output.clone());
            last_grid = grid;
            grid
        };
        let point = grid.cell_to_pixel(*cell);
        items.push(RubberItem {
            slot: projection::item_slot_id(index),
            id: item.id.clone(),
            rect: Rect::new(point.x, point.y, grid.cell_width, grid.cell_height),
        });
    }
    items
}

pub(super) fn rubber_bounds(state: &DesktopState) -> Rect {
    state
        .selection_output
        .as_ref()
        .map_or(state.grid.work_area, |output| {
            grid_for_output(state, output).work_area
        })
}

/// Deselects ids that no longer have a frozen rubber item (the item was removed mid-gesture).
pub(super) fn drop_missing_selected(selection: &mut SelectionModel, items: &[RubberItem]) {
    let live: BTreeSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
    let stale: Vec<String> = selection
        .selected()
        .iter()
        .filter(|id| !live.contains(id.as_str()))
        .cloned()
        .collect();
    for id in &stale {
        selection.deselect(id);
    }
}

pub(super) fn end_rubber_gesture(state: &mut DesktopState) {
    state.selection_start = None;
    state.rubber_pending = None;
    state.selection_output = None;
    state.selection.clear_rubber();
    state.rubber_items.clear();
}

/// Moves the selection to `rubber`'s hit set by flipping only the items whose membership
/// changed (symmetric difference against the current selection). `on_toggle(slot, selected)`
/// runs once per changed item and is the only place visuals are mutated.
fn diff_rubber_hits(
    items: &[RubberItem],
    selection: &mut SelectionModel,
    rubber: Rect,
    mut on_toggle: impl FnMut(&str, bool) -> Result<(), String>,
) -> Result<(), String> {
    for item in items {
        let hit = item.rect.intersects(rubber);
        if hit == selection.selected().contains(&item.id) {
            continue;
        }
        if hit {
            selection.select(item.id.clone());
        } else {
            selection.deselect(&item.id);
        }
        on_toggle(item.slot, hit)?;
    }
    Ok(())
}

pub(super) fn apply_rubber_hits(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    rubber: Rect,
) -> Result<(), String> {
    // Style is resolved only for items that actually toggle, not once per motion.
    let settings = &state.settings;
    diff_rubber_hits(
        &state.rubber_items,
        &mut state.selection,
        rubber,
        |slot, selected| {
            let (fill_alpha, accent) = selection_style(settings);
            sync_item_selection(document, slot, selected, fill_alpha, accent)
        },
    )
}

fn selection_style(settings: &SettingsSnapshot) -> (u8, UiColor) {
    (
        percent_alpha(setting_percent(settings, "DesktopSelectionFillOpacity", 20)),
        accent_color(settings),
    )
}

fn sync_item_selection(
    document: &mut impl UiDocumentAccess,
    slot: &str,
    selected: bool,
    fill_alpha: u8,
    accent: UiColor,
) -> Result<(), String> {
    if selected {
        document.background(
            slot,
            UiColor {
                a: fill_alpha,
                ..accent
            },
        )?;
        document.border(slot, UiColor { a: 0xdd, ..accent })
    } else {
        document.background_clear(slot)?;
        document.border_clear(slot)
    }
}

/// Repaints the selected-tile chrome only for items whose selection state changed, or every
/// selected tile when the selection style changed. A sync whose inputs equal the last projected
/// snapshot issues no document writes and clones nothing.
pub(super) fn sync_selection_visuals(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let (fill_alpha, accent) = selection_style(&state.settings);
    let previous = std::mem::take(&mut state.selection_visuals);
    let style_changed = previous
        .as_ref()
        .is_none_or(|projected| projected.fill_alpha != fill_alpha || projected.accent != accent);
    if !style_changed
        && previous
            .as_ref()
            .is_some_and(|projected| projected.selected == *state.selection.selected())
    {
        state.selection_visuals = previous;
        return Ok(());
    }
    // First pass has no snapshot: rewrite every slot so the template's initial state is not
    // trusted, exactly like the previous unconditional pass.
    let first_pass = previous.is_none();
    for (index, item) in state.model.items().enumerate() {
        let selected = state.selection.selected().contains(&item.id);
        let was_selected = previous
            .as_ref()
            .is_some_and(|projected| projected.selected.contains(&item.id));
        if !first_pass && selected == was_selected && !(selected && style_changed) {
            continue;
        }
        let slot = projection::item_slot_id(index);
        sync_item_selection(document, slot, selected, fill_alpha, accent)?;
    }
    let selected_now = state.selection.selected().clone();
    state.selection_visuals = Some(SelectionVisuals {
        fill_alpha,
        accent,
        selected: selected_now,
    });
    Ok(())
}

/// Shows `overlay` at its rect, or hides the overlay for `None`. Setters run only on change.
pub(super) fn set_selection_overlay(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    overlay: Option<Rect>,
) -> Result<(), String> {
    if state.selection_overlay == overlay {
        return Ok(());
    }
    match overlay {
        Some(rect) => {
            if state.selection_overlay.is_none() {
                document.visible("desktop-selection", true)?;
            }
            document.position("desktop-selection", rect.x as f32, rect.y as f32)?;
            document.size("desktop-selection", rect.width as f32, rect.height as f32)?;
        }
        None => document.visible("desktop-selection", false)?,
    }
    state.selection_overlay = overlay;
    Ok(())
}

pub(super) fn normalized_selection_rect(start: Point, end: Point, bounds: Rect) -> Rect {
    let start_x = start.x.clamp(bounds.x, bounds.right().saturating_sub(1));
    let start_y = start.y.clamp(bounds.y, bounds.bottom().saturating_sub(1));
    let end_x = end.x.clamp(bounds.x, bounds.right().saturating_sub(1));
    let end_y = end.y.clamp(bounds.y, bounds.bottom().saturating_sub(1));
    Rect::new(
        start_x.min(end_x),
        start_y.min(end_y),
        (start_x - end_x).unsigned_abs().max(1) as i32,
        (start_y - end_y).unsigned_abs().max(1) as i32,
    )
}

#[cfg(test)]
mod rubber_tests {
    use super::*;

    fn grid_items() -> Vec<RubberItem> {
        (0_usize..100)
            .map(|i| RubberItem {
                slot: projection::item_slot_id(i),
                id: format!("item-{i:03}"),
                rect: Rect::new(((i % 10) * 20) as _, ((i / 10) * 20) as _, 16, 16),
            })
            .collect()
    }

    #[test]
    fn rubber_motion_matches_full_hit_test_and_toggles_only_changed_items() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        let (mut toggles, mut expected_toggles) = (0usize, 0usize);
        let mut no_op_toggles = 0usize;

        // 100 no-op motions at one rect: the hit set is stable, so nothing toggles.
        let still = Rect::new(0, 0, 50, 50);
        diff_rubber_hits(&items, &mut selection, still, |_, _| Ok(())).expect("settle");
        let mut previous = selection.selected().clone();
        for _ in 0..100 {
            diff_rubber_hits(&items, &mut selection, still, |_, _| {
                no_op_toggles += 1;
                Ok(())
            })
            .expect("no-op step");
        }
        assert_eq!(no_op_toggles, 0);

        // 100 moving steps: the sweep crosses items in and out of the rubber band.
        for step in 0..100 {
            let rubber = Rect::new(step * 2, 0, 50, 200);
            let mut reference = SelectionModel::default();
            reference.set_rubber(rubber);
            let expected =
                reference.hit_test(items.iter().map(|item| (item.id.as_str(), item.rect)));
            expected_toggles += expected.symmetric_difference(&previous).count();
            previous = expected.clone();

            diff_rubber_hits(&items, &mut selection, rubber, |_, _| {
                toggles += 1;
                Ok(())
            })
            .expect("moving step");
            assert_eq!(selection.selected(), &expected, "step {step}");
        }
        assert_eq!(toggles, expected_toggles);
        assert!(toggles > 0);
        eprintln!(
            "BENCH rubber_motion_toggles={toggles} rubber_motion_expected_toggles={expected_toggles} rubber_noop_toggles={no_op_toggles}"
        );
    }

    #[test]
    fn rubber_motion_does_not_project_cells_per_motion() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        let before = PROJECTED_CELLS_CALLS.with(std::cell::Cell::get);
        for step in 0..100 {
            let rubber = Rect::new(step * 2, 0, 50, 200);
            diff_rubber_hits(&items, &mut selection, rubber, |_, _| Ok(())).expect("motion");
        }
        assert_eq!(PROJECTED_CELLS_CALLS.with(std::cell::Cell::get), before);
    }

    #[test]
    fn rubber_refresh_drops_selection_of_items_removed_mid_gesture() {
        let items = grid_items();
        let mut selection = SelectionModel::default();
        selection.select("item-001");
        selection.select("item-002");
        selection.select("removed-item");
        // The refreshed snapshot no longer contains "removed-item".
        drop_missing_selected(&mut selection, &items);
        assert_eq!(
            selection
                .selected()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["item-001", "item-002"]
        );
    }
}
