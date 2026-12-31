use super::*;

use flamewm_api::system::{PowerSnapshot, PowerState, ServiceAvailability};
use flamewm_api::workspace::WorkspaceSnapshot;

use crate::taskbar::workspaces::cell_index;

#[test]
fn notification_indicator_follows_visibility_mode_and_history() {
    let defaults = TaskbarItems::default();
    assert!(!notification_tray_visible(defaults));
    assert!(notification_tray_visible(TaskbarItems {
        notifications_present: true,
        ..defaults
    }));
    assert!(notification_tray_visible(TaskbarItems {
        notifications_only_when_relevant: false,
        ..defaults
    }));
    assert!(!notification_tray_visible(TaskbarItems {
        notifications: false,
        notifications_present: true,
        notifications_only_when_relevant: false,
        ..defaults
    }));
}

const PANEL_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-panel.rwr"));

fn decode_panel() -> flamewm_ui_x11::UiDocument {
    flamewm_ui_x11::decode_document(PANEL_ARTIFACT).expect("panel artifact must decode")
}

/// Panel with no window tasks: the projection hides every task slot, so the 24 slot
/// buttons (42 px each) must not claim the bar before the test lays out pager and clock.
fn decode_panel_without_tasks() -> flamewm_ui_x11::UiDocument {
    let mut doc = decode_panel();
    for slot in PanelView::TASK_SLOT_IDS {
        doc.visible(slot, false).expect("task slot hides");
    }
    doc
}

// Every separated-mode capsule shares one top edge (the bar's 1 px border) and one
// border-box height; the start capsule is square; children fill the inner box.
// MUTATION: restore `height:100%` on `.capsule` or `.tray-group` (resolves against the
// 44 px border box, so the capsule grows to y=0, h=44 over the bar border).
#[test]
fn separate_mode_nodes_share_one_top_and_height() {
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    for logical in [34_u16, 44, 72] {
        let mut doc = decode_panel();
        let factor = taskbar_scale::scale_for_height(logical);
        taskbar_scale::set_factor(factor);
        let (bar_w, bar_h) = (1350.0_f32, taskbar_css_height(logical));
        doc.size("taskbar", bar_w, bar_h).expect("taskbar sizes");
        project_taskbar_metrics(&mut doc, false).expect("metrics project");
        project_task_slots_extent(&mut doc, 3, false, false).expect("slots extent");
        project_pager(&mut doc, Some(&pager_snapshot(4, 0)), false).expect("pager projects");
        doc.visible("workspace-pager", true).expect("pager visible");
        project_element_backgrounds(&mut doc, TaskbarItems::default(), 3, true, true)
            .expect("backgrounds project");
        let rect = |id: &str| {
            doc.layout_box_by_id(id, (bar_w, bar_h))
                .unwrap_or_else(|| panic!("h={logical}: node '{id}' has no layout box"))
        };
        let node = taskbar_scale::node_height(factor);
        let inner = taskbar_scale::inner_node_height(factor);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
        for id in [
            "start-capsule",
            "task-slots",
            "workspace-pager",
            "tray-group",
            "clock-capsule",
        ] {
            let (_, y, _, h) = rect(id);
            assert!(
                close(y, 1.0) && close(h, node),
                "h={logical}: {id} y={y} h={h}, expected y=1 h={node}"
            );
        }
        let (_, _, start_w, start_h) = rect("start-capsule");
        assert!(
            close(start_w, start_h),
            "h={logical}: start capsule {start_w}x{start_h} not square"
        );
        let (_, start_button_y, start_button_w, start_button_h) = rect("task-start");
        assert!(
            close(start_button_w, inner) && close(start_button_h, inner),
            "h={logical}: start button is not the inner square"
        );
        assert!(
            close(start_button_y, 2.0),
            "h={logical}: start button off-centre"
        );
        let (_, _, _, slot_h) = rect("task-slot-1");
        let (_, clock_y, _, clock_h) = rect("clock-button");
        assert!(
            close(slot_h, inner) && close(clock_h, inner) && close(clock_y, 2.0),
            "h={logical}: slot {slot_h} / clock {clock_h}@{clock_y} must fill the inner box"
        );
    }
}

// REGRESSION: the bar must paint edge to edge at every output scale and
// `taskbarHeight`; a device-pixel width or a narrower bar leaves the classic
// right edge open. The panel lays out in CSS px at `device_w / scale`, so the
// bar sized with `taskbar_css_width` is exactly one viewport wide.
// MUTATION: size the bar from unscaled device px, or skip the `taskbar` size.
#[test]
fn taskbar_bar_spans_the_whole_viewport_at_every_scale_and_height() {
    let device_width = 1280_i32;
    for percent in [100_u16, 125, 150] {
        for logical in [34_u16, 44, 52, 72] {
            let mut doc = decode_panel();
            let width = taskbar_css_width(device_width, percent);
            let height = taskbar_css_height(logical);
            doc.size("taskbar", width, height).expect("taskbar sizes");
            let (x, y, w, h) = doc
                .layout_box_by_id("taskbar", (width, height))
                .unwrap_or_else(|| panic!("{percent}% h={logical}: bar has no layout box"));
            let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
            assert!(
                close(x, 0.0) && close(y, 0.0) && close(w, width) && close(h, height),
                "{percent}% h={logical}: bar ({x}, {y}, {w}, {h}) must fill ({width}, {height})"
            );
        }
    }
}

// REGRESSION: the classic top edge is one 1 px line across the whole panel viewport, not
// a contour around the bar's inset border box (whose side/bottom edges left the right end
// of the bar looking cut off). The outline starts at the viewport origin.
// MUTATION: move the outline inside `#taskbar`, or give it a border/inset.
#[test]
fn classic_outline_spans_the_whole_viewport_top_edge() {
    let viewport = (1280.0_f32, 52.0_f32);
    let doc = decode_panel();
    let (x, y, w, h) = doc
        .layout_box_by_id("taskbar-outline", viewport)
        .expect("panel artifact carries the classic top outline");
    assert_eq!((x, y, w, h), (0.0, 0.0, 1280.0, 1.0));
}

