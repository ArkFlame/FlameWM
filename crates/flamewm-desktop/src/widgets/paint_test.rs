//! Repaint contract for the widget grid, run against the compiled desktop document.
//!
//! An unchanged sync must leave the render core with no dirty node, so incremental damage is
//! empty. Changing one text card's output must damage that card's rectangle and no other card's.
//! Gauge cards are not used here: their ring is a raster image, and replacing an image latches
//! full-surface damage in the render core.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use flamewm_api::settings::SettingsSnapshot;
use flamewm_render_core::{InteractionState, LayoutEngine, LayoutResult, RuntimeDocument};
use flamewm_render_core::{Rect as PaintRect, SurfaceDamage};
use flamewm_ui_document::{UiDocumentView, decode_document};

use super::*;
use crate::entry::state::DesktopState;

/// Viewport the compiled desktop document is laid out at.
pub(super) const VIEW: (f32, f32) = (1920.0, 1080.0);

/// A desktop with one custom text card per `(bounds, template)` pair.
pub(super) fn desktop_state(cards: &[(Rect, &str)]) -> DesktopState {
    let root = std::env::temp_dir().join(format!("flamewm-widget-paint-{}", std::process::id()));
    let work_area = Rect::new(0, 0, VIEW.0 as i32, VIEW.1 as i32);
    let (output_geometries, output_grids, default_output) =
        crate::entry::output_layout::resolve_output_layout(work_area, 100);
    let grid = output_grids
        .get(&default_output)
        .copied()
        .expect("default output grid");
    let mut store = WidgetStore::default();
    for (bounds, template) in cards {
        // `add` takes the work area for grid placement; the card then sits at `bounds`.
        let id = store
            .add(WidgetKind::Custom, work_area)
            .expect("widget slot");
        let widget = store.get_mut(id).expect("added widget");
        widget.rect = *bounds;
        widget.template = (*template).to_owned();
    }
    DesktopState {
        directory: root.clone(),
        model: Default::default(),
        grid,
        output_grids,
        entry_scale_percent: 100,
        output_geometries,
        surface: work_area,
        pointer_output: default_output.clone(),
        default_output,
        icons: crate::entry::projection::ParallelIconService::spawn(root.clone()),
        icon_slots: Vec::new(),
        slot_inputs: Vec::new(),
        slots_primed: false,
        projected_cache: None,
        layout_path: root.join("layout.txt"),
        sticky: crate::entry::sticky::StickyState::new(
            Default::default(),
            root.join("sticky.txt"),
            false,
        ),
        widgets: WidgetState::new(store, root.join("widgets.txt")),
        selection: Default::default(),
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
        launcher_jobs: crate::entry::launcher_jobs::LauncherJobs::new().expect("launcher jobs"),
        launcher_pending: BTreeMap::new(),
        launcher_generation: 0,
        launcher_link_recheck: None,
        deferred_opens: std::collections::VecDeque::new(),
        menu: None,
        menu_rects: Vec::new(),
        layout_device_scale: 1.0,
        menu_popup: None,
        wheel_hover: None,
        wheel_highlight: None,
        wheel_mode: Default::default(),
        pending_delete: None,
        pending_open_batch: None,
        last_click: None,
        dirty: Arc::new(AtomicBool::new(false)),
        changed: Arc::new(Default::default()),
        icons_pending: Arc::new(AtomicBool::new(false)),
        rename: None,
        drag_ghost: None,
        rename_hidden_written: false,
        drag_ghost_hidden_written: false,
        conversion_preview: None,
        workspace: crate::entry::workspace_sync::WorkspaceAuthority::new(
            crate::entry::refresh::query_workspaces(),
        ),
        workspace_visual_dirty: false,
        workspace_present_pending: false,
        workspace_present_span: None,
        settings: SettingsSnapshot::new(1),
        settings_visual_dirty: false,
        weather: Default::default(),
        weather_visual_dirty: false,
        downloads: crate::entry::downloads::Organizer::new(
            root.join("downloads"),
            root.join("downloads.json"),
        )
        .expect("downloads organizer"),
        trash: crate::entry::files::TrashJobs::new().expect("trash jobs"),
        drop_dialog: crate::entry::drop_dialog::DropDialog::new(root.clone(), root.clone(), None),
        drop_jobs: crate::entry::drop_dialog::DropJobs::new().expect("drop jobs"),
        applied_cursor_theme: None,
        cursor_theme_failure: None,
        icon_theme: String::new(),
        icon_theme_pending: false,
        wallpaper_loader: crate::entry::wallpaper_loader::WallpaperLoader::new(
            VIEW.0 as u32,
            VIEW.1 as u32,
            root,
        )
        .expect("wallpaper loader"),
        mutations: None,
        wallpaper_mean_generation: None,
        published_wallpaper_mean: None,
        listing_projection_stale: false,
    }
}

