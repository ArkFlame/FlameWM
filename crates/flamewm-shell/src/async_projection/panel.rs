//! Panel projection: task slots, pager, status tray, geometry and scoped panel passes.
use super::*;

/// Panel projection without any synchronous icon resolve: task labels,
/// visibility, backgrounds, workspaces, clock, and tray visibility project
/// immediately; icons apply only when cached, otherwise a request is queued.
/// Fine-grained entry points (`project_task_slots_async`,
/// `project_pager_async`, `project_status_tray_async`,
/// `project_panel_geometry`) let each changed domain reproject only the
/// nodes it owns; `project_panel_async` is the full-panel fallback for
/// cold start / snapshot replace.
pub fn project_panel_async(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    loader: Option<&mut IconLoader>,
    icon_cache: &mut TaskIconCache,
) -> Result<(), String> {
    project_panel_scoped(document, view, loader, icon_cache, PanelScope::full())
}

/// Subset of panel nodes a changed domain may reproject. Windows owns
/// task slots only, Workspaces owns the pager and workspace-filtered tasks, Panels owns geometry/
/// layout + task-slot/pager ownership counts, System owns the status tray
/// visibility only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelScope {
    pub task_slots: bool,
    pub pager: bool,
    pub tray: bool,
    pub geometry: bool,
}

impl PanelScope {
    #[must_use]
    pub fn full() -> Self {
        Self {
            task_slots: true,
            pager: true,
            tray: true,
            geometry: true,
        }
    }

    #[must_use]
    pub fn for_changed(changed: crate::runtime::ChangedDomains) -> Self {
        Self {
            task_slots: changed.windows || changed.workspaces,
            pager: changed.workspaces,
            tray: changed.system,
            geometry: changed.panels,
        }
    }

    #[must_use]
    pub fn none() -> Self {
        Self {
            task_slots: false,
            pager: false,
            tray: false,
            geometry: false,
        }
    }
}

/// Domain-scoped panel dispatcher for the shell loop (`refresh_dynamic`):
/// `WindowsChanged` -> task slots only, `WorkspacesChanged` -> pager and task slots,
/// `PanelsChanged` -> geometry only, `SystemChanged` -> tray only. Combined
/// flags compose (e.g. panels+windows projects geometry+slots, never the
/// tray). Empty scope is a no-op returning `Ok`. Clock projects only on
/// the full scope (cold start / snapshot replace via
/// `project_panel_async`); per-tick clock uses `project_clock_at`.
/// Focus-only window updates therefore reproject 8 task slots, not the
/// full panel.
pub fn project_panel_for_changed(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    loader: Option<&mut IconLoader>,
    icon_cache: &mut TaskIconCache,
    changed: crate::runtime::ChangedDomains,
) -> Result<(), String> {
    project_panel_for_changed_reporting(document, view, loader, icon_cache, changed).map(|_| ())
}

/// [`project_panel_for_changed`] plus whether the pass wrote anything. Only
/// the tray sub-pass can report `false` (its retained key matched); any
/// task-slot, pager or geometry domain stays conservatively `true`, so the
/// full-scope clock path redraws exactly as before.
pub fn project_panel_for_changed_reporting(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    loader: Option<&mut IconLoader>,
    icon_cache: &mut TaskIconCache,
    changed: crate::runtime::ChangedDomains,
) -> Result<bool, String> {
    let scope = PanelScope::for_changed(changed);
    if scope == PanelScope::none() {
        return Ok(false);
    }
    project_panel_scoped_reporting(document, view, loader, icon_cache, scope)
}

/// Output device-scale bits for the tray retained key: the second stage of
/// `task_icon_device_px` (`projection::task_icon_px`), i.e.
/// `runtime::panel_ui_scale` of the output's `shell_scale_percent`
/// (unsupported percents fall back to 100% there, as they do for task icons).
/// `None` (no output in view) is 100%. Carried in `TrayState` so a `HiDPI`
/// scale change redraws the Wi-Fi glyph at device size instead of letting
/// the retained key mask it behind an unchanged CSS-size raster.
#[must_use]
fn tray_device_scale_bits(output: Option<&flamewm_api::display::OutputSnapshot>) -> u32 {
    crate::runtime::panel_ui_scale(output.map_or(100, |output| output.shell_scale_percent))
        .to_bits()
}