// REGRESSION: the running/focused line must stay centered under its icon at
// every `taskbarHeight` and output scale. The stylesheet offsets are authored
// for the 44 px bar, so only the scaled projection keeps both renderers equal.
// MUTATION: keep the authored 7 px/28 px offsets, or skip `project_task_line`.
#[test]
fn task_line_is_centered_under_its_icon_at_every_scale_and_height() {
    let _scale = taskbar_scale::test_lock();
    let device_width = 1280_i32;
    for percent in [100_u16, 125, 150] {
        for logical in [34_u16, 44, 52, 72] {
            let mut doc = decode_panel();
            taskbar_scale::set_factor(taskbar_scale::scale_for_height(logical));
            let width = taskbar_css_width(device_width, percent);
            let height = taskbar_css_height(logical);
            doc.size("taskbar", width, height).expect("taskbar sizes");
            project_taskbar_metrics(&mut doc, false).expect("metrics project");
            project_task_slots_extent(&mut doc, 1, false, false).expect("slots extent");
            doc.visible("task-slot-1", true).expect("slot visible");
            doc.text("task-slot-1-label", String::new())
                .expect("app label text clears when labels are off");
            doc.visible("task-slot-1-label", false)
                .expect("app labels default off");
            project_task_line(&mut doc, "task-slot-1-line", false, false).expect("line projects");
            let rect = |id: &str| {
                doc.layout_box_by_id(id, (width, height))
                    .unwrap_or_else(|| panic!("{percent}% h={logical}: '{id}' has no box"))
            };
            let (icon_x, _, icon_w, _) = rect("task-slot-1-icon");
            let (line_x, _, line_w, _) = rect("task-slot-1-line");
            let (icon_center, line_center) = (icon_x + icon_w / 2.0, line_x + line_w / 2.0);
            assert!(
                (icon_center - line_center).abs() < 0.01,
                "{percent}% h={logical}: line centre {line_center} != icon centre {icon_center}"
            );
            assert!(
                (line_w - scaled(TASK_LINE_WIDTH)).abs() < 1e-3,
                "{percent}% h={logical}: line width {line_w} != scaled {TASK_LINE_WIDTH}"
            );
        }
    }
    taskbar_scale::set_factor(1.0);
}

// REGRESSION: a Left/Right taskbar draws its running line as a vertical bar on the slot's left
// edge, centred along the slot's height. The horizontal geometry put it bottom-anchored.
// MUTATION: pass `vertical = false` to `project_task_line` on a vertical bar.
#[test]
fn vertical_task_line_is_centered_on_the_slot_edge_at_every_scale_and_height() {
    let _scale = taskbar_scale::test_lock();
    let device_height = 1280_i32;
    for percent in [100_u16, 125, 150] {
        for logical in [34_u16, 44, 52, 72] {
            let mut doc = decode_panel();
            taskbar_scale::set_factor(taskbar_scale::scale_for_height(logical));
            let thickness = taskbar_css_height(logical);
            let length = taskbar_css_width(device_height, percent);
            doc.size("taskbar", thickness, length)
                .expect("taskbar sizes");
            project_taskbar_metrics(&mut doc, true).expect("metrics project");
            doc.visible("task-slot-1", true).expect("slot visible");
            project_task_line(&mut doc, "task-slot-1-line", false, true).expect("line projects");
            let rect = |id: &str| {
                doc.layout_box_by_id(id, (thickness, length))
                    .unwrap_or_else(|| panic!("{percent}% h={logical}: '{id}' has no box"))
            };
            let (slot_x, slot_y, _, slot_h) = rect("task-slot-1");
            let (line_x, line_y, line_w, line_h) = rect("task-slot-1-line");
            assert!(
                (line_x - slot_x).abs() < 1e-3,
                "{percent}% h={logical}: line x {line_x} != slot x {slot_x}"
            );
            assert!(
                (line_w - scaled(TASK_LINE_HEIGHT)).abs() < 1e-3,
                "{percent}% h={logical}: line thickness {line_w} != scaled {TASK_LINE_HEIGHT}"
            );
            assert!(
                (line_h - scaled(TASK_LINE_VERTICAL_LENGTH)).abs() < 1e-3,
                "{percent}% h={logical}: line length {line_h} != {TASK_LINE_VERTICAL_LENGTH}"
            );
            let (line_centre, slot_centre) = (line_y + line_h / 2.0, slot_y + slot_h / 2.0);
            assert!(
                (line_centre - slot_centre).abs() < 0.01,
                "{percent}% h={logical}: line centre {line_centre} != slot centre {slot_centre}"
            );
        }
    }
    taskbar_scale::set_factor(1.0);
}

fn power_snapshot(
    available: ServiceAvailability,
    present: bool,
    percent: u8,
    state: PowerState,
) -> PowerSnapshot {
    PowerSnapshot {
        available,
        present,
        percent,
        state,
        cpu_percent: None,
        power_rate_mw: None,
        time_to_empty_secs: None,
        time_to_full_secs: None,
    }
}

fn glyph_node_ids(prefix: &str) -> Vec<String> {
    use crate::taskbar::status::battery::BATTERY_GLYPHS;
    BATTERY_GLYPHS
        .iter()
        .flat_map(|glyph| {
            [
                format!("{prefix}{}", glyph.id_suffix()),
                format!("{prefix}{}-charging", glyph.id_suffix()),
            ]
        })
        .collect()
}

fn box_width(document: &flamewm_ui_x11::UiDocument, id: &str, viewport: (f32, f32)) -> f32 {
    document
        .layout_box_by_id(id, viewport)
        .map_or(0.0, |rect| rect.2)
}

fn lit_ids<'a>(
    document: &flamewm_ui_x11::UiDocument,
    ids: &'a [String],
    viewport: (f32, f32),
) -> Vec<&'a str> {
    ids.iter()
        .map(String::as_str)
        .filter(|id| box_width(document, id, viewport) > 0.0)
        .collect()
}

// CONTRACT-REGRESSION: the clock and workspace pager text targets and the
// tray visibility targets written by the panel projection must exist in the
// compiled panel template. A refused write aborts the scoped panel pass
// after the Start button, which is the "only Start renders" failure.
// TRIGGER: panel.html id/child edits or project_clock / project_workspaces changes.
// OBSERVABLE: project_clock_at and each pager/tray target succeed on the real artifact.
// MUTATION: drop the text child of #clock-time; project_clock_at must be refused.
#[test]
fn every_projected_panel_clock_and_pager_target_is_writable() {
    let mut document = decode_panel();
    project_clock_at(&mut document, Local::now(), ClockDisplay::default())
        .unwrap_or_else(|error| panic!("panel clock refused: {error}"));
    for slot in 1..=PAGER_CELLS {
        let id = format!("workspace-{slot}");
        document
            .text(&id, String::new())
            .unwrap_or_else(|error| panic!("panel pager text '{id}' refused: {error}"));
        document
            .visible(&id, true)
            .unwrap_or_else(|error| panic!("panel pager visible '{id}' refused: {error}"));
    }
    for id in ["tray-media", "tray-volume", "tray-network"] {
        document
            .visible(id, true)
            .unwrap_or_else(|error| panic!("panel tray '{id}' refused: {error}"));
    }
}

