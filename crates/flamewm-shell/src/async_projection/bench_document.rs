//! Start open and panel window-event benchmarks against the real compiled documents, without a
//! display: template decode, projection into a retained or fresh document, layout, icon rects.

use std::hint::black_box;

use flamewm_api::applications::DesktopApplication;
use flamewm_api::panels::{PanelSnapshot, TaskEntry, TaskEntryKind};
use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_api::{OutputId, PanelEdge, Rect, TaskEntryId, WindowRef, WorkspaceRef};
use flamewm_ui_x11::{decode_document, UiDocument};

use super::*;
use crate::runtime::ChangedDomains;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const START_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-start.rwr"));
const FLYOUT_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-start-flyout.rwr"));
const PANEL_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-panel.rwr"));

const APP_SCALES: [usize; 3] = [100, 1000, 5000];
const WINDOW_SCALES: [usize; 3] = [8, 64, 512];
const VIEWPORT: (f32, f32) = (1920.0, 1080.0);

fn decode(bytes: &'static [u8]) -> UiDocument {
    decode_document(bytes).expect("artifact decodes")
}

fn applications(count: usize) -> Vec<DesktopApplication> {
    const CATEGORIES: [&str; 4] = ["Development", "Graphics", "Network", "System"];
    (0..count)
        .map(|index| {
            tests::start_test_app(
                &format!("app{index}"),
                &format!("Application {index}"),
                CATEGORIES[index % CATEGORIES.len()],
            )
        })
        .collect()
}

fn rail(document: &mut UiDocument, model: &StartModel, category: StartCategory) {
    project_start_rail_with_category(
        document,
        model,
        category,
        "",
        &SessionCapabilities::default(),
        true,
        true,
        None,
        0,
        32,
        true,
    )
    .expect("rail projects");
}

fn flyout(document: &mut UiDocument, model: &StartModel, category: StartCategory, scroll: usize) {
    project_start_flyout_at(
        document,
        model,
        category,
        "",
        &SessionCapabilities::default(),
        None,
        scroll,
        false,
        32,
    )
    .expect("flyout projects");
}