/// Whether every panel record's retained tray state already equals the state
/// this snapshot would write, mirroring the record lookup of
/// `projection::for_each_panel_record` (records with no connected output or
/// panel are skipped by that walk too). `retained` maps a record key to its
/// document's retained tray state, if any. This lets a tray-only tick skip
/// the document walk entirely; a missing or unequal state forces the walk.
pub(crate) fn tray_scope_unchanged<'a, K>(
    snapshot: &ShellSnapshot,
    records: &[(K, flamewm_api::OutputId)],
    items: TaskbarItems,
    retained: impl Fn(&K) -> Option<&'a crate::projection::TrayState>,
) -> bool {
    records.iter().all(|(key, output_id)| {
        let Some(output) = snapshot
            .displays
            .outputs
            .iter()
            .find(|output| output.id == *output_id && output.connected)
        else {
            return true;
        };
        let Some(panel) = snapshot
            .panels
            .panels
            .iter()
            .find(|panel| panel.output == *output_id)
        else {
            return true;
        };
        let view = PanelView {
            snapshot,
            output: Some(output),
            panel: Some(panel),
            items,
            task_progress: &[],
        };
        // Publish this panel's factor before deriving its tray state, exactly
        // as the scoped pass does at entry: the factor is one shared global,
        // so without this every panel but the last would be checked against
        // the previous panel's factor and never match its retained state.
        // Sequential per panel, the last panel wins globally -- the same end
        // state the real walk leaves. Ordering audit for that side effect:
        // on `true` the `all` visits every checkable record (skipped records
        // publish in neither this check nor the walk), so the factor left
        // behind is the last checkable panel's, exactly the walk's end state
        // had it run; nothing in the caller between this check and the next
        // projection reads the factor (the trailing pager-cell publish reads
        // retained layout rects, the task-cells key capture in between is
        // gated on task slots, which this check's tray-only gate excludes,
        // and the sync pass and every scoped entry re-publish from their own
        // panel before reading). On `false` the
        // `all` short-circuits at the first mismatch, leaving that panel's
        // factor, but the caller then runs the walk in the same pass and
        // each panel's entry publish resets it before any sub-pass reads.
        // Short-circuit audit (changed case): this check runs only under
        // the caller's tray-only gate, so no task-slot scope is in play;
        // the one caller step between check and walk (`TaskCellsKey`
        // capture) reads no factor at all, and the walk applies the same
        // skip predicate as this check, so the mismatching panel is
        // re-entered and its entry publish overwrites the left-behind
        // factor before its tray derivation reads it. Even if the walk
        // stops on a projection error first, nothing trailing reads the
        // factor, and the next scoped entry re-publishes before reading.
        crate::taskbar_scale::set_factor(crate::taskbar_scale::scale_for_height(
            panel.logical_size,
        ));
        let usage_fits = crate::projection::panel_usage_fits(&view);
        let state = crate::projection::tray_state(
            &snapshot.system,
            items,
            Some(usage_fits),
            tray_device_scale_bits(Some(output)),
        );
        retained(key) == Some(&state)
    })
}

/// `WorkspacesChanged` also refreshes tasks via `PanelScope`; this projection
/// itself owns only pager nodes. Projects the same pager cells, columns and
/// fills as the sync panel pass (`crate::projection::project_pager`).
/// `retained` holds the cells key this document last received, mirroring
/// the tray state below: an equal key writes nothing, and the key is dropped
/// before the writes so a failed pass is never trusted. The key reads the
/// shared taskbar factor fresh at execution (`taskbar_scale::factor`), as
/// does `project_pager` per cell via `scaled`, so this pass has no captured
/// factor to go stale: geometry publishes the factor first in a scoped pass,
/// and a pager-only pass still rewrites when the fresh bits differ.
pub(crate) fn project_pager_async(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    retained: &mut Option<PagerCellsKey>,
) -> Result<(), String> {
    let _span = crate::runtime::shell_span("shell.pager.project").start();
    let key = pager_cells_key(snapshot.workspaces.as_ref());
    if retained.as_ref() == Some(&key) {
        return Ok(());
    }
    *retained = None;
    crate::projection::project_pager(document, snapshot.workspaces.as_ref())?;
    *retained = Some(key);
    Ok(())
}

/// Everything one pager pass writes, derived from the workspace snapshot:
/// topology (`count`), the active cell, the occupied-cell mask, and the
/// shared scale/accent the cell sizes and active fill follow. Names,
/// revision and `last_index` never reach a pager node, so they are absent.
/// An equal key means every pager node already holds its value. Occupancy
/// is reduced to a mask because only `> 0` changes a fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PagerCellsKey {
    count: usize,
    active_index: usize,
    occupied_mask: u64,
    factor_bits: u32,
    active_fill: UiColor,
}

