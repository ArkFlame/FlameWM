//! Output geometry and the projected-cell cache: the root surface, per-output grids,
//! pointer-to-output mapping and panel subtraction. Moved verbatim from `main.rs`.

use super::*;
use flamewm_api::panels::{PanelEdge, PanelsSnapshot};
use std::borrow::Cow;

/// Root geometry comes from the actual X root through the X11 runtime owner.
/// The root-sized surface paints wallpaper under panels; per-output grids subtract panel geometry.
/// The desktop surface spans the whole root at origin 0,0 so the wallpaper paints under panels
/// and struts. Icon layout and selection stay in the work area (`GridConfig::work_area`).
pub(super) fn desktop_surface_rect(root_width: u32, root_height: u32) -> Rect {
    Rect::new(0, 0, root_width.max(1) as i32, root_height.max(1) as i32)
}

/// The surface for a live root extent, or `None` when the current surface already matches it.
/// Pure gate for the RandR/root `ConfigureNotify` path: the caller resizes the window, retargets
/// the wallpaper canvas and reprojects the grid only when this returns `Some`.
pub(super) fn surface_after_root_resize(
    current: Rect,
    root_width: u32,
    root_height: u32,
) -> Option<Rect> {
    let next = desktop_surface_rect(root_width, root_height);
    (next != current).then_some(next)
}

pub(super) fn resolve_output_layout(
    surface: Rect,
    entry_scale_percent: u16,
) -> (
    Vec<(OutputId, Rect)>,
    BTreeMap<OutputId, GridConfig>,
    OutputId,
) {
    let outputs = control_client()
        .and_then(|client| {
            match client.call_with_timeout(
                &ControlRequest::GetDisplays,
                std::time::Duration::from_secs(2),
            ) {
                Ok(ControlResponse::Displays(snapshot)) => Ok(snapshot
                    .outputs
                    .into_iter()
                    .filter(|output| output.connected)
                    .collect::<Vec<_>>()),
                Ok(response) => Err(format!("GetDisplays returned {response:?}")),
                Err(error) => Err(error.message),
            }
        })
        .unwrap_or_else(|error| {
            flamewm_api::diag_eprintln!(
                "desktop: degraded monitor geometry: {error}; using full root geometry"
            );
            Vec::new()
        });
    let scales = outputs
        .iter()
        .map(|output| (output.id.clone(), output.shell_scale_percent))
        .collect::<BTreeMap<_, _>>();
    let raw = outputs
        .iter()
        .map(|output| (output.id.clone(), output.geometry, output.primary))
        .collect::<Vec<_>>();
    let (mut geometries, origin_x, origin_y) = normalize_outputs(&raw, surface);
    let default_output = outputs
        .iter()
        .find(|output| output.primary && geometries.iter().any(|(id, _)| id == &output.id))
        .map(|output| output.id.clone())
        .or_else(|| geometries.first().map(|(id, _)| id.clone()))
        .unwrap_or_else(|| OutputId::new("default"));
    if geometries.is_empty() {
        geometries.push((default_output.clone(), surface));
    }
    let panels = match panel_geometries() {
        Ok(panels) => panels,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "desktop: degraded work areas: {error}; using monitor bounds"
            );
            Vec::new()
        }
    };
    let panels = panels
        .into_iter()
        .map(|(id, rect)| {
            (
                id,
                Rect::new(
                    rect.x.saturating_sub(origin_x),
                    rect.y.saturating_sub(origin_y),
                    rect.width,
                    rect.height,
                ),
            )
        })
        .collect::<Vec<_>>();
    let grids = grids_for_outputs(&geometries, &panels, &scales, entry_scale_percent);
    (geometries, grids, default_output)
}

pub(super) fn grids_for_outputs(
    outputs: &[(OutputId, Rect)],
    panels: &[(OutputId, Rect)],
    scales: &BTreeMap<OutputId, u16>,
    entry_scale_percent: u16,
) -> BTreeMap<OutputId, GridConfig> {
    outputs
        .iter()
        .map(|(output, geometry)| {
            let area = panels
                .iter()
                .filter(|(panel_output, _)| panel_output == output)
                .fold(*geometry, |area, (_, panel)| {
                    subtract_panel_strip(area, *panel)
                });
            (
                output.clone(),
                GridConfig::compute_with_entry_scale(
                    area,
                    scales.get(output).copied().unwrap_or(100),
                    entry_scale_percent,
                ),
            )
        })
        .collect()
}