#[test]
#[ignore = "benchmark"]
fn bench_start_surface_template() {
    for (name, bytes) in [
        ("decode_start", START_ARTIFACT),
        ("decode_flyout", FLYOUT_ARTIFACT),
        ("decode_panel", PANEL_ARTIFACT),
    ] {
        harness::bench("surface_template", name, 1, || {
            black_box(decode(black_box(bytes)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_start_open_documents() {
    for scale in APP_SCALES {
        let model = StartModel::new(applications(scale));
        let mut rail_document = decode(START_ARTIFACT);
        let mut flyout_document = decode(FLYOUT_ARTIFACT);
        rail(&mut rail_document, &model, StartCategory::Development);
        flyout(&mut flyout_document, &model, StartCategory::Development, 0);
        harness::bench("start_open_rail", "current_retained_reopen", scale, || {
            rail(
                &mut rail_document,
                black_box(&model),
                StartCategory::Development,
            );
        });
        harness::bench("start_open_rail", "fresh_document", scale, || {
            let mut document = decode(START_ARTIFACT);
            rail(&mut document, black_box(&model), StartCategory::Development);
            black_box(&document);
        });
        harness::bench(
            "start_open_flyout",
            "current_retained_reopen",
            scale,
            || {
                flyout(
                    &mut flyout_document,
                    black_box(&model),
                    StartCategory::Development,
                    0,
                );
            },
        );
        harness::bench("start_open_flyout", "fresh_document", scale, || {
            let mut document = decode(FLYOUT_ARTIFACT);
            flyout(
                &mut document,
                black_box(&model),
                StartCategory::Development,
                0,
            );
            black_box(&document);
        });
        let mut step = 0_usize;
        harness::bench("start_category_hover", "current", scale, || {
            step += 1;
            let category = if step % 2 == 0 {
                StartCategory::Development
            } else {
                StartCategory::Internet
            };
            rail(&mut rail_document, &model, category);
            flyout(&mut flyout_document, &model, category, 0);
        });
        harness::bench("start_scroll", "current", scale, || {
            step += 1;
            flyout(
                &mut flyout_document,
                &model,
                StartCategory::Development,
                step % 2,
            );
        });
        harness::bench("start_layout", "current_retained", scale, || {
            black_box(flyout_document.layout_box_by_id(START_FLYOUT_ROOT, black_box(VIEWPORT)));
        });
        harness::bench("start_layout", "after_scroll", scale, || {
            step += 1;
            flyout(
                &mut flyout_document,
                &model,
                StartCategory::Development,
                step % 2,
            );
            black_box(flyout_document.layout_box_by_id(START_FLYOUT_ROOT, VIEWPORT));
        });
    }
}

fn panel_snapshot(count: usize) -> ShellSnapshot {
    let mut snapshot = ShellSnapshot::default();
    snapshot.panels.panels.push(PanelSnapshot {
        output: OutputId::new("A"),
        edge: PanelEdge::Bottom,
        logical_size: 44,
        visible: true,
        geometry: Rect::new(0, 1036, 1920, 44),
        window: Rect::new(0, 1036, 1920, 44),
    });
    snapshot.applications = applications(200);
    snapshot.windows = (0..count)
        .map(|index| WindowSnapshot {
            reference: WindowRef::new(index as u64 + 1, 1),
            title: format!("Document {index} - Editor"),
            app_id: DesktopAppId::new(format!("app{}", index % 16)),
            outer_geometry: Rect::new(0, 0, 800, 600),
            restore_geometry: Rect::new(0, 0, 800, 600),
            state: WindowState::Normal,
            sticky: false,
            focused: index == 0,
            workspace: WorkspaceRef {
                index: 0,
                revision: 1,
            },
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        })
        .collect();
    snapshot.panels.tasks = snapshot
        .windows
        .iter()
        .enumerate()
        .map(|(index, window)| TaskEntry {
            id: TaskEntryId::window(window.reference),
            app_id: window.app_id.clone(),
            kind: TaskEntryKind::Window {
                window: window.reference,
            },
            order_index: index,
        })
        .collect();
    snapshot
}

fn windows_event(document: &mut UiDocument, snapshot: &ShellSnapshot, cache: &mut TaskIconCache) {
    let changed = ChangedDomains {
        windows: true,
        ..ChangedDomains::default()
    };
    project_panel_for_changed(document, PanelView::first(snapshot), None, cache, changed)
        .expect("panel projects");
}

#[test]
#[ignore = "benchmark"]
fn bench_panel_window_events() {
    let _guard = icon_test_lock().lock();
    for scale in WINDOW_SCALES {
        let base = panel_snapshot(scale);
        let mut focus_moved = base.clone();
        focus_moved.windows[0].focused = false;
        focus_moved.windows[1].focused = true;
        let mut closed = base.clone();
        closed.windows.pop();
        closed.panels.tasks.pop();
        for (name, other) in [
            ("unchanged", &base),
            ("focus", &focus_moved),
            ("open_close", &closed),
        ] {
            let mut document = decode(PANEL_ARTIFACT);
            let mut cache = TaskIconCache::default();
            windows_event(&mut document, &base, &mut cache);
            let mut step = 0_usize;
            harness::bench("panel_window_event", name, scale, || {
                step += 1;
                let snapshot = if step % 2 == 0 { &base } else { other };
                windows_event(&mut document, snapshot, &mut cache);
            });
        }
        let mut document = decode(PANEL_ARTIFACT);
        harness::bench(
            "panel_window_event",
            "focus_without_retention",
            scale,
            || {
                windows_event(&mut document, &focus_moved, &mut TaskIconCache::default());
            },
        );
        harness::bench("panel_task_key", "current_capture", scale, || {
            black_box(TaskCellsKey::capture(black_box(&base), &[], None));
        });
        // The per-window-event icon geometry pass, minus the X property writes.
        let output = OutputId::new("A");
        harness::bench("panel_icon_geometry", "current", scale, || {
            let slots = vec![(
                output.clone(),
                flamewm_shell_core::task_slot_windows_on_output_and_workspace(
                    black_box(&base.panels),
                    &base.windows,
                    Some(&output),
                    Some(0),
                ),
            )];
            black_box(
                crate::taskbar::tasks::icon_geometry::desired_output_slot_geometry(
                    &slots,
                    |_, index| {
                        let id = PanelView::TASK_SLOT_IDS.get(index)?;
                        document.layout_box_by_id(id, VIEWPORT)
                    },
                ),
            );
        });
    }
}