fn pager_cells_key(
    workspaces: Option<&flamewm_api::workspace::WorkspaceSnapshot>,
) -> PagerCellsKey {
    let (count, active_index, occupied_mask) = match workspaces {
        Some(workspaces) => {
            let mut mask = 0u64;
            for (index, count) in workspaces
                .occupancy
                .iter()
                .enumerate()
                .take(workspaces.count)
            {
                if *count > 0 && index < 64 {
                    mask |= 1u64 << index;
                }
            }
            (workspaces.count, workspaces.active_index, mask)
        }
        None => (0, 0, 0),
    };
    PagerCellsKey {
        count,
        active_index,
        occupied_mask,
        factor_bits: crate::taskbar_scale::factor().to_bits(),
        active_fill: crate::projection::pager_active_fill(),
    }
}

/// `SystemChanged` -> status tray visibility only. The open popup content
/// projects on its own open path (`refresh_dynamic` reprojects media when
/// open); the panel itself only flips tray visibility nodes.
///
/// `retained` holds the state this document last received. An equal state
/// means every tray node already holds its value, so the pass writes nothing.
/// The retained state is dropped before the writes, so a failed pass is never trusted.
#[cfg(test)]
pub(crate) fn project_status_tray_async(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    items: TaskbarItems,
    usage_fits: bool,
    retained: &mut Option<crate::projection::TrayState>,
) -> Result<(), String> {
    // No output in view on this legacy/test entry point: 100% device scale,
    // exactly what `tray_device_scale_bits(None)` derives.
    project_status_tray_async_reporting(
        document,
        snapshot,
        items,
        usage_fits,
        tray_device_scale_bits(None),
        retained,
    )
    .map(|_| ())
}

/// [`project_status_tray_async`] plus whether the retained state changed and
/// the nodes were written. An equal retained state writes nothing (`false`).
pub(crate) fn project_status_tray_async_reporting(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    items: TaskbarItems,
    usage_fits: bool,
    device_scale_bits: u32,
    retained: &mut Option<crate::projection::TrayState>,
) -> Result<bool, String> {
    let state =
        crate::projection::tray_state(&snapshot.system, items, Some(usage_fits), device_scale_bits);
    if retained.as_ref() == Some(&state) {
        return Ok(false);
    }
    *retained = None;
    crate::projection::apply_tray_state(document, &state)?;
    *retained = Some(state);
    Ok(true)
}

/// `PanelsChanged` -> geometry/layout ownership counts only (slot/pager
/// visibility for added/removed entries). Content styling stays with the
/// task/pager projectors. Currently geometry is node-identical to the
/// visibility pass, so this reuses the slot/pager visibility tails without
/// labels, icons, or backgrounds.
pub(super) fn project_panel_geometry(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    retained: &mut Option<PanelGeometryKey>,
) -> Result<(), String> {
    let snapshot = view.snapshot;
    // The taskbar factor is one shared global set from this panel's height. Its
    // side effect runs on every pass, including the passes whose writes are skipped.
    crate::taskbar_scale::set_factor(crate::taskbar_scale::scale_for_height(
        view.panel.map_or(0, |panel| panel.logical_size),
    ));
    // Only the slot count is read here: skip building the full visual-state list.
    let slot_count = flamewm_shell_core::task_slot_count_on_output_and_workspace(
        &snapshot.panels,
        &snapshot.windows,
        crate::settings_projection::task_listing_output(view.panel.map(|panel| &panel.output)),
        snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index),
    );
    // The key compares `rendered` and `overflow`, which already carry any capacity change, so the
    // tray budget needs no key field; it is recorded for the task-overflow menu.
    let tray_buttons = crate::projection::tray_button_budget(&snapshot.system, view.items);
    crate::projection::record_tray_button_budget(tray_buttons);
    let capacity = crate::projection::task_slot_capacity_for_panel(
        view.panel,
        view.output.map_or(100, |output| output.shell_scale_percent),
        tray_buttons,
    );
    let (rendered, overflow) =
        crate::projection::task_slot_split(slot_count, view.items.activities, capacity);
    let key = PanelGeometryKey {
        panel: view.panel.cloned(),
        scale_percent: view.output.map_or(100, |output| output.shell_scale_percent),
        factor_bits: crate::taskbar_scale::factor().to_bits(),
        rendered,
        overflow,
        vertical: crate::projection::taskbar_is_vertical(&view),
        items: view.items,
        pager_count: snapshot
            .workspaces
            .as_ref()
            .map_or(0, |workspaces| workspaces.count),
        tray_visible: crate::projection::tray_any_visible(&snapshot.system, view.items),
        surface: crate::projection::taskbar_surface(),
        border: crate::projection::taskbar_border(),
    };
    // Equal inputs mean the owned nodes already hold this pass's values. The element statics
    // still get this pass's slot/tray values, exactly as a full write would leave them.
    if retained.as_ref() == Some(&key) {
        crate::projection::record_element_inputs(rendered, key.tray_visible);
        return Ok(());
    }
    // Forget the key before writing: a failed partial write must never be trusted.
    *retained = None;
    crate::projection::project_taskbar_height(document, view)?;
    for (index, id) in crate::projection::PanelView::TASK_SLOT_IDS
        .iter()
        .enumerate()
    {
        document.visible(id, index < rendered)?;
    }
    crate::projection::project_task_slots_extent(
        document,
        rendered + usize::from(overflow > 0),
        key.vertical,
    )?;
    crate::projection::project_task_overflow(document, overflow)?;
    document.visible("task-slot-insert", view.items.activities)?;
    crate::projection::project_pager_visibility(document, snapshot.workspaces.as_ref())?;
    crate::projection::project_element_backgrounds(
        document,
        view.items,
        rendered,
        key.tray_visible,
        view.items.clock,
    )?;
    *retained = Some(key);
    Ok(())
}