/// Factor from monitor units to surface pixels. A scaled Wayland session reports monitors in
/// logical units while this XWayland surface spans device pixels; on X11 both already match.
fn surface_factor(raw: &[(OutputId, Rect, bool)], surface: Rect) -> f64 {
    let left = raw.iter().map(|(_, rect, _)| rect.x).min().unwrap_or(0);
    let top = raw.iter().map(|(_, rect, _)| rect.y).min().unwrap_or(0);
    let right = raw
        .iter()
        .map(|(_, rect, _)| rect.right())
        .max()
        .unwrap_or(0);
    let bottom = raw
        .iter()
        .map(|(_, rect, _)| rect.bottom())
        .max()
        .unwrap_or(0);
    let x = f64::from(surface.width) / f64::from(right.saturating_sub(left).max(1));
    let y = f64::from(surface.height) / f64::from(bottom.saturating_sub(top).max(1));
    if x > 1.01 && (x - y).abs() < 0.01 {
        x
    } else {
        1.0
    }
}

pub(super) fn normalize_outputs(
    raw: &[(OutputId, Rect, bool)],
    surface: Rect,
) -> (Vec<(OutputId, Rect)>, i32, i32) {
    let factor = surface_factor(raw, surface);
    let px = |value: i32| (f64::from(value) * factor).round() as i32;
    let raw = raw
        .iter()
        .map(|(id, r, primary)| {
            let (x, y) = (px(r.x), px(r.y));
            let rect = Rect::new(x, y, px(r.right()) - x, px(r.bottom()) - y);
            (id.clone(), rect, *primary)
        })
        .collect::<Vec<_>>();
    let origin_x = raw.iter().map(|(_, rect, _)| rect.x).min().unwrap_or(0);
    let origin_y = raw.iter().map(|(_, rect, _)| rect.y).min().unwrap_or(0);
    let outputs = raw
        .iter()
        .filter_map(|(id, rect, _)| {
            Rect::new(
                rect.x.saturating_sub(origin_x),
                rect.y.saturating_sub(origin_y),
                rect.width,
                rect.height,
            )
            .intersection(surface)
            .map(|rect| (id.clone(), rect))
        })
        .collect();
    (outputs, origin_x, origin_y)
}

pub(super) fn grid_for_output(state: &DesktopState, output: &OutputId) -> GridConfig {
    state
        .output_grids
        .get(output)
        .copied()
        .unwrap_or(state.grid)
}

/// The output an item lays out on: its own output while it is still connected, else the default.
pub(super) fn live_output(state: &DesktopState, output: &OutputId) -> OutputId {
    if state.output_grids.contains_key(output) {
        output.clone()
    } else {
        state.default_output.clone()
    }
}

fn output_at(state: &DesktopState, point: Point) -> OutputId {
    output_at_in(&state.output_geometries, &state.default_output, point)
}

pub(super) fn output_at_in(
    outputs: &[(OutputId, Rect)],
    fallback: &OutputId,
    point: Point,
) -> OutputId {
    outputs
        .iter()
        .find(|(_, rect)| rect.contains(point))
        .or_else(|| {
            outputs.iter().min_by_key(|(_, rect)| {
                let x = point
                    .x
                    .clamp(rect.x, rect.right().saturating_sub(1).max(rect.x));
                let y = point
                    .y
                    .clamp(rect.y, rect.bottom().saturating_sub(1).max(rect.y));
                (i64::from(point.x) - i64::from(x)).pow(2)
                    + (i64::from(point.y) - i64::from(y)).pow(2)
            })
        })
        .map_or_else(|| fallback.clone(), |(id, _)| id.clone())
}

pub(super) fn pointer_on_output(state: &DesktopState, x: f32, y: f32) -> (OutputId, Point) {
    let raw = Point::new(x.round() as i32, y.round() as i32);
    let output = output_at(state, raw);
    let point = pointer_point_for_grid(raw, grid_for_output(state, &output));
    (output, point)
}

pub(super) fn pointer_point_for_grid(point: Point, grid: GridConfig) -> Point {
    let bounds = grid.work_area;
    Point::new(
        point
            .x
            .clamp(bounds.x, bounds.right().saturating_sub(1).max(bounds.x)),
        point
            .y
            .clamp(bounds.y, bounds.bottom().saturating_sub(1).max(bounds.y)),
    )
}