// REGRESSION: the clock, workspace pager and tray must lay out with a
// non-zero rect inside the panel viewport. The live panel window is
// 1350x90 device px at 125%, i.e. a 1080x72 CSS viewport. A device-pixel
// taskbar width (1350) pushed these nodes past the right edge, so they
// were laid out but never painted.
// OBSERVABLE: every listed node has width/height > 0 and lies inside 1080x72.
// MUTATION: pass geometry.width unscaled to taskbar_css_width (or to size)
// and the rightmost nodes fall outside and this test fails.
#[test]
fn panel_clock_pager_tray_lay_out_inside_scaled_window() {
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let mut document = decode_panel_without_tasks();
    // Live panel: 1350x90 device px window, 125% output scale, logical 72.
    let output = flamewm_api::OutputId::new("HDMI-1");
    let mut snapshot = crate::ShellSnapshot::default();
    snapshot
        .displays
        .outputs
        .push(flamewm_api::display::OutputSnapshot {
            id: output.clone(),
            connector: "HDMI-1".to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary: true,
            geometry: flamewm_api::Rect::new(0, 0, 1350, 641),
            current_mode: flamewm_api::ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: 125,

            rotation: flamewm_api::display::Rotation::Normal,
        });
    snapshot
        .panels
        .panels
        .push(flamewm_api::panels::PanelSnapshot {
            output,
            edge: flamewm_api::PanelEdge::Bottom,
            logical_size: 72,
            visible: true,
            geometry: flamewm_api::Rect::new(0, 551, 1350, 90),
            window: flamewm_api::Rect::new(0, 551, 1350, 90),
        });
    project_taskbar_height(&mut document, PanelView::first(&snapshot))
        .expect("taskbar size projects from the panel snapshot");
    project_clock_at(&mut document, Local::now(), ClockDisplay::default()).expect("clock projects");
    for slot in 1..=PAGER_CELLS {
        let id = format!("workspace-{slot}");
        document
            .text(&id, slot.to_string())
            .expect("pager text projects");
        document.visible(&id, true).expect("pager visible projects");
    }
    for id in [
        "tray-media",
        "tray-play-icon",
        "tray-volume",
        "tray-volume-icon",
        "tray-network",
    ] {
        document.visible(id, true).expect("tray visible projects");
    }
    // The usage cell is hidden below the threshold, as the projection does at this width.
    document
        .visible("tray-usage", super::usage_tray_fits(1080.0))
        .expect("usage cell projects");
    let mut checked = Vec::new();
    for id in [
        "clock-time",
        "clock-date",
        "clock-button",
        "workspace-1",
        "workspace-2",
        "workspace-3",
        "workspace-4",
        "workspace-pager",
        "tray-media",
        "tray-volume",
        "tray-network",
        "tray-wifi",
    ] {
        let (x, y, width, height) = document
            .layout_box_by_id(id, (1080.0, 72.0))
            .unwrap_or_else(|| panic!("panel node '{id}' missing from artifact"));
        assert!(
            width > 0.0 && height > 0.0,
            "panel node '{id}' is zero-size: ({x}, {y}, {width}, {height})"
        );
        assert!(
            x >= 0.0 && y >= 0.0 && x + width <= 1080.5 && y + height <= 72.5,
            "panel node '{id}' lies outside the 1080x72 viewport: ({x}, {y}, {width}, {height})"
        );
        checked.push(id);
    }
    assert_eq!(checked.len(), 12);
}

fn pager_snapshot(count: usize, active_index: usize) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        revision: 1,
        count,
        active_index,
        last_index: None,
        occupancy: Vec::new(),
        names: Vec::new(),
    }
}

// REGRESSION: the taskbar "New workspace" row, applied as the platform insert plan, must bring
// the pager back: one workspace hides it, the resulting two show it.
#[test]
fn taskbar_new_workspace_plan_restores_the_pager_at_two_workspaces() {
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let items = TaskbarItems::default();
    let single = pager_snapshot(1, 0);
    assert!(!workspace_pager_visible(items, Some(&single)));
    let Some(crate::taskbar::context_menu::ContextAction::InsertWorkspaceAfter {
        index,
        expected_revision,
    }) = crate::taskbar::context_menu::taskbar_new_workspace_action(&single)
    else {
        panic!("one workspace must offer a new workspace");
    };
    let plan = flamewm_platform::workspace::WorkspacePlanner::insert_after(&single, index)
        .expect("insert plan is valid");
    let two = WorkspaceSnapshot {
        revision: expected_revision + 1,
        count: plan.new_count,
        active_index: plan.new_active,
        last_index: plan.new_last,
        occupancy: Vec::new(),
        names: plan.new_names,
    };
    assert_eq!(two.count, 2);
    assert!(workspace_pager_visible(items, Some(&two)));
}

#[test]
fn single_workspace_has_no_pager_capsule_and_multiple_workspaces_restore_it() {
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let items = TaskbarItems::default();
    let single = pager_snapshot(1, 0);
    let multiple = pager_snapshot(2, 0);
    assert!(!workspace_pager_visible(items, None));
    assert!(!workspace_pager_visible(items, Some(&single)));
    assert!(workspace_pager_visible(items, Some(&multiple)));
    assert!(!workspace_pager_visible(
        TaskbarItems {
            workspaces: false,
            ..items
        },
        Some(&multiple)
    ));

    // Reproject both transitions into the same document. The empty pager
    // must not leave a separate-mode glass outline or a layout gap.
    let mut document = decode_panel_without_tasks();
    for (snapshot, expected) in [(&single, false), (&multiple, true), (&single, false)] {
        project_pager(&mut document, Some(snapshot), false).expect("pager projects");
        document
            .visible(
                "workspace-pager",
                workspace_pager_visible(items, Some(snapshot)),
            )
            .expect("pager visibility projects");
        let (_, _, width, height) = document
            .layout_box_by_id("workspace-pager", (1080.0, 72.0))
            .expect("pager node exists");
        assert_eq!(width > 0.0 && height > 0.0, expected);
    }
}