/// Inputs of one geometry pass, captured after the pass computed them. An equal key means the
/// nodes this document owns already hold exactly what the pass would write again. Stored per
/// panel document in `TaskIconCache::geometry`; never shared across outputs. The separate-mode
/// capsule fill and contour are part of the key because the element pass paints them.
#[derive(PartialEq)]
pub(crate) struct PanelGeometryKey {
    panel: Option<flamewm_api::panels::PanelSnapshot>,
    scale_percent: u16,
    factor_bits: u32,
    rendered: usize,
    overflow: usize,
    vertical: bool,
    items: TaskbarItems,
    pager_count: usize,
    tray_visible: bool,
    surface: UiColor,
    border: UiColor,
}

pub(super) fn project_panel_scoped(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    loader: Option<&mut IconLoader>,
    icon_cache: &mut TaskIconCache,
    scope: PanelScope,
) -> Result<(), String> {
    project_panel_scoped_reporting(document, view, loader, icon_cache, scope).map(|_| ())
}

/// [`project_panel_scoped`] plus whether the pass wrote anything. The tray
/// sub-pass is the only one that can prove a no-op (retained-key equality);
/// any other scoped domain reports `true` so existing redraws are preserved.
pub(super) fn project_panel_scoped_reporting(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    loader: Option<&mut IconLoader>,
    icon_cache: &mut TaskIconCache,
    scope: PanelScope,
) -> Result<bool, String> {
    // The full scope is the cold-start / snapshot-replace path: it always rewrites, so every
    // retained key (geometry, tray) is dropped first.
    if scope == PanelScope::full() {
        icon_cache.geometry = None;
        icon_cache.tray = None;
        icon_cache.pager = None;
        icon_cache.cells = None;
    }
    // A geometry pass is the panel resync path (`changed.panels`), which can rebuild a panel
    // document from the template while its handle stays the same. The tray key never spans it.
    if scope.geometry {
        icon_cache.tray = None;
        icon_cache.pager = None;
        icon_cache.cells = None;
    }
    // Geometry runs first: it publishes the taskbar scale factor for the new
    // panel height (`set_factor` runs even when its writes are retained), and
    // every later pass reads that shared factor fresh at its own execution --
    // task slots (`TaskLayout.scale`), the pager key (`factor_bits`), and the
    // tray state (`scale_bits`, plus `panel_usage_fits` from the snapshot).
    // Running any of them first would compare/apply the stale factor and
    // retain sizes at the old geometry; dropping their retained keys above
    // (and the tray key geometry rebuilds below) keeps retained equalities
    // from masking that. The clock has no factor input and stays last/full.
    // Publish this panel's own factor before any sub-pass reads the shared
    // factor, including non-geometry scopes (windows/workspaces/system): the
    // sync pass sets it from this same `view.panel` derivation in
    // `project_taskbar_height` before its task slots read it, so a scoped
    // pass that skipped the publish would inherit whatever panel or pass
    // wrote the global last and could oscillate against the sync pass.
    crate::taskbar_scale::set_factor(crate::taskbar_scale::scale_for_height(
        view.panel.map_or(0, |panel| panel.logical_size),
    ));
    if scope.geometry {
        project_panel_geometry(document, view, &mut icon_cache.geometry)?;
    }
    if scope.task_slots {
        project_task_slots_async(document, view, loader, icon_cache)?;
    }
    if scope.pager {
        project_pager_async(document, view.snapshot, &mut icon_cache.pager)?;
        document.visible(
            "workspace-pager",
            crate::projection::workspace_pager_visible(
                view.items,
                view.snapshot.workspaces.as_ref(),
            ),
        )?;
    }
    let mut tray_changed = false;
    if scope.tray {
        let usage_fits = crate::projection::panel_usage_fits(&view);
        tray_changed = project_status_tray_async_reporting(
            document,
            view.snapshot,
            view.items,
            usage_fits,
            tray_device_scale_bits(view.output),
            &mut icon_cache.tray,
        )?;
    }
    // Every geometry pass can follow a rebuild from the template, which leaves the clock blank.
    if scope.geometry {
        crate::projection::project_clock(document)?;
    }
    Ok(scope.task_slots || scope.pager || scope.geometry || tray_changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::async_projection::tests::*;

    // REGRESSION: a panel rebuilt when a screen returns gets a geometry pass, not a full one. The
    // minute tick writes only the time, so the date stayed blank until the next midnight.
    #[test]
    fn geometry_scope_fills_the_clock_date() {
        use crate::runtime::ChangedDomains;
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let changed = ChangedDomains {
            panels: true,
            ..ChangedDomains::default()
        };
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert!(doc.texts.contains_key("clock-date"), "date written");
    }

    #[test]
    fn windows_scope_projects_task_slots_only() {
        use crate::runtime::ChangedDomains;
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let changed = ChangedDomains {
            windows: true,
            ..ChangedDomains::default()
        };
        let scope = PanelScope::for_changed(changed);
        assert_eq!(
            scope,
            PanelScope {
                task_slots: true,
                pager: false,
                tray: false,
                geometry: false,
            }
        );
        let doc = project_changed(PanelView::first(&snapshot), changed);
        for index in 0..8 {
            assert!(
                doc.visible
                    .contains_key(&format!("task-slot-{}", index + 1)),
                "task slot projected",
            );
        }
        assert!(
            !doc.visible.contains_key("workspace-1"),
            "pager untouched on windows-only change",
        );
        assert!(
            !doc.visible.contains_key("tray-volume"),
            "tray untouched on windows-only change",
        );
    }

    #[test]
    fn workspaces_scope_projects_pager_and_tasks() {
        use crate::runtime::ChangedDomains;
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let changed = ChangedDomains {
            workspaces: true,
            ..ChangedDomains::default()
        };
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert!(doc.visible.contains_key("workspace-1"), "pager projected");
        assert!(
            doc.visible.contains_key("task-slot-1"),
            "task slots must update on workspace-only change",
        );
        assert!(
            !doc.visible.contains_key("tray-volume"),
            "tray untouched on workspaces-only change",
        );
    }

    #[test]
    fn asynchronous_workspace_count_transition_hides_empty_capsule() {
        use crate::runtime::ChangedDomains;
        let _guard = icon_test_lock().lock();
        let changed = ChangedDomains {
            workspaces: true,
            ..ChangedDomains::default()
        };
        let mut snapshot = ShellSnapshot::default();
        let pager = |snapshot: &ShellSnapshot| project_changed(PanelView::first(snapshot), changed);
        snapshot.workspaces = Some(flamewm_api::workspace::WorkspaceSnapshot {
            revision: 1,
            count: 1,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: Vec::new(),
        });
        assert_eq!(
            pager(&snapshot).visible.get("workspace-pager"),
            Some(&false)
        );
        snapshot
            .workspaces
            .as_mut()
            .expect("workspace snapshot")
            .count = 2;
        assert_eq!(pager(&snapshot).visible.get("workspace-pager"), Some(&true));
        snapshot
            .workspaces
            .as_mut()
            .expect("workspace snapshot")
            .count = 1;
        assert_eq!(
            pager(&snapshot).visible.get("workspace-pager"),
            Some(&false)
        );
    }

    // REGRESSION: the async pager pass projects the same two-row topology as
    // the sync panel pass. Six workspaces read `1 2 3 / 4 5 6`, so workspace 4
    // (index 3) is the lower cell of the first column (cell 2), not the page
    // slot of an old 2x2 page.
    // MUTATION: keep the fixed 4-slot page in either pager path.
    #[test]
    fn async_pager_projects_the_two_row_topology() {
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot {
            workspaces: Some(flamewm_api::workspace::WorkspaceSnapshot {
                revision: 1,
                count: 6,
                active_index: 3,
                last_index: None,
                occupancy: Vec::new(),
                names: Vec::new(),
            }),
            ..ShellSnapshot::default()
        };
        let mut doc = FakeDoc::default();
        project_pager_async(&mut doc, &snapshot, &mut None).expect("pager projects");
        // Labels follow the cell each workspace sits in.
        assert_eq!(doc.texts.get("workspace-1").map(String::as_str), Some("1"));
        assert_eq!(doc.texts.get("workspace-3").map(String::as_str), Some("2"));
        assert_eq!(doc.texts.get("workspace-5").map(String::as_str), Some("3"));
        assert_eq!(doc.texts.get("workspace-2").map(String::as_str), Some("4"));
        assert_eq!(doc.texts.get("workspace-4").map(String::as_str), Some("5"));
        assert_eq!(doc.texts.get("workspace-6").map(String::as_str), Some("6"));
        // Cells 1..=6 are shown, every later cell and column is hidden.
        for cell in 1..=6 {
            assert_eq!(
                doc.visible.get(&format!("workspace-{cell}")),
                Some(&true),
                "cell {cell}"
            );
        }
        for cell in 7..=18 {
            assert_eq!(
                doc.visible.get(&format!("workspace-{cell}")),
                Some(&false),
                "cell {cell}"
            );
        }
        for column in 1..=3 {
            assert_eq!(
                doc.visible.get(&format!("workspace-column-{column}")),
                Some(&true),
                "column {column}"
            );
        }
        for column in 4..=9 {
            assert_eq!(
                doc.visible.get(&format!("workspace-column-{column}")),
                Some(&false),
                "column {column}"
            );
        }
        // Only the active workspace carries the accent fill.
        let active = crate::projection::pager_active_fill();
        assert_eq!(doc.fills.get("workspace-2"), Some(&active));
        for cell in [1, 3, 4, 5, 6] {
            assert_ne!(
                doc.fills.get(&format!("workspace-{cell}")),
                Some(&active),
                "cell {cell} is not the active workspace"
            );
        }
    }

    #[test]
    fn system_scope_projects_tray_only() {
        use crate::runtime::ChangedDomains;
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let changed = ChangedDomains {
            system: true,
            ..ChangedDomains::default()
        };
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert!(doc.visible.contains_key("tray-volume"), "tray projected");
        assert!(
            !doc.visible.contains_key("task-slot-1"),
            "task slots untouched on system-only change",
        );
        assert!(
            !doc.visible.contains_key("workspace-1"),
            "pager untouched on system-only change",
        );
    }

    #[test]
    fn status_tray_matches_sync_full_and_async_system_projection() {
        use flamewm_api::system::{PlaybackState, ServiceAvailability};
        let _scale = crate::taskbar_scale::test_lock();
        crate::taskbar_scale::set_factor(1.0);
        let _guard = icon_test_lock().lock();
        let mut snapshot = ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .media
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .availability = ServiceAvailability::Available;

        for (
            playback,
            muted,
            volume_percent,
            network_available,
            volume_item,
            network_item,
            clock_item,
            media,
            play,
            pause,
        ) in [
            (
                PlaybackState::Playing,
                false,
                80,
                true,
                true,
                true,
                true,
                true,
                false,
                true,
            ),
            (
                PlaybackState::Paused,
                true,
                50,
                true,
                false,
                false,
                false,
                true,
                true,
                false,
            ),
            (
                PlaybackState::Stopped,
                false,
                20,
                false,
                true,
                true,
                true,
                false,
                false,
                false,
            ),
        ] {
            std::rc::Rc::make_mut(&mut snapshot.system).media.playback = playback;
            std::rc::Rc::make_mut(&mut snapshot.system).audio.muted = muted;
            std::rc::Rc::make_mut(&mut snapshot.system)
                .audio
                .volume_percent = volume_percent;
            std::rc::Rc::make_mut(&mut snapshot.system)
                .network
                .availability = if network_available {
                ServiceAvailability::Available
            } else {
                ServiceAvailability::Unavailable
            };
            let items = TaskbarItems {
                volume: volume_item,
                network: network_item,
                clock: clock_item,
                ..TaskbarItems::default()
            };

            let mut sync = FakeDoc::default();
            let mut resolver = flamewm_integrations_linux::icons::IconResolver::new(
                std::path::PathBuf::new(),
                Vec::new(),
                Vec::new(),
                0,
            );
            crate::projection::project_panel(
                &mut sync,
                PanelView::first(&snapshot).with_items(items),
                &mut resolver,
                &mut None,
            )
            .expect("sync panel projects");

            let changed = crate::runtime::ChangedDomains {
                system: true,
                ..Default::default()
            };
            let scoped = project_changed(PanelView::first(&snapshot).with_items(items), changed);
            let mut full = FakeDoc::default();
            project_panel_async(
                &mut full,
                PanelView::first(&snapshot).with_items(items),
                None,
                &mut TaskIconCache::default(),
            )
            .expect("async full panel projects");

            let sync_tray = tray_visibility(&sync);
            assert_eq!(tray_visibility(&scoped), sync_tray, "scoped: {playback:?}");
            assert_eq!(tray_visibility(&full), sync_tray, "full: {playback:?}");
            assert_eq!(sync_tray.get("tray-media"), Some(&media));
            assert_eq!(sync_tray.get("tray-play-icon"), Some(&play));
            assert_eq!(sync_tray.get("tray-pause-icon"), Some(&pause));
            assert_eq!(sync_tray.get("tray-volume"), Some(&volume_item));
            let expected_volume = match (volume_percent, muted) {
                (_, true) => "tray-volume-muted-icon",
                (0..=32, false) => "tray-volume-low-icon",
                (33..=66, false) => "tray-volume-medium-icon",
                (_, false) => "tray-volume-icon",
            };
            for id in [
                "tray-volume-icon",
                "tray-volume-medium-icon",
                "tray-volume-low-icon",
                "tray-volume-muted-icon",
            ] {
                assert_eq!(
                    sync_tray.get(id),
                    Some(&(id == expected_volume)),
                    "{id}: {playback:?}"
                );
            }
            assert_eq!(
                sync_tray.get("tray-network"),
                Some(&(network_available && network_item))
            );
            assert_eq!(sync_tray.get("clock-button"), Some(&clock_item));
        }
    }

    #[test]
    fn panels_scope_projects_geometry_only() {
        use crate::runtime::ChangedDomains;
        let _scale = crate::taskbar_scale::test_lock();
        crate::taskbar_scale::set_factor(1.0);
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let changed = ChangedDomains {
            panels: true,
            ..ChangedDomains::default()
        };
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert!(
            doc.visible.contains_key("task-slot-1"),
            "geometry owns slot count"
        );
        assert!(
            doc.visible.contains_key("workspace-1"),
            "geometry owns pager count"
        );
        // Geometry owns the "+N" overflow count and refills the clock, which a rebuild blanks.
        assert!(
            doc.texts.keys().all(|key| matches!(
                key.as_str(),
                "task-overflow-label" | "clock-time" | "clock-date"
            )),
            "geometry writes only the overflow count and clock: {:?}",
            doc.texts.keys().collect::<Vec<_>>()
        );
        assert!(doc.images.is_empty(), "geometry writes no icons");
    }

    // REGRESSION: a power-only SystemChanged reprojects through the tray
    // scope; the battery button must follow the power snapshot there, not
    // only on the sync projection path. A 45% discharge shows the 50 glyph,
    // an 87% reading shows the whole button with the 90 glyph.
    // MUTATION: drop the project_battery_tray call from project_status_tray_async.
    #[test]
    fn system_scope_projects_battery_from_power_snapshot() {
        use crate::runtime::ChangedDomains;
        use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};
        let _guard = icon_test_lock().lock();
        let mut snapshot = ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system).power = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 45,
            state: PowerState::Discharging,
            cpu_percent: None,
            power_rate_mw: None,
            time_to_empty_secs: None,
            time_to_full_secs: None,
        };
        let changed = ChangedDomains {
            system: true,
            ..ChangedDomains::default()
        };
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(doc.visible.get("tray-battery"), Some(&true));
        assert_eq!(doc.visible.get("tray-battery-050"), Some(&true));
        assert_eq!(doc.visible.get("tray-battery-caution"), Some(&false));

        // Unknown (plugged in, not charging) is hidden by default.
        std::rc::Rc::make_mut(&mut snapshot.system).power.percent = 87;
        std::rc::Rc::make_mut(&mut snapshot.system).power.state = PowerState::Unknown;
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(doc.visible.get("tray-battery"), Some(&false));
        let relevant_only = TaskbarItems {
            battery_only_when_relevant: true,
            ..TaskbarItems::default()
        };
        let doc = project_changed(
            PanelView::first(&snapshot).with_items(relevant_only),
            changed,
        );
        assert_eq!(doc.visible.get("tray-battery"), Some(&false));

        // Charging shows the charging glyph, at 80% too.
        std::rc::Rc::make_mut(&mut snapshot.system).power.percent = 45;
        std::rc::Rc::make_mut(&mut snapshot.system).power.state = PowerState::Charging;
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(doc.visible.get("tray-battery"), Some(&true));
        assert_eq!(doc.visible.get("tray-battery-050-charging"), Some(&true));
        assert_eq!(doc.visible.get("tray-battery-050"), Some(&false));

        std::rc::Rc::make_mut(&mut snapshot.system).power.percent = 80;
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(doc.visible.get("tray-battery"), Some(&true));
        assert_eq!(doc.visible.get("tray-battery-080-charging"), Some(&true));
    }

    // A08: each cluster item is its setting AND availability; the clock
    // cluster and workspace pager follow their own settings.
    #[test]
    fn taskbar_item_settings_hide_cluster_items_clock_and_pager() {
        let _scale = crate::taskbar_scale::test_lock();
        crate::taskbar_scale::set_factor(1.0);
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let hidden = TaskbarItems {
            weather: false,
            volume: false,
            network: false,
            battery: false,
            battery_only_when_relevant: false,
            clock: false,
            workspaces: false,
            ..TaskbarItems::default()
        };
        let mut doc = FakeDoc::default();
        project_panel_async(
            &mut doc,
            PanelView::first(&snapshot).with_items(hidden),
            None,
            &mut TaskIconCache::default(),
        )
        .expect("projects");
        for id in [
            "tray-volume",
            "tray-network",
            "tray-battery",
            "clock-button",
            "workspace-pager",
        ] {
            assert_eq!(doc.visible.get(id), Some(&false), "{id}");
        }
    }

    // A08: status cluster order in the panel template.
    #[test]
    fn panel_status_cluster_order_is_weather_volume_network_battery_clock() {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../ui/shell/panel.html"
        ))
        .expect("panel.html");
        let at = |id: &str| {
            html.find(&format!("id=\"{id}\""))
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        let order = [
            "tray-weather",
            "tray-volume",
            "tray-network",
            "tray-battery",
            "clock-button",
        ]
        .map(at);
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        assert!(at("tray-media") < at("tray-weather"));
        assert!(at("workspace-pager") < at("tray-media"));
    }

    #[test]
    fn empty_scope_is_noop() {
        use crate::runtime::ChangedDomains;
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let doc = project_changed(PanelView::first(&snapshot), ChangedDomains::default());
        assert!(doc.visible.is_empty(), "empty scope touches nothing");
    }

    #[test]
    fn async_panel_projects_labels_without_sync_resolve() {
        let _scale = crate::taskbar_scale::test_lock();
        crate::taskbar_scale::set_factor(1.0);
        let _guard = icon_test_lock().lock();
        let snapshot = ShellSnapshot::default();
        let mut doc = FakeDoc::default();
        project_panel_async(
            &mut doc,
            PanelView::first(&snapshot),
            None,
            &mut TaskIconCache::default(),
        )
        .expect("projects");
        // No task rows and no loader/cache: only the unconditional tray glyph
        // image is written, with no task icon node or worker request queued.
        assert!(
            doc.images.iter().all(|id| id == "tray-wifi"),
            "no task icon nodes"
        );
        for index in 0..8 {
            let id = format!("task-slot-{}", index + 1);
            assert!(doc.visible.contains_key(&id), "slot {id} projected");
        }
    }

    #[test]
    fn no_sync_resolve_calls_in_async_path() {
        let sources = [
            include_str!("../async_projection.rs"),
            include_str!("icon_binding.rs"),
            include_str!("icon_cache.rs"),
            include_str!("metrics.rs"),
            include_str!("panel.rs"),
            include_str!("start_view.rs"),
            include_str!("task_slots.rs"),
        ];
        // Import of the loader handle is fine; synchronous resolve calls are not.
        let probe = ["prepare", "_", "name", "("].concat();
        let env = ["from", "_", "environment"].concat();
        for src in sources {
            assert!(!src.contains(&probe), "async path must not resolve sync");
            assert!(
                !src.contains(&env),
                "async path must not construct resolver"
            );
        }
    }

    // Tray key: an unchanged state writes no node; a changed state writes what changed.
    // The document is cleared between passes, so any write would show up in `visible`.
    #[test]
    fn unchanged_tray_state_skips_every_write() {
        use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};
        let _guard = icon_test_lock().lock();
        let mut snapshot = ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system).power = PowerSnapshot {
            available: ServiceAvailability::Available,
            present: true,
            percent: 45,
            state: PowerState::Discharging,
            cpu_percent: None,
            power_rate_mw: None,
            time_to_empty_secs: None,
            time_to_full_secs: None,
        };
        let items = TaskbarItems::default();
        let mut doc = FakeDoc::default();
        let mut retained = None;
        project_status_tray_async(&mut doc, &snapshot, items, true, &mut retained).unwrap();
        assert!(retained.is_some(), "a successful pass retains its state");
        assert_eq!(doc.visible.get("tray-battery-050"), Some(&true));

        doc.visible.clear();
        project_status_tray_async(&mut doc, &snapshot, items, true, &mut retained).unwrap();
        assert!(
            doc.visible.is_empty(),
            "an unchanged tray state writes nothing"
        );

        std::rc::Rc::make_mut(&mut snapshot.system).power.percent = 87;
        project_status_tray_async(&mut doc, &snapshot, items, true, &mut retained).unwrap();
        assert_eq!(doc.visible.get("tray-battery-090"), Some(&true));
        assert_eq!(doc.visible.get("tray-battery-050"), Some(&false));
    }
}