#[cfg(test)]
thread_local! {
    pub(super) static PROJECTED_CELLS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `projected_cells` output plus every input it reads: the model item outputs and cells,
/// `output_grids`, `default_output` and the fallback `grid`. Reuse is gated by comparing
/// these inputs against live state, so no mutation path needs to invalidate it.
pub(super) struct ProjectedCellsCache {
    pub(super) grid: GridConfig,
    pub(super) output_grids: BTreeMap<OutputId, GridConfig>,
    pub(super) default_output: OutputId,
    pub(super) items: Vec<(OutputId, Cell)>,
    pub(super) cells: Vec<(OutputId, Cell)>,
}

impl ProjectedCellsCache {
    pub(super) fn capture(state: &DesktopState) -> Self {
        Self {
            grid: state.grid,
            output_grids: state.output_grids.clone(),
            default_output: state.default_output.clone(),
            items: state
                .model
                .items()
                .map(|item| (item.output.clone(), item.cell))
                .collect(),
            cells: projected_cells(state),
        }
    }

    pub(super) fn matches(&self, state: &DesktopState) -> bool {
        if self.grid != state.grid
            || self.default_output != state.default_output
            || self.output_grids != state.output_grids
        {
            return false;
        }
        let mut live = state.model.items();
        self.items.iter().all(|(output, cell)| {
            live.next()
                .is_some_and(|item| *output == item.output && *cell == item.cell)
        }) && live.next().is_none()
    }

    /// Projected cells from the cache while it still matches live state, else a fresh
    /// projection. Read-only callers (rubber freeze, drag anchors) reuse the per-sync layout
    /// instead of recomputing it.
    pub(super) fn cells_current(state: &DesktopState) -> Cow<'_, [(OutputId, Cell)]> {
        state
            .projected_cache
            .as_ref()
            .filter(|cache| cache.matches(state))
            .map_or_else(
                || Cow::Owned(projected_cells(state)),
                |cache| Cow::Borrowed(cache.cells.as_slice()),
            )
    }
}

/// Projected `(output, cell)` for every model item, aligned by index with
/// `state.model.items()` (so `cells[i]` belongs to the i-th item).
pub(super) fn projected_cells(state: &DesktopState) -> Vec<(OutputId, Cell)> {
    #[cfg(test)]
    PROJECTED_CELLS_CALLS.with(|calls| calls.set(calls.get() + 1));
    let items: Vec<(&OutputId, Cell)> = state
        .model
        .items()
        .map(|item| (&item.output, item.cell))
        .collect();
    place_projected_cells(
        &items,
        &state.output_grids,
        state.grid,
        &state.default_output,
    )
}

/// Placement behind `projected_cells`. An item on a connected output takes its stored cell, or
/// the clamp of it past the grid edge. A past-edge cell (a full grid's overflow cell, or a shrunk
/// grid) takes the clamp only when no in-grid item holds it, else the first free cell, so it never
/// stacks on an in-grid item. An item on a missing output goes to the first free cell of the
/// default output.
fn place_projected_cells(
    items: &[(&OutputId, Cell)],
    grids: &BTreeMap<OutputId, GridConfig>,
    default_grid: GridConfig,
    default_output: &OutputId,
) -> Vec<(OutputId, Cell)> {
    let grid_of = |output: &OutputId| grids.get(output).copied().unwrap_or(default_grid);
    let mut result: Vec<Option<(OutputId, Cell)>> = vec![None; items.len()];
    let mut occupied = BTreeMap::<OutputId, BTreeSet<Cell>>::new();
    // Past-edge cells wait until every in-grid cell is placed.
    let mut past_edge = Vec::new();
    for (slot, &(output, cell)) in items.iter().enumerate() {
        if !grids.contains_key(output) {
            continue;
        }
        let grid = grid_of(output);
        let clamped = grid.clamp_cell(cell);
        if clamped == cell {
            occupied.entry(output.clone()).or_default().insert(clamped);
            result[slot] = Some((output.clone(), clamped));
        } else {
            past_edge.push((slot, output, cell, grid));
        }
    }
    for (slot, output, cell, grid) in past_edge {
        let taken = occupied.entry(output.clone()).or_default();
        let clamped = grid.clamp_cell(cell);
        let placed = if taken.contains(&clamped) {
            flamewm_desktop_core::model::first_free(taken, grid)
        } else {
            clamped
        };
        taken.insert(placed);
        result[slot] = Some((output.clone(), placed));
    }
    let fallback_grid = grid_of(default_output);
    for (slot, &(output, _)) in items.iter().enumerate() {
        if grids.contains_key(output) {
            continue;
        }
        let cells = occupied.entry(default_output.clone()).or_default();
        let cell = flamewm_desktop_core::model::first_free(cells, fallback_grid);
        cells.insert(cell);
        result[slot] = Some((default_output.clone(), cell));
    }
    result
        .into_iter()
        .map(|entry| {
            // Both passes fill every slot; a missing entry still yields a valid cell
            // on the fallback output instead of panicking the desktop.
            entry.unwrap_or_else(|| (default_output.clone(), Cell::new(0, 0)))
        })
        .collect()
}