// REGRESSION: the pager must draw the same two-row topology the WM
// navigates (`1 2 / 3 4`, `1 2 3 / 4 5 6`), not a fixed 2x2 page of four
// slots, up to nine columns at the 18 workspace maximum. At four
// workspaces every cell keeps the device rect it had before the pager
// became count-dependent, and only then does the box grow.
// TRIGGER: panel.html pager markup, ui/shell/flamewm.css pager rules or
// project_pager changes.
// OBSERVABLE: `workspace-column-j` / `workspace-k` device rects on the
// compiled panel artifact.
// MUTATION: project cell ids by page slot, or drop `position:absolute` from
// `.workspace-column` (flow columns take width, so hidden columns would
// shift every later cell right).
#[test]
fn pager_cells_follow_the_two_row_workspace_topology() {
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let viewport = (1080.0, 72.0);
    let mut document = decode_panel_without_tasks();
    document
        .visible("workspace-pager", true)
        .expect("pager node projects");
    let rect = |document: &flamewm_ui_x11::UiDocument, id: &str| {
        document
            .layout_box_by_id(id, viewport)
            .unwrap_or_else(|| panic!("panel node '{id}' missing from artifact"))
    };
    let column_rects = |document: &flamewm_ui_x11::UiDocument| {
        (1..=PAGER_COLUMNS)
            .map(|column| rect(document, &format!("workspace-column-{column}")))
            .collect::<Vec<_>>()
    };
    let hidden = (0.0, 0.0, 0.0, 0.0);

    // Four workspaces: `1 2 / 3 4`. Workspace index 0/1 fill the upper
    // cells of columns 1/2, index 2/3 the lower ones.
    project_pager(&mut document, Some(&pager_snapshot(4, 0)), false).expect("pager projects");
    let (pager_x, pager_y, pager_width_px, pager_height) = rect(&document, "workspace-pager");
    assert_eq!(
        (pager_width_px, pager_height),
        (51.0, crate::taskbar_scale::node_height(1.0)),
        "four workspaces keep today's two-column pager box at the shared node height"
    );
    for (index, cell, column, row) in [
        (0usize, 1usize, 0usize, 0usize),
        (1, 3, 1, 0),
        (2, 2, 0, 1),
        (3, 4, 1, 1),
    ] {
        assert_eq!(pager_cell(index, 4), Some(cell), "workspace {index} cell");
        assert_eq!(
            rect(&document, &format!("workspace-{cell}")),
            (
                pager_x + 3.0 + column as f32 * 23.0,
                pager_y + 4.0 + row as f32 * 17.0,
                22.0,
                16.0
            ),
            "workspace {index} device rect"
        );
    }
    for cell in 5..=PAGER_CELLS {
        assert_eq!(
            rect(&document, &format!("workspace-{cell}")),
            hidden,
            "cell {cell}"
        );
    }
    let columns = column_rects(&document);
    assert_eq!(columns[0], (pager_x + 3.0, pager_y + 4.0, 22.0, 33.0));
    assert_eq!(columns[1], (pager_x + 26.0, pager_y + 4.0, 22.0, 33.0));
    for (index, column) in columns.iter().enumerate().skip(2) {
        assert_eq!(*column, hidden, "column {}", index + 1);
    }

    // Six workspaces: `1 2 3 / 4 5 6` needs a third column and a 74px box.
    project_pager(&mut document, Some(&pager_snapshot(6, 5)), false).expect("pager projects");
    let (pager_x, pager_y, pager_width_px, _) = rect(&document, "workspace-pager");
    assert_eq!(pager_width_px, 74.0);
    for (index, cell, column, row) in [
        (0usize, 1usize, 0usize, 0usize),
        (1, 3, 1, 0),
        (2, 5, 2, 0),
        (3, 2, 0, 1),
        (4, 4, 1, 1),
        (5, 6, 2, 1),
    ] {
        assert_eq!(pager_cell(index, 6), Some(cell), "workspace {index} cell");
        assert_eq!(
            rect(&document, &format!("workspace-{cell}")),
            (
                pager_x + 3.0 + column as f32 * 23.0,
                pager_y + 4.0 + row as f32 * 17.0,
                22.0,
                16.0
            ),
            "workspace {index} device rect"
        );
    }
    let columns = column_rects(&document);
    assert_eq!(columns[2], (pager_x + 49.0, pager_y + 4.0, 22.0, 33.0));
    for (index, column) in columns.iter().enumerate().skip(3) {
        assert_eq!(*column, hidden, "column {}", index + 1);
    }

    // Eighteen workspaces: nine columns, a 212px box, every cell filled.
    project_pager(&mut document, Some(&pager_snapshot(18, 9)), false).expect("pager projects");
    let (pager_x, pager_y, pager_width_px, _) = rect(&document, "workspace-pager");
    assert_eq!(pager_width_px, 212.0);
    let columns = column_rects(&document);
    assert_eq!(columns.len(), PAGER_COLUMNS);
    for (index, column) in columns.iter().enumerate() {
        assert_eq!(
            *column,
            (
                pager_x + 3.0 + index as f32 * 23.0,
                pager_y + 4.0,
                22.0,
                33.0
            ),
            "column {}",
            index + 1
        );
    }
    for cell in 1..=PAGER_CELLS {
        let column = (cell - 1) / 2;
        let row = (cell - 1) % 2;
        assert_eq!(
            rect(&document, &format!("workspace-{cell}")),
            (
                pager_x + 3.0 + column as f32 * 23.0,
                pager_y + 4.0 + row as f32 * 17.0,
                22.0,
                16.0
            ),
            "cell {cell} device rect"
        );
    }
    // With eighteen workspaces every cell holds exactly one workspace, so
    // the cell -> workspace mapping is a bijection over 1..=18.
    for index in 0..18 {
        let cell = pager_cell(index, 18).expect("workspace cell");
        assert_eq!(cell_index(cell, 18), Some(index), "cell {cell} workspace");
    }
}