fn viewport() -> PaintRect {
    PaintRect {
        x: 0.0,
        y: 0.0,
        width: VIEW.0,
        height: VIEW.1,
    }
}

pub(super) fn layout_of(runtime: &RuntimeDocument) -> LayoutResult {
    LayoutEngine::compute(runtime, VIEW.0, VIEW.1, InteractionState::default())
}

fn sync(runtime: &mut RuntimeDocument, state: &mut DesktopState) {
    let mut view = UiDocumentView::from_runtime(runtime, None);
    sync_widgets(&mut view, state).expect("widget sync");
}

fn damage(
    runtime: &mut RuntimeDocument,
    before: &LayoutResult,
    after: &LayoutResult,
) -> SurfaceDamage {
    runtime.take_incremental_damage(before, after, InteractionState::default(), viewport())
}

fn card_rect(runtime: &RuntimeDocument, layout: &LayoutResult, id: &str) -> PaintRect {
    let index = runtime
        .node_by_id(id)
        .unwrap_or_else(|| panic!("compiled desktop document has no node {id}"));
    layout.boxes[index as usize].rect
}

fn intersects(a: PaintRect, b: PaintRect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

#[test]
fn unchanged_widget_state_repaints_nothing_and_a_changed_card_damages_only_itself() {
    let (mut runtime, _, _, _, _) = decode_document(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/flamewm-desktop.rwr"
    )))
    .expect("decode compiled desktop document")
    .into_parts();
    let mut state = desktop_state(&[
        (Rect::new(40, 40, 300, 160), "CPU %cpu%"),
        (Rect::new(380, 40, 300, 160), "Idle"),
    ]);

    // First sync paints both cards: real damage, which also drains the initial dirty set.
    let mut before = layout_of(&runtime);
    sync(&mut runtime, &mut state);
    let mut after = layout_of(&runtime);
    let first = damage(&mut runtime, &before, &after);
    assert!(!first.is_empty(), "first sync must paint the cards");

    // Identical state, synced again: no node is dirty, so nothing is damaged.
    before = after;
    sync(&mut runtime, &mut state);
    after = layout_of(&runtime);
    let unchanged = damage(&mut runtime, &before, &after);
    assert_eq!(
        unchanged,
        SurfaceDamage::None,
        "unchanged sync must not repaint"
    );

    // One card's reading changes: the damage is a region that covers the CPU card and
    // leaves the memory card untouched.
    before = after;
    state.widgets.samples.cpu_percent = Some(73);
    state.widgets.samples.commit();
    sync(&mut runtime, &mut state);
    after = layout_of(&runtime);
    let changed = damage(&mut runtime, &before, &after);
    let SurfaceDamage::Region(region) = changed else {
        panic!("changing one card must damage a region, got {changed:?}");
    };
    let cpu = card_rect(&runtime, &after, "widget-1");
    let memory = card_rect(&runtime, &after, "widget-2");
    assert!(
        intersects(region, cpu),
        "damage {region:?} must cover the changed card {cpu:?}"
    );
    assert!(
        !intersects(region, memory),
        "damage {region:?} must not touch the unchanged card {memory:?}"
    );
}