#[cfg(test)]
mod projected_cells_tests {
    use super::*;

    #[test]
    fn past_edge_overflow_cell_never_stacks_on_an_in_grid_cell() {
        // 192x96 work area at the 96 px cell: exactly two cells, (0,0) and (1,0).
        let grid = GridConfig::compute(Rect::new(0, 0, 192, 96), 100);
        assert_eq!((grid.columns, grid.rows), (2, 1));
        let default = OutputId::new("default");
        let grids = BTreeMap::from([(default.clone(), grid)]);
        // The first item is the full grid's overflow cell; its clamp (1,0) is held in-grid by
        // the second item, so it moves to its own overflow cell instead of stacking.
        let items = [
            (&default, Cell::new(2, 0)),
            (&default, Cell::new(1, 0)),
            (&default, Cell::new(0, 0)),
        ];
        let cells: Vec<Cell> = place_projected_cells(&items, &grids, grid, &default)
            .into_iter()
            .map(|(_, cell)| cell)
            .collect();
        assert_eq!(
            cells,
            vec![Cell::new(2, 0), Cell::new(1, 0), Cell::new(0, 0)]
        );
    }

    #[test]
    fn past_edge_cell_takes_its_clamp_when_no_in_grid_item_holds_it() {
        let grid = GridConfig::compute(Rect::new(0, 0, 192, 96), 100);
        let default = OutputId::new("default");
        let grids = BTreeMap::from([(default.clone(), grid)]);
        let items = [(&default, Cell::new(5, 0))];
        let cells = place_projected_cells(&items, &grids, grid, &default);
        assert_eq!(cells, vec![(default, Cell::new(1, 0))]);
    }
}

/// Layout-relevant projection of a panels snapshot: each visible panel's output, edge and bar
/// rect. Task entries, pins and revisions are absent, so task-strip churn leaves it unchanged.
pub(super) fn panel_layout_key(snapshot: &PanelsSnapshot) -> Vec<(OutputId, PanelEdge, Rect)> {
    snapshot
        .panels
        .iter()
        .filter(|panel| panel.visible)
        .map(|panel| (panel.output.clone(), panel.edge, panel.geometry))
        .collect()
}

/// Remembers the last panel layout key seen on the signal path. The UI thread re-resolves the
/// output layout only when a snapshot changes that key, or when none has been seen yet.
#[derive(Default)]
pub(super) struct PanelLayoutGate {
    last: Option<Vec<(OutputId, PanelEdge, Rect)>>,
}

impl PanelLayoutGate {
    /// True when the snapshot changes the layout key (or is the first one seen).
    pub(super) fn observe(&mut self, snapshot: &PanelsSnapshot) -> bool {
        // Compare against the stored key in place: task-strip churn re-sends the whole snapshot
        // many times per second, and building a fresh key Vec before the compare allocated on
        // every one of those unchanged signals.
        let unchanged = self.last.as_ref().is_some_and(|last| {
            let mut live = snapshot.panels.iter().filter(|panel| panel.visible);
            last.iter().all(|(output, edge, rect)| {
                live.next().is_some_and(|panel| {
                    panel.output == *output && panel.edge == *edge && panel.geometry == *rect
                })
            }) && live.next().is_none()
        });
        if unchanged {
            return false;
        }
        self.last = Some(panel_layout_key(snapshot));
        true
    }
}