// REGRESSION: the battery popup shows exactly one glyph node, charging-aware,
// on the compiled flamewm-battery.rwr artifact for each charge bucket.
// MUTATION: keep a retired low node or project the wrong bucket in the menu.
#[test]
fn battery_menu_shows_exactly_one_glyph_on_real_artifact() {
    const BATTERY_ARTIFACT: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-battery.rwr"));
    let cases = [
        (5, PowerState::Discharging, "battery-icon-caution"),
        (15, PowerState::Discharging, "battery-icon-020"),
        (45, PowerState::Discharging, "battery-icon-050"),
        (100, PowerState::Discharging, "battery-icon-100"),
        (45, PowerState::Charging, "battery-icon-050-charging"),
    ];
    let ids = glyph_node_ids("battery-icon-");
    for (percent, state, expected) in cases {
        let power = power_snapshot(ServiceAvailability::Available, true, percent, state);
        let mut document = flamewm_ui_x11::decode_document(BATTERY_ARTIFACT)
            .expect("battery artifact must decode");
        project_battery_menu(&mut document, &power, 260.0).expect("battery menu projects");
        assert_eq!(
            lit_ids(&document, &ids, (300.0, 184.0)),
            vec![expected],
            "{percent}% {state:?}"
        );
    }
}

// REGRESSION: the tray battery button and its glyph must follow the power
// bucket on the compiled panel through every panel projection path: the
// sync `project` pass, the full async refresh, and a power-only SystemChanged
// scope. Visible = laid out with a non-zero box.
// OBSERVABLE: hidden only when the service is unavailable or no battery is
// present; charging and full batteries show one glyph (Caution 0-10,
// otherwise the level rounded up to 10%).
// MUTATION: drop the battery projection from one path (default markup stays
// hidden there, so that path's case fails) or skip the glyph bucket.
#[test]
fn tray_battery_button_follows_power_bucket_on_real_artifact() {
    type Projector = fn(&mut flamewm_ui_x11::UiDocument, &crate::ShellSnapshot);
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let _guard = crate::async_projection::icon_test_lock().lock();
    let glyphs = glyph_node_ids("tray-battery-");
    let avail = ServiceAvailability::Available;
    let cases: [(PowerSnapshot, Option<&str>); 14] = [
        (power_snapshot(avail, true, 87, PowerState::Unknown), None),
        (
            power_snapshot(avail, true, 45, PowerState::Discharging),
            Some("tray-battery-050"),
        ),
        (power_snapshot(avail, true, 45, PowerState::Unknown), None),
        (
            power_snapshot(avail, true, 15, PowerState::Discharging),
            Some("tray-battery-020"),
        ),
        (
            power_snapshot(avail, true, 5, PowerState::Discharging),
            Some("tray-battery-caution"),
        ),
        (
            power_snapshot(avail, true, 30, PowerState::Charging),
            Some("tray-battery-030-charging"),
        ),
        (
            power_snapshot(avail, true, 79, PowerState::Charging),
            Some("tray-battery-080-charging"),
        ),
        (
            power_snapshot(avail, true, 80, PowerState::Charging),
            Some("tray-battery-080-charging"),
        ),
        (
            power_snapshot(avail, true, 100, PowerState::Charging),
            Some("tray-battery-100-charging"),
        ),
        (
            power_snapshot(
                ServiceAvailability::Unavailable,
                true,
                40,
                PowerState::Discharging,
            ),
            None,
        ),
        (
            power_snapshot(avail, true, 79, PowerState::Discharging),
            Some("tray-battery-080"),
        ),
        (
            power_snapshot(avail, true, 80, PowerState::Discharging),
            Some("tray-battery-080"),
        ),
        (power_snapshot(avail, true, 100, PowerState::Full), None),
        (
            power_snapshot(avail, false, 45, PowerState::Discharging),
            None,
        ),
    ];
    for (power, expected) in cases {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system).power = power;
        let paths: [(&str, Projector); 3] = [
            ("sync project", |document, snapshot| {
                let mut resolver = flamewm_integrations_linux::icons::IconResolver::new(
                    std::path::PathBuf::new(),
                    Vec::new(),
                    Vec::new(),
                    0,
                );
                project(document, snapshot, &mut resolver).expect("sync panel projects");
            }),
            ("async full refresh", |document, snapshot| {
                crate::async_projection::project_panel_async(
                    document,
                    PanelView::first(snapshot),
                    None,
                    &mut Default::default(),
                )
                .expect("async panel projects");
            }),
            ("async system scope", |document, snapshot| {
                crate::async_projection::project_panel_for_changed(
                    document,
                    PanelView::first(snapshot),
                    None,
                    &mut Default::default(),
                    crate::runtime::ChangedDomains {
                        system: true,
                        ..crate::runtime::ChangedDomains::default()
                    },
                )
                .expect("system-scope panel projects");
            }),
        ];
        for (path, project_path) in paths {
            let mut document = decode_panel();
            project_path(&mut document, &snapshot);
            let viewport = (1080.0, 72.0);
            let button = box_width(&document, "tray-battery", viewport) > 0.0;
            assert_eq!(
                button,
                expected.is_some(),
                "{path}: button for {:?}",
                snapshot.system.power
            );
            let lit = lit_ids(&document, &glyphs, viewport);
            match expected {
                Some(glyph) => assert_eq!(
                    lit,
                    vec![glyph],
                    "{path}: glyph for {:?}",
                    snapshot.system.power
                ),
                None => assert!(
                    lit.is_empty(),
                    "{path}: no glyph while hidden for {:?}",
                    snapshot.system.power
                ),
            }
        }
    }
}

// REGRESSION: the tray battery matrix over state x percent x presence. The
// button shows iff present and charging, discharging or critically low; exactly one glyph is
// lit, and only the Charging case may light a `-charging` node.
// MUTATION: light the plain glyph while charging, or drop the charging
// hide rule at 80%.
#[test]
fn battery_tray_matrix_shows_one_glyph_and_charging_variant_only_while_charging() {
    let glyph_for = |percent: u8| match percent {
        15 => "020",
        45 => "050",
        79 | 80 => "080",
        100 => "100",
        other => panic!("matrix has no expected glyph for {other}%"),
    };
    let all_ids = glyph_node_ids("tray-battery-");
    for state in [
        PowerState::Charging,
        PowerState::Discharging,
        PowerState::Full,
        PowerState::Empty,
        PowerState::Unknown,
    ] {
        for percent in [15_u8, 45, 79, 80, 100] {
            for present in [true, false] {
                let power = power_snapshot(ServiceAvailability::Available, present, percent, state);
                let charging = state == PowerState::Charging;
                let idle = matches!(state, PowerState::Full | PowerState::Unknown)
                    || (state == PowerState::Empty && percent > 10);
                let visible = present && !idle;
                let mut document = decode_panel();
                project_battery_tray(&mut document, &power, TaskbarItems::default())
                    .expect("tray battery projects");
                let viewport = (1080.0, 72.0);
                assert_eq!(
                    box_width(&document, "tray-battery", viewport) > 0.0,
                    visible,
                    "{state:?} {percent}% present={present}"
                );
                let lit = lit_ids(&document, &all_ids, viewport);
                let expected = if visible {
                    let suffix = if charging { "-charging" } else { "" };
                    vec![format!("tray-battery-{}{suffix}", glyph_for(percent))]
                } else {
                    Vec::new()
                };
                assert_eq!(lit, expected, "{state:?} {percent}% present={present}");
            }
        }
    }
}

#[test]
fn volume_tray_glyph_follows_volume_thresholds() {
    use flamewm_ui_core::IconRole;
    let mut system = flamewm_api::system::SystemSnapshot::default();
    system.audio.availability = ServiceAvailability::Available;
    let items = TaskbarItems::default();
    for (percent, muted, expected) in [
        (0, false, IconRole::AudioLow),
        (32, false, IconRole::AudioLow),
        (33, false, IconRole::AudioMedium),
        (66, false, IconRole::AudioMedium),
        (67, false, IconRole::AudioHigh),
        (100, false, IconRole::AudioHigh),
        (0, true, IconRole::AudioMuted),
        (100, true, IconRole::AudioMuted),
    ] {
        system.audio.volume_percent = percent;
        system.audio.muted = muted;
        let state = tray_state(&system, items, None, 0);
        assert_eq!(state.volume_icon, expected, "{percent}% muted={muted}");
    }
}

#[test]
fn mic_badge_follows_the_default_input_mute_within_the_volume_tray() {
    use flamewm_api::system::{AudioEndpointKind, AudioEndpointSnapshot};
    let mut system = flamewm_api::system::SystemSnapshot::default();
    system.audio.availability = ServiceAvailability::Available;
    system.audio.endpoints = vec![AudioEndpointSnapshot {
        id: 7,
        kind: AudioEndpointKind::Source,
        name: "alsa_input.mic".to_owned(),
        description: String::new(),
        volume_percent: 60,
        muted: true,
        is_default: true,
    }];
    let items = TaskbarItems::default();
    assert!(tray_state(&system, items, None, 0).mic_muted);
    let no_volume = TaskbarItems {
        volume: false,
        ..items
    };
    assert!(!tray_state(&system, no_volume, None, 0).mic_muted);
    system.audio.endpoints[0].muted = false;
    assert!(!tray_state(&system, items, None, 0).mic_muted);
}

#[test]
fn mic_badge_node_is_declared_in_every_status_template() {
    // `apply_status_tray` writes this node in all three templates; a missing node fails the write.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for name in ["panel.html", "panel-vertical.html", "dock.html"] {
        let html = std::fs::read_to_string(format!("{root}/ui/shell/{name}"))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(
            html.contains(
                "id=\"tray-volume-mic-badge\" src=\"assets/breeze/audio-input-microphone-muted.svg\""
            ),
            "{name} lacks the mic badge node"
        );
    }
}

// REGRESSION: the tray volume glyph follows the core volume bucket on the
// compiled panel through every projection path: sync `project`, full async
// refresh, and a system-only SystemChanged scope. Exactly one of the four
// glyph nodes is lit for each bucket.
// MUTATION: toggle only the old high/muted pair, or drop the volume role from
// the tray state/key so async paths keep a stale bucket.
#[test]
fn tray_volume_glyph_follows_volume_bucket_on_real_artifact() {
    type Projector = fn(&mut flamewm_ui_x11::UiDocument, &crate::ShellSnapshot);
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let _guard = crate::async_projection::icon_test_lock().lock();
    let glyphs = [
        "tray-volume-icon",
        "tray-volume-medium-icon",
        "tray-volume-low-icon",
        "tray-volume-muted-icon",
    ]
    .map(String::from);
    let cases = [
        (0, false, "tray-volume-low-icon"),
        (32, false, "tray-volume-low-icon"),
        (33, false, "tray-volume-medium-icon"),
        (66, false, "tray-volume-medium-icon"),
        (67, false, "tray-volume-icon"),
        (100, false, "tray-volume-icon"),
        (0, true, "tray-volume-muted-icon"),
        (67, true, "tray-volume-muted-icon"),
    ];
    for (percent, muted, expected) in cases {
        let mut snapshot = crate::ShellSnapshot::default();
        {
            let system = std::rc::Rc::make_mut(&mut snapshot.system);
            system.audio.availability = ServiceAvailability::Available;
            system.audio.volume_percent = percent;
            system.audio.muted = muted;
        }
        let paths: [(&str, Projector); 3] = [
            ("sync project", |document, snapshot| {
                let mut resolver = flamewm_integrations_linux::icons::IconResolver::new(
                    std::path::PathBuf::new(),
                    Vec::new(),
                    Vec::new(),
                    0,
                );
                project(document, snapshot, &mut resolver).expect("sync panel projects");
            }),
            ("async full refresh", |document, snapshot| {
                crate::async_projection::project_panel_async(
                    document,
                    PanelView::first(snapshot),
                    None,
                    &mut Default::default(),
                )
                .expect("async panel projects");
            }),
            ("async system scope", |document, snapshot| {
                crate::async_projection::project_panel_for_changed(
                    document,
                    PanelView::first(snapshot),
                    None,
                    &mut Default::default(),
                    crate::runtime::ChangedDomains {
                        system: true,
                        ..crate::runtime::ChangedDomains::default()
                    },
                )
                .expect("system-scope panel projects");
            }),
        ];
        for (path, project_path) in paths {
            let mut document = decode_panel();
            project_path(&mut document, &snapshot);
            let viewport = (1080.0, 72.0);
            let lit = lit_ids(&document, &glyphs, viewport);
            assert_eq!(lit, vec![expected], "{path}: {percent}% muted={muted}");
        }
    }
}