fn panel_geometries() -> Result<Vec<(OutputId, Rect)>, String> {
    let client = ControlClient::connect(BusKind::Session).map_err(|error| format!("{error:?}"))?;
    match client.call_with_timeout(
        &ControlRequest::GetPanels,
        std::time::Duration::from_secs(2),
    ) {
        Ok(ControlResponse::Panels(snapshot)) => Ok(panel_layout_key(&snapshot)
            .into_iter()
            .map(|(output, _, geometry)| (output, geometry))
            .collect()),
        Ok(response) => Err(format!("GetPanels returned {response:?}")),
        Err(error) => Err(error.message),
    }
}

pub(super) fn subtract_panel_strip(mut area: Rect, panel: Rect) -> Rect {
    let Some(intersection) = area.intersection(panel) else {
        return area;
    };
    if intersection.width >= area.width.saturating_sub(16) {
        if intersection.y <= area.y + area.height / 2 {
            let bottom = intersection.y + intersection.height;
            let shift = bottom - area.y;
            if shift > 0 && shift < area.height {
                area.y = bottom;
                area.height -= shift;
            }
        } else {
            let height = intersection.y - area.y;
            if height > 0 {
                area.height = height;
            }
        }
        return area;
    }
    if intersection.height >= area.height.saturating_sub(16) {
        if intersection.x <= area.x + area.width / 2 {
            let right = intersection.x + intersection.width;
            let shift = right - area.x;
            if shift > 0 && shift < area.width {
                area.x = right;
                area.width -= shift;
            }
        } else {
            let width = intersection.x - area.x;
            if width > 0 {
                area.width = width;
            }
        }
    }
    area
}

#[cfg(test)]
mod panel_gate_tests {
    use super::*;
    use flamewm_api::panels::{PanelSnapshot, PanelsSnapshot, TaskEntry, TaskEntryKind};
    use flamewm_api::{DesktopAppId, TaskEntryId};

    fn panel(edge: PanelEdge) -> PanelSnapshot {
        PanelSnapshot {
            output: OutputId::new("DP-1"),
            edge,
            logical_size: 40,
            visible: true,
            geometry: Rect::new(0, 1040, 1920, 40),
            window: Rect::new(0, 1040, 1920, 40),
        }
    }

    fn snapshot(edge: PanelEdge, tasks: usize) -> PanelsSnapshot {
        PanelsSnapshot {
            revision: tasks as u64,
            panels: vec![panel(edge)],
            tasks: (0..tasks)
                .map(|index| TaskEntry {
                    id: TaskEntryId::new(format!("task-{index}")),
                    app_id: DesktopAppId::new("app"),
                    kind: TaskEntryKind::PinnedSlot { window: None },
                    order_index: index,
                })
                .collect(),
            pinned_apps: Vec::new(),
        }
    }

    #[test]
    fn first_snapshot_always_opens_the_gate() {
        let mut gate = PanelLayoutGate::default();
        assert!(gate.observe(&snapshot(PanelEdge::Bottom, 0)));
    }

    #[test]
    fn tasks_only_change_keeps_gate_closed() {
        let mut gate = PanelLayoutGate::default();
        assert!(gate.observe(&snapshot(PanelEdge::Bottom, 0)));
        assert!(!gate.observe(&snapshot(PanelEdge::Bottom, 3)));
        assert!(!gate.observe(&snapshot(PanelEdge::Bottom, 1)));
    }

    #[test]
    fn edge_change_opens_gate() {
        let mut gate = PanelLayoutGate::default();
        assert!(gate.observe(&snapshot(PanelEdge::Bottom, 2)));
        assert!(gate.observe(&snapshot(PanelEdge::Top, 2)));
        assert!(!gate.observe(&snapshot(PanelEdge::Top, 2)));
    }

    #[test]
    fn hidden_panel_is_excluded_from_key() {
        let mut hidden = snapshot(PanelEdge::Bottom, 0);
        hidden.panels[0].visible = false;
        assert_eq!(
            panel_layout_key(&hidden),
            Vec::<(OutputId, PanelEdge, Rect)>::new()
        );
    }
}

#[cfg(test)]
mod root_resize_tests {
    use super::*;

    #[test]
    fn unchanged_root_keeps_the_surface() {
        assert_eq!(
            surface_after_root_resize(Rect::new(0, 0, 1920, 1080), 1920, 1080),
            None
        );
    }

    #[test]
    fn changed_root_returns_the_new_surface() {
        assert_eq!(
            surface_after_root_resize(Rect::new(0, 0, 1920, 1080), 2560, 1440),
            Some(Rect::new(0, 0, 2560, 1440))
        );
    }
}