#[test]
fn volume_tray_nodes_name_distinct_breeze_assets_in_every_template() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let templates = ["panel.html", "panel-vertical.html", "dock.html"].map(|name| {
        std::fs::read_to_string(format!("{root}/ui/shell/{name}"))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    });
    let icons = [
        ("tray-volume-icon", "audio-volume-high"),
        ("tray-volume-medium-icon", "audio-volume-medium"),
        ("tray-volume-low-icon", "audio-volume-low"),
        ("tray-volume-muted-icon", "audio-volume-muted"),
    ];
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for (id, asset) in icons {
        let node = format!("id=\"{id}\" src=\"assets/breeze/{asset}.svg\"");
        for (index, html) in templates.iter().enumerate() {
            assert!(
                html.contains(&node),
                "{} lacks {node}",
                ["panel.html", "panel-vertical.html", "dock.html"][index]
            );
        }
        let bytes = std::fs::read(format!("{root}/assets/web/breeze/{asset}.svg"))
            .unwrap_or_else(|error| panic!("{asset}.svg missing: {error}"));
        assert!(
            !seen.contains(&bytes),
            "{asset} repeats another volume bucket's asset"
        );
        seen.push(bytes);
    }
}

#[test]
fn battery_percentage_tracks_the_setting_and_live_charge() {
    let power = power_snapshot(
        ServiceAvailability::Available,
        true,
        67,
        PowerState::Discharging,
    );
    let mut document = decode_panel();
    {
        let mut recorded = crate::test_recorder::Recording::new(&mut document);
        project_battery_tray(&mut recorded, &power, TaskbarItems::default()).unwrap();
        assert_eq!(recorded.recorded.texts["tray-battery-percent"], "67%");
        assert!(recorded.recorded.visible["tray-battery-overlay"]);
        assert!(recorded.recorded.visible["tray-battery-percent"]);
    }
    let mut recorded = crate::test_recorder::Recording::new(&mut document);
    project_battery_tray(
        &mut recorded,
        &power,
        TaskbarItems {
            battery_percentage: false,
            ..TaskbarItems::default()
        },
    )
    .unwrap();
    assert!(recorded.recorded.visible["tray-battery"]);
    assert!(!recorded.recorded.visible["tray-battery-overlay"]);
    assert!(!recorded.recorded.visible["tray-battery-percent"]);
}

#[test]
fn battery_percentage_hides_in_full_and_not_charging_only_when_idle_hiding_is_on() {
    let mut document = decode_panel();
    for (state, hide_when_idle, shown) in [
        (PowerState::Full, true, false),
        (PowerState::Empty, true, false),
        (PowerState::Full, false, true),
        (PowerState::Charging, true, true),
        (PowerState::Discharging, true, true),
        (PowerState::Unknown, true, false),
    ] {
        let power = power_snapshot(ServiceAvailability::Available, true, 100, state);
        let mut recorded = crate::test_recorder::Recording::new(&mut document);
        project_battery_tray(
            &mut recorded,
            &power,
            TaskbarItems {
                battery_percentage_hide_when_idle: hide_when_idle,
                battery_only_when_relevant: false,
                ..TaskbarItems::default()
            },
        )
        .unwrap();
        // The icon stays; only the percentage overlay (and its text node) toggles.
        assert!(recorded.recorded.visible["tray-battery"], "{state:?}");
        assert_eq!(
            recorded.recorded.visible["tray-battery-overlay"], shown,
            "{state:?} hide={hide_when_idle}"
        );
        assert_eq!(
            recorded.recorded.visible["tray-battery-percent"], shown,
            "{state:?} hide={hide_when_idle}"
        );
    }
}

#[test]
fn inactive_workspaces_keep_the_same_fill_with_or_without_windows() {
    let mut snapshot = pager_snapshot(3, 0);
    snapshot.occupancy = vec![1, 2, 0];
    let mut document = flamewm_ui_x11::test_support::RecordingUiDoc::default();
    project_pager(&mut document, Some(&snapshot), false).unwrap();
    let occupied = &document.backgrounds["workspace-2"];
    let empty = &document.backgrounds["workspace-3"];
    assert_eq!(occupied, empty);
    assert_eq!(
        document.hover_backgrounds["workspace-2"],
        document.hover_backgrounds["workspace-3"]
    );
    assert_ne!(document.backgrounds["workspace-1"], *empty);
}

// Full cold-start panel pass against the real artifact: a refused write in
// any scope (task slots, geometry, pager, tray, clock) aborts the pass
// before the later nodes are written.
#[test]
fn full_panel_projection_succeeds_on_real_artifact() {
    let _scale = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    let _guard = crate::async_projection::icon_test_lock().lock();
    let mut document = decode_panel();
    let snapshot = crate::ShellSnapshot::default();
    crate::async_projection::project_panel_async(
        &mut document,
        PanelView::first(&snapshot),
        None,
        &mut Default::default(),
    )
    .unwrap_or_else(|error| panic!("full panel projection refused: {error}"));
}

// TRIGGER: taskbar_css_size edge branches or project_taskbar_height sizing.
#[test]
fn floating_taskbar_bar_sits_on_the_far_side_of_its_margin_strip() {
    use flamewm_api::panels::PanelSnapshot;
    use flamewm_api::PanelEdge;
    // Bar and window rects as `OutputPanel::panel_rect` / `window_rect` produce them at 100%
    // with an 8 px margin on a 1920x1080 output.
    let panel = |edge, bar: (i32, i32, i32, i32), window: (i32, i32, i32, i32)| PanelSnapshot {
        output: flamewm_api::OutputId::new("default"),
        edge,
        logical_size: 44,
        visible: true,
        geometry: flamewm_api::Rect::new(bar.0, bar.1, bar.2, bar.3),
        window: flamewm_api::Rect::new(window.0, window.1, window.2, window.3),
    };
    // Bottom: the window reaches the screen bottom and the bar is at its top, so no offset.
    let bottom = panel(PanelEdge::Bottom, (8, 1028, 1904, 44), (8, 1028, 1904, 52));
    assert_eq!(taskbar_css_offset(&bottom, 100), (0.0, 0.0));
    // Top: the window starts at the screen top and the bar sits below the strip.
    let top = panel(PanelEdge::Top, (8, 8, 1904, 44), (8, 0, 1904, 52));
    assert_eq!(taskbar_css_offset(&top, 100), (0.0, 8.0));
    // Left: the bar sits right of the strip.
    let left = panel(PanelEdge::Left, (8, 8, 44, 1064), (0, 8, 52, 1064));
    assert_eq!(taskbar_css_offset(&left, 100), (8.0, 0.0));
    // Right: the window ends at the screen right edge and the bar is at its left.
    let right = panel(PanelEdge::Right, (1868, 8, 44, 1064), (1868, 8, 52, 1064));
    assert_eq!(taskbar_css_offset(&right, 100), (0.0, 0.0));
    // Classic: window equals the bar, so there is nothing to offset.
    let classic = panel(PanelEdge::Top, (0, 0, 1920, 44), (0, 0, 1920, 44));
    assert_eq!(taskbar_css_offset(&classic, 100), (0.0, 0.0));
    // The bar keeps its own size: the size comes from the bar rect, not the taller window.
    assert_eq!(taskbar_css_size(&top, 100), (1904.0, 44.0));
    // 125%: the 8 px margin is 10 device px and the offset converts to CSS px.
    let scaled = panel(PanelEdge::Top, (10, 10, 1900, 55), (10, 0, 1900, 65));
    let (x, y) = taskbar_css_offset(&scaled, 125);
    assert_eq!(x, 0.0);
    assert!(
        (y - 8.0).abs() < 1e-4,
        "10 device px at 125% is 8 CSS px, got {y}"
    );
}

#[test]
fn taskbar_size_fills_panel_window_on_every_edge() {
    use flamewm_api::panels::PanelSnapshot;
    use flamewm_api::PanelEdge;
    let panel = |edge, width, height| PanelSnapshot {
        output: flamewm_api::OutputId::new("default"),
        edge,
        logical_size: 44,
        visible: true,
        geometry: flamewm_api::Rect::new(0, 0, width, height),
        window: flamewm_api::Rect::new(0, 0, width, height),
    };
    // Bottom/Top: width spans the window, height is the bar thickness.
    assert_eq!(
        taskbar_css_size(&panel(PanelEdge::Bottom, 1350, 44), 100),
        (1350.0, 44.0)
    );
    assert_eq!(
        taskbar_css_size(&panel(PanelEdge::Top, 1350, 44), 100),
        (1350.0, 44.0)
    );
    // Left/Right: thickness is the width, length spans the full window height.
    assert_eq!(
        taskbar_css_size(&panel(PanelEdge::Left, 44, 900), 100),
        (44.0, 900.0)
    );
    assert_eq!(
        taskbar_css_size(&panel(PanelEdge::Right, 44, 900), 100),
        (44.0, 900.0)
    );
    // Device px divide by the UI scale on a vertical edge too: 125% of 1125 device px is 900 CSS px.
    assert_eq!(
        taskbar_css_size(&panel(PanelEdge::Left, 55, 1125), 125),
        (44.0, 900.0)
    );
}

// TRIGGER: taskbar vertical axis swap in project_taskbar_metrics / project_task_slots_extent.
// MUTATION: pass `false` to the slot extent on a Left/Right panel, or swap the cross/run args.
#[test]
fn vertical_taskbar_stacks_task_slots_on_the_vertical_axis() {
    let _scale = taskbar_scale::test_lock();
    let mut doc = decode_panel();
    taskbar_scale::set_factor(taskbar_scale::scale_for_height(44));
    let (width, height) = (44.0_f32, 900.0_f32);
    doc.size("taskbar", width, height).expect("taskbar sizes");
    project_taskbar_metrics(&mut doc, true).expect("metrics project");
    project_task_slots_extent(&mut doc, 2, true, false).expect("slots extent");
    doc.visible("task-slot-1", true).expect("slot visible");
    doc.visible("task-slot-2", true).expect("slot visible");
    let (_, _, slots_w, slots_h) = doc
        .layout_box_by_id("task-slots", (width, height))
        .expect("task-slots has a box");
    assert!(
        slots_w <= width && slots_h > slots_w,
        "vertical task-slots must run down the bar: {slots_w}x{slots_h} in {width}x{height}"
    );
}

#[test]
fn usage_tray_cell_hides_below_the_clock_fit_threshold() {
    assert!(!super::usage_tray_fits(1080.0), "1080 px clips the clock");
    assert!(super::usage_tray_fits(1120.0));
}

/// The AI usage cell needs both a login (`TaskbarItems::usage`) and a bar wide enough for it.
#[test]
fn usage_cell_needs_a_login_and_a_wide_bar() {
    let system = flamewm_api::system::SystemSnapshot::default();
    let viewport = (1200.0, 72.0);
    for (usage, fits, expected) in [
        (true, true, true),
        (false, true, false),
        (true, false, false),
        (false, false, false),
    ] {
        let mut document = decode_panel();
        let items = TaskbarItems {
            usage,
            ..TaskbarItems::default()
        };
        project_status_tray(&mut document, &system, items, Some(fits))
            .expect("status tray projects");
        assert_eq!(
            box_width(&document, "tray-usage", viewport) > 0.0,
            expected,
            "usage={usage} fits={fits}"
        );
    }
}

#[test]
fn task_icon_device_edge_uses_the_even_snapped_css_edge() {
    let _guard = taskbar_scale::test_lock();
    taskbar_scale::set_factor(1.0);
    assert_eq!(task_icon_css_edge(), 24.0);
    assert_eq!(task_icon_device_px(None), 24);
    taskbar_scale::set_factor(1.65);
    assert_eq!(task_icon_css_edge(), 42.0);
    assert_eq!(task_icon_device_px(None), 42);
    taskbar_scale::set_factor(1.0);
}

// `#taskbar-gradient` is a full-bar `<img>` whose src is the Start logo SVG. The template draws it
// stretched over the whole bar until a projection hides it, so creation must hide it first.
// MUTATION: make `hide_taskbar_gradient_until_projected` a no-op or drop its call in create_panel_surface.
#[test]
fn taskbar_gradient_logo_is_hidden_at_creation_in_both_templates() {
    let artifacts: [&[u8]; 2] = [
        PANEL_ARTIFACT,
        include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-panel-vertical.rwr")),
    ];
    for artifact in artifacts {
        let mut doc =
            flamewm_ui_x11::decode_document(artifact).expect("panel artifact must decode");
        let painted = |doc: &flamewm_ui_x11::UiDocument| {
            doc.layout_box_by_id("taskbar-gradient", (1350.0, 44.0))
                .is_some_and(|(_, _, w, h)| w > 0.0 && h > 0.0)
        };
        assert!(
            painted(&doc),
            "template draws the logo over the bar before creation hides it"
        );
        crate::settings_projection::hide_taskbar_gradient_until_projected(&mut doc)
            .expect("gradient hides");
        assert!(
            !painted(&doc),
            "gradient logo still paints after creation hides it"
        );
    }
}
