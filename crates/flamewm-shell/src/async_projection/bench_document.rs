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

type Boxes = Vec<Option<(f32, f32, f32, f32)>>;

fn boxes(document: &UiDocument, ids: &[&str]) -> Boxes {
    ids.iter()
        .map(|id| document.layout_box_by_id(id, VIEWPORT))
        .collect()
}

fn start_boxes(document: &UiDocument) -> Boxes {
    boxes(
        document,
        &[START_FLYOUT_ROOT, "start-applications", "start-categories"],
    )
}

/// Two rail/flyout pairs: index 0 starts on Development, index 1 on Internet.
struct StartDocs {
    rail: [UiDocument; 2],
    fly: [UiDocument; 2],
    step: usize,
}

impl StartDocs {
    fn new(model: &StartModel) -> Self {
        let mut docs = Self {
            rail: [decode(START_ARTIFACT), decode(START_ARTIFACT)],
            fly: [decode(FLYOUT_ARTIFACT), decode(FLYOUT_ARTIFACT)],
            step: 0,
        };
        project_pair(&mut docs, 0, model, StartCategory::Development);
        project_pair(&mut docs, 1, model, StartCategory::Internet);
        docs
    }
}

fn project_pair(docs: &mut StartDocs, at: usize, model: &StartModel, category: StartCategory) {
    rail(&mut docs.rail[at], model, category);
    flyout(&mut docs.fly[at], model, category, 0);
}

type Hover = fn(&mut StartDocs, &StartModel, StartCategory) -> usize;

fn hover_current(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    project_pair(docs, 0, model, category);
    0
}

fn hover_flyout_first(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    flyout(&mut docs.fly[0], model, category, 0);
    rail(&mut docs.rail[0], model, category);
    0
}

fn hover_double_buffer(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    docs.step += 1;
    let at = docs.step % 2;
    project_pair(docs, at, model, category);
    at
}

fn hover_pair_per_category(
    docs: &mut StartDocs,
    model: &StartModel,
    category: StartCategory,
) -> usize {
    let at = usize::from(category == StartCategory::Internet);
    project_pair(docs, at, model, category);
    at
}

fn hover_prebuilt_swap(_: &mut StartDocs, _: &StartModel, category: StartCategory) -> usize {
    usize::from(category == StartCategory::Internet)
}

fn hover_fresh_both(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    docs.rail[0] = decode(START_ARTIFACT);
    docs.fly[0] = decode(FLYOUT_ARTIFACT);
    project_pair(docs, 0, model, category);
    0
}

fn hover_fresh_rail(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    docs.rail[0] = decode(START_ARTIFACT);
    project_pair(docs, 0, model, category);
    0
}

fn hover_fresh_flyout(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    docs.fly[0] = decode(FLYOUT_ARTIFACT);
    project_pair(docs, 0, model, category);
    0
}

fn hover_hide_first(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    docs.fly[0]
        .visible("start-applications", false)
        .expect("flyout list hides");
    project_pair(docs, 0, model, category);
    0
}

fn hover_flyout_twice(docs: &mut StartDocs, model: &StartModel, category: StartCategory) -> usize {
    project_pair(docs, 0, model, category);
    flyout(&mut docs.fly[0], model, category, 0);
    0
}

#[test]
#[ignore = "benchmark"]
fn bench_start_hover_variants() {
    let variants: [(&str, Hover); 9] = [
        ("flyout_first", hover_flyout_first),
        ("double_buffer", hover_double_buffer),
        ("pair_per_category", hover_pair_per_category),
        ("prebuilt_swap", hover_prebuilt_swap),
        ("fresh_both", hover_fresh_both),
        ("fresh_rail", hover_fresh_rail),
        ("fresh_flyout", hover_fresh_flyout),
        ("hide_list_first", hover_hide_first),
        ("flyout_twice", hover_flyout_twice),
    ];
    let categories = [StartCategory::Development, StartCategory::Internet];
    for scale in APP_SCALES {
        let model = StartModel::new(applications(scale));
        let mut reference = StartDocs::new(&model);
        let expected = categories.map(|category| {
            let at = hover_current(&mut reference, &model, category);
            (
                start_boxes(&reference.rail[at]),
                start_boxes(&reference.fly[at]),
            )
        });
        for (name, hover) in variants {
            let mut docs = StartDocs::new(&model);
            for (category, wanted) in categories.into_iter().zip(&expected) {
                let at = hover(&mut docs, &model, category);
                let got = (start_boxes(&docs.rail[at]), start_boxes(&docs.fly[at]));
                assert!(got == *wanted, "{name}");
            }
            let mut step = 0_usize;
            harness::bench("start_category_hover", name, scale, || {
                step += 1;
                black_box(hover(&mut docs, &model, categories[step % 2]));
            });
        }
    }
}

type Open = fn(&mut StartDocs, &StartModel) -> usize;

fn open_into(docs: &mut StartDocs, at: usize, model: &StartModel) -> usize {
    flyout(&mut docs.fly[at], model, StartCategory::Development, 0);
    at
}

fn open_current(docs: &mut StartDocs, model: &StartModel) -> usize {
    open_into(docs, 0, model)
}

fn open_double_buffer(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.step += 1;
    let at = docs.step % 2;
    open_into(docs, at, model)
}

fn open_twice(docs: &mut StartDocs, model: &StartModel) -> usize {
    open_into(docs, 0, model);
    open_into(docs, 0, model)
}

fn open_via_other_category(docs: &mut StartDocs, model: &StartModel) -> usize {
    flyout(&mut docs.fly[0], model, StartCategory::Internet, 0);
    open_into(docs, 0, model)
}

fn open_via_scroll(docs: &mut StartDocs, model: &StartModel) -> usize {
    flyout(&mut docs.fly[0], model, StartCategory::Development, 1);
    open_into(docs, 0, model)
}

fn open_hide_first(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.fly[0]
        .visible("start-applications", false)
        .expect("flyout list hides");
    open_into(docs, 0, model)
}

fn open_reset_size_first(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.fly[0]
        .size(START_FLYOUT_ROOT, 0.0, 0.0)
        .expect("flyout resizes");
    open_into(docs, 0, model)
}

fn open_keep_prebuilt(_: &mut StartDocs, _: &StartModel) -> usize {
    0
}

fn open_fresh_slot(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.fly[1] = decode(FLYOUT_ARTIFACT);
    open_into(docs, 1, model)
}

#[test]
#[ignore = "benchmark"]
fn bench_start_open_flyout_variants() {
    let variants: [(&str, Open); 8] = [
        ("double_buffer", open_double_buffer),
        ("project_twice", open_twice),
        ("via_other_category", open_via_other_category),
        ("via_scroll", open_via_scroll),
        ("hide_list_first", open_hide_first),
        ("reset_size_first", open_reset_size_first),
        ("keep_prebuilt", open_keep_prebuilt),
        ("fresh_into_slot", open_fresh_slot),
    ];
    for scale in APP_SCALES {
        let model = StartModel::new(applications(scale));
        let mut reference = StartDocs::new(&model);
        let at = open_current(&mut reference, &model);
        let expected = start_boxes(&reference.fly[at]);
        for (name, open) in variants {
            let mut docs = StartDocs::new(&model);
            for _ in 0..2 {
                let at = open(&mut docs, &model);
                assert!(start_boxes(&docs.fly[at]) == expected, "{name}");
            }
            harness::bench("start_open_flyout", name, scale, || {
                black_box(open(&mut docs, black_box(&model)));
            });
        }
    }
}

type RootBox = Option<(f32, f32, f32, f32)>;
type Layout = fn(&mut UiDocument, &mut RootBox) -> RootBox;

fn layout_current(document: &mut UiDocument, _: &mut RootBox) -> RootBox {
    document.layout_box_by_id(START_FLYOUT_ROOT, black_box(VIEWPORT))
}

fn layout_other_viewport_first(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    black_box(document.layout_box_by_id(START_FLYOUT_ROOT, (1280.0, 720.0)));
    layout_current(document, cache)
}

fn layout_value_cache(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    if cache.is_none() {
        *cache = document.layout_box_by_id(START_FLYOUT_ROOT, VIEWPORT);
    }
    *cache
}

fn layout_has_node_guard(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    if !document.has_node(START_FLYOUT_ROOT) {
        return None;
    }
    layout_current(document, cache)
}

fn layout_position_rewrite(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    document
        .position(START_FLYOUT_ROOT, 0.0, 0.0)
        .expect("flyout positions");
    layout_current(document, cache)
}

fn layout_visible_rewrite(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    document
        .visible("start-applications", true)
        .expect("flyout list shows");
    layout_current(document, cache)
}

fn layout_child_first(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    black_box(document.layout_box_by_id("start-applications", VIEWPORT));
    layout_current(document, cache)
}

fn layout_read_twice(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    black_box(layout_current(document, cache));
    layout_current(document, cache)
}

fn layout_foreground_clear_first(document: &mut UiDocument, cache: &mut RootBox) -> RootBox {
    document
        .foreground_clear(START_FLYOUT_ROOT)
        .expect("flyout foreground clears");
    layout_current(document, cache)
}

#[test]
#[ignore = "benchmark"]
fn bench_start_layout_variants() {
    let variants: [(&str, Layout); 8] = [
        ("other_viewport_first", layout_other_viewport_first),
        ("value_cache", layout_value_cache),
        ("has_node_guard", layout_has_node_guard),
        ("position_rewrite", layout_position_rewrite),
        ("visible_rewrite", layout_visible_rewrite),
        ("child_first", layout_child_first),
        ("read_twice", layout_read_twice),
        ("foreground_clear_first", layout_foreground_clear_first),
    ];
    for scale in APP_SCALES {
        let model = StartModel::new(applications(scale));
        let mut document = decode(FLYOUT_ARTIFACT);
        flyout(&mut document, &model, StartCategory::Development, 0);
        let expected = layout_current(&mut document, &mut None);
        for (name, layout) in variants {
            let mut cache = None;
            assert!(layout(&mut document, &mut cache) == expected, "{name}");
            harness::bench("start_layout", name, scale, || {
                black_box(layout(&mut document, &mut cache));
            });
        }
    }
}

type Keyed = fn(&ShellSnapshot, &TaskCellsKey) -> TaskCellsKey;

fn key_current(snapshot: &ShellSnapshot, _: &TaskCellsKey) -> TaskCellsKey {
    TaskCellsKey::capture(snapshot, &[], None)
}

fn key_clone_retained(_: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    retained.clone()
}

fn key_match_then_clone(snapshot: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    if retained.matches(snapshot, &[], None) {
        retained.clone()
    } else {
        key_current(snapshot, retained)
    }
}

fn key_capture_then_compare(snapshot: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    let next = key_current(snapshot, retained);
    if next == *retained {
        retained.clone()
    } else {
        next
    }
}

fn key_clone_into_scratch(_: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    let mut scratch = retained.clone();
    scratch.clone_from(retained);
    scratch
}

fn key_cow(snapshot: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    let next = if retained.matches(snapshot, &[], None) {
        std::borrow::Cow::Borrowed(retained)
    } else {
        std::borrow::Cow::Owned(key_current(snapshot, retained))
    };
    next.into_owned()
}

fn key_boxed(snapshot: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    *black_box(Box::new(key_current(snapshot, retained)))
}

fn key_from_cloned_snapshot(snapshot: &ShellSnapshot, retained: &TaskCellsKey) -> TaskCellsKey {
    key_current(&black_box(snapshot.clone()), retained)
}

#[test]
#[ignore = "benchmark"]
fn bench_panel_task_key_variants() {
    let variants: [(&str, Keyed); 7] = [
        ("clone_retained", key_clone_retained),
        ("match_then_clone", key_match_then_clone),
        ("capture_then_compare", key_capture_then_compare),
        ("clone_into_scratch", key_clone_into_scratch),
        ("cow", key_cow),
        ("boxed", key_boxed),
        ("from_cloned_snapshot", key_from_cloned_snapshot),
    ];
    for scale in WINDOW_SCALES {
        let snapshot = panel_snapshot(scale);
        let retained = TaskCellsKey::capture(&snapshot, &[], None);
        for (name, key) in variants {
            assert!(key(&snapshot, &retained) == retained, "{name}");
            harness::bench("panel_task_key", name, scale, || {
                black_box(key(black_box(&snapshot), &retained));
            });
        }
        // Borrowed forms that never build an owned key.
        harness::bench("panel_task_key", "match_only", scale, || {
            black_box(retained.matches(black_box(&snapshot), &[], None));
        });
        let shared = std::rc::Rc::new(retained.clone());
        assert!(*shared == retained, "rc_share");
        harness::bench("panel_task_key", "rc_share", scale, || {
            black_box(std::rc::Rc::clone(&shared));
        });
        let atomic = std::sync::Arc::new(retained.clone());
        assert!(*atomic == retained, "arc_share");
        harness::bench("panel_task_key", "arc_share", scale, || {
            black_box(std::sync::Arc::clone(&atomic));
        });
    }
}

const ALL_DOMAINS: ChangedDomains = ChangedDomains {
    windows: true,
    workspaces: true,
    panels: true,
    system: true,
    applications: true,
};

struct PanelDocs {
    documents: [UiDocument; 2],
    caches: [TaskIconCache; 2],
    key: Option<TaskCellsKey>,
}

fn panel_project(
    docs: &mut PanelDocs,
    at: usize,
    snapshot: &ShellSnapshot,
    changed: ChangedDomains,
) {
    project_panel_for_changed(
        &mut docs.documents[at],
        PanelView::first(snapshot),
        None,
        &mut docs.caches[at],
        changed,
    )
    .expect("panel projects");
}

impl PanelDocs {
    /// Document `i` starts fully projected from snapshot `i`.
    fn new(snapshots: &[ShellSnapshot; 2]) -> Self {
        let mut docs = Self {
            documents: [decode(PANEL_ARTIFACT), decode(PANEL_ARTIFACT)],
            caches: [TaskIconCache::default(), TaskIconCache::default()],
            key: None,
        };
        panel_project(&mut docs, 0, &snapshots[0], ALL_DOMAINS);
        panel_project(&mut docs, 1, &snapshots[1], ALL_DOMAINS);
        docs
    }
}

fn panel_boxes(document: &UiDocument) -> Boxes {
    boxes(document, &PanelView::TASK_SLOT_IDS)
}

type PanelEvent = fn(&mut PanelDocs, &[ShellSnapshot; 2], usize) -> usize;

fn windows_only() -> ChangedDomains {
    ChangedDomains {
        windows: true,
        ..ChangedDomains::default()
    }
}

fn event_current(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    panel_project(docs, 0, &snapshots[i], windows_only());
    0
}

fn event_with_workspaces(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    let changed = ChangedDomains {
        workspaces: true,
        ..windows_only()
    };
    panel_project(docs, 0, &snapshots[i], changed);
    0
}

fn event_all_domains(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    panel_project(docs, 0, &snapshots[i], ALL_DOMAINS);
    0
}

fn event_fresh_cache(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    docs.caches[0] = TaskIconCache::default();
    panel_project(docs, 0, &snapshots[i], windows_only());
    0
}

fn event_double_buffer(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    panel_project(docs, i, &snapshots[i], windows_only());
    i
}

fn event_key_guard(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    let unchanged = docs
        .key
        .as_ref()
        .is_some_and(|key| key.matches(&snapshots[i], &[], None));
    if !unchanged {
        panel_project(docs, 0, &snapshots[i], windows_only());
        docs.key = Some(TaskCellsKey::capture(&snapshots[i], &[], None));
    }
    0
}

fn event_prebuilt_swap(_: &mut PanelDocs, _: &[ShellSnapshot; 2], i: usize) -> usize {
    i
}

#[test]
#[ignore = "benchmark"]
fn bench_panel_window_event_variants() {
    let variants: [(&str, PanelEvent); 6] = [
        ("focus_with_workspaces", event_with_workspaces),
        ("focus_all_domains", event_all_domains),
        ("focus_fresh_cache", event_fresh_cache),
        ("focus_double_buffer", event_double_buffer),
        ("focus_key_guard", event_key_guard),
        ("focus_prebuilt_swap", event_prebuilt_swap),
    ];
    let _guard = icon_test_lock().lock();
    for scale in WINDOW_SCALES {
        let base = panel_snapshot(scale);
        let mut focus_moved = base.clone();
        focus_moved.windows[0].focused = false;
        focus_moved.windows[1].focused = true;
        let snapshots = [base, focus_moved];
        let mut reference = PanelDocs::new(&snapshots);
        let expected = [0, 1].map(|i| {
            let at = event_current(&mut reference, &snapshots, i);
            panel_boxes(&reference.documents[at])
        });
        for (name, event) in variants {
            let mut docs = PanelDocs::new(&snapshots);
            for (i, wanted) in expected.iter().enumerate() {
                let at = event(&mut docs, &snapshots, i);
                assert!(panel_boxes(&docs.documents[at]) == *wanted, "{name}");
            }
            let mut step = 0_usize;
            harness::bench("panel_window_event", name, scale, || {
                step += 1;
                black_box(event(&mut docs, &snapshots, step % 2));
            });
        }
    }
}

type Template = fn(&mut Option<UiDocument>);

fn template_current(slot: &mut Option<UiDocument>) {
    *slot = Some(decode(black_box(START_ARTIFACT)));
}

fn template_drop_first(slot: &mut Option<UiDocument>) {
    *slot = None;
    template_current(slot);
}

fn template_reuse_slot(slot: &mut Option<UiDocument>) {
    black_box(slot.get_or_insert_with(|| decode(START_ARTIFACT)));
}

fn template_heap_copy(slot: &mut Option<UiDocument>) {
    static COPY: std::sync::OnceLock<&'static [u8]> = std::sync::OnceLock::new();
    let bytes = COPY.get_or_init(|| Box::leak(START_ARTIFACT.to_vec().into_boxed_slice()));
    *slot = Some(decode(bytes));
}

fn template_keyboard_focus(slot: &mut Option<UiDocument>) {
    *slot = Some(decode(START_ARTIFACT).with_keyboard_focus());
}

fn template_file_drop(slot: &mut Option<UiDocument>) {
    *slot = Some(decode(START_ARTIFACT).with_file_drop_target());
}

fn template_validate_root(slot: &mut Option<UiDocument>) {
    let document = decode(START_ARTIFACT);
    black_box(document.has_node(START_FLYOUT_ROOT));
    *slot = Some(document);
}

fn template_prime_layout(slot: &mut Option<UiDocument>) {
    let document = decode(START_ARTIFACT);
    black_box(document.layout_box_by_id(START_FLYOUT_ROOT, VIEWPORT));
    *slot = Some(document);
}

#[test]
#[ignore = "benchmark"]
fn bench_start_surface_template_variants() {
    let variants: [(&str, Template); 8] = [
        ("current", template_current),
        ("drop_previous_first", template_drop_first),
        ("reuse_slot", template_reuse_slot),
        ("heap_copy_bytes", template_heap_copy),
        ("with_keyboard_focus", template_keyboard_focus),
        ("with_file_drop", template_file_drop),
        ("validate_root", template_validate_root),
        ("prime_layout", template_prime_layout),
    ];
    let expected = start_boxes(&decode(START_ARTIFACT));
    for (name, template) in variants {
        let mut slot = None;
        template(&mut slot);
        assert!(
            slot.as_ref().map(start_boxes).as_ref() == Some(&expected),
            "{name}"
        );
        harness::bench("surface_template", name, 1, || {
            template(&mut slot);
            black_box(&slot);
        });
    }
}

fn event_project_twice(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    event_current(docs, snapshots, i);
    event_current(docs, snapshots, i)
}

fn event_fresh_document(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    docs.documents[0] = decode(PANEL_ARTIFACT);
    docs.caches[0] = TaskIconCache::default();
    event_all_domains(docs, snapshots, i)
}

fn event_via_other(docs: &mut PanelDocs, snapshots: &[ShellSnapshot; 2], i: usize) -> usize {
    event_current(docs, snapshots, 1 - i);
    event_current(docs, snapshots, i)
}

#[test]
#[ignore = "benchmark"]
fn bench_open_close_variants() {
    let variants: [(&str, PanelEvent); 10] = [
        ("current", event_current),
        ("with_workspaces", event_with_workspaces),
        ("all_domains", event_all_domains),
        ("fresh_cache", event_fresh_cache),
        ("double_buffer", event_double_buffer),
        ("key_guard", event_key_guard),
        ("prebuilt_swap", event_prebuilt_swap),
        ("project_twice", event_project_twice),
        ("fresh_document", event_fresh_document),
        ("via_other", event_via_other),
    ];
    let _guard = icon_test_lock().lock();
    for scale in WINDOW_SCALES {
        let base = panel_snapshot(scale);
        let mut closed = base.clone();
        closed.windows.pop();
        closed.panels.tasks.pop();
        let snapshots = [base, closed];
        let mut reference = PanelDocs::new(&snapshots);
        let expected = [0, 1].map(|i| {
            let at = event_current(&mut reference, &snapshots, i);
            panel_boxes(&reference.documents[at])
        });
        for (name, event) in variants {
            let mut docs = PanelDocs::new(&snapshots);
            for (i, wanted) in expected.iter().enumerate() {
                let at = event(&mut docs, &snapshots, i);
                assert!(panel_boxes(&docs.documents[at]) == *wanted, "{name}");
            }
            let mut step = 0_usize;
            harness::bench("open_close", name, scale, || {
                step += 1;
                black_box(event(&mut docs, &snapshots, step % 2));
            });
        }
    }
}

type Slots = Vec<Option<WindowRef>>;
type Rects = Vec<(WindowRef, [u32; 4])>;
type Geometry = fn(&UiDocument, &ShellSnapshot, &OutputId) -> Rects;

fn geo_slots(snapshot: &ShellSnapshot, output: &OutputId) -> Slots {
    flamewm_shell_core::task_slot_windows_on_output_and_workspace(
        &snapshot.panels,
        &snapshot.windows,
        Some(output),
        Some(0),
    )
}

fn geo_rect(document: &UiDocument, index: usize) -> Option<(f32, f32, f32, f32)> {
    let id = PanelView::TASK_SLOT_IDS.get(index)?;
    document.layout_box_by_id(id, VIEWPORT)
}

fn geo_current(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    let slots = vec![(o.clone(), geo_slots(s, o))];
    crate::taskbar::tasks::icon_geometry::desired_output_slot_geometry(&slots, |_, i| {
        geo_rect(d, i)
    })
}

fn geo_single(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    crate::taskbar::tasks::icon_geometry::desired_slot_geometry(&geo_slots(s, o), |i| {
        geo_rect(d, i)
    })
}

fn geo_pair(
    d: &UiDocument,
    index: usize,
    window: Option<WindowRef>,
) -> Option<(WindowRef, [u32; 4])> {
    let (x, y, w, h) = geo_rect(d, index)?;
    Some((
        window?,
        crate::taskbar::tasks::icon_geometry::cardinal_rect(x, y, w, h),
    ))
}

fn geo_loop(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    let slots = geo_slots(s, o);
    let mut out = Vec::with_capacity(slots.len());
    for (i, window) in slots.into_iter().enumerate() {
        out.extend(geo_pair(d, i, window));
    }
    out
}

fn geo_zip_ids(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    geo_slots(s, o)
        .into_iter()
        .zip(PanelView::TASK_SLOT_IDS)
        .filter_map(|(window, id)| {
            let window = window?;
            let (x, y, w, h) = d.layout_box_by_id(id, VIEWPORT)?;
            let rect = crate::taskbar::tasks::icon_geometry::cardinal_rect(x, y, w, h);
            Some((window, rect))
        })
        .collect()
}

fn geo_capped(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    geo_slots(s, o)
        .into_iter()
        .take(PanelView::TASK_SLOT_IDS.len())
        .enumerate()
        .filter_map(|(i, window)| geo_pair(d, i, window))
        .collect()
}

fn geo_boxes_first(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    let all = panel_boxes(d);
    geo_slots(s, o)
        .into_iter()
        .zip(all)
        .filter_map(|(window, rect)| {
            let (x, y, w, h) = rect?;
            let rect = crate::taskbar::tasks::icon_geometry::cardinal_rect(x, y, w, h);
            Some((window?, rect))
        })
        .collect()
}

fn geo_reverse(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    let mut out: Rects = geo_slots(s, o)
        .into_iter()
        .enumerate()
        .rev()
        .filter_map(|(i, window)| geo_pair(d, i, window))
        .collect();
    out.reverse();
    out
}

fn geo_manual_round(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    let round = |v: f32| v.round().clamp(0.0, f32::from(u16::MAX)) as u32;
    geo_slots(s, o)
        .into_iter()
        .enumerate()
        .filter_map(|(i, window)| {
            let window = window?;
            let (x, y, w, h) = geo_rect(d, i)?;
            Some((window, [round(x), round(y), round(w), round(h)]))
        })
        .collect()
}

fn geo_from_states(d: &UiDocument, s: &ShellSnapshot, o: &OutputId) -> Rects {
    flamewm_shell_core::task_visual_states_on_output_and_workspace(
        &s.panels,
        &s.windows,
        &[],
        Some(o),
        Some(0),
    )
    .into_iter()
    .enumerate()
    .filter_map(|(i, state)| geo_pair(d, i, state.window))
    .collect()
}

fn geo_direct_tasks(d: &UiDocument, s: &ShellSnapshot, _: &OutputId) -> Rects {
    // Fixture windows are all local, unskipped and on workspace 0.
    s.panels
        .tasks
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| match entry.kind {
            TaskEntryKind::Window { window } => geo_pair(d, i, Some(window)),
            TaskEntryKind::PinnedSlot { window } => geo_pair(d, i, window),
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_panel_icon_geometry_variants() {
    let variants: [(&str, Geometry); 10] = [
        ("current", geo_current),
        ("single_output", geo_single),
        ("loop", geo_loop),
        ("zip_ids", geo_zip_ids),
        ("capped", geo_capped),
        ("boxes_first", geo_boxes_first),
        ("reverse", geo_reverse),
        ("manual_round", geo_manual_round),
        ("from_states", geo_from_states),
        ("direct_tasks", geo_direct_tasks),
    ];
    let _guard = icon_test_lock().lock();
    let output = OutputId::new("A");
    for scale in WINDOW_SCALES {
        let base = panel_snapshot(scale);
        let mut document = decode(PANEL_ARTIFACT);
        windows_event(&mut document, &base, &mut TaskIconCache::default());
        let expected = geo_current(&document, &base, &output);
        for (name, run) in variants {
            assert_eq!(run(&document, &base, &output), expected, "{name}");
            harness::bench("panel_icon_geometry", name, scale, || {
                black_box(run(black_box(&document), &base, &output));
            });
        }
    }
}

type Rail = fn(&mut StartDocs, &StartModel) -> usize;

fn rail_into(docs: &mut StartDocs, at: usize, model: &StartModel) -> usize {
    rail(&mut docs.rail[at], model, StartCategory::Development);
    at
}

fn rail_current(docs: &mut StartDocs, model: &StartModel) -> usize {
    rail_into(docs, 0, model)
}

fn rail_double_buffer(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.step += 1;
    let at = docs.step % 2;
    rail_into(docs, at, model)
}

fn rail_twice(docs: &mut StartDocs, model: &StartModel) -> usize {
    rail_into(docs, 0, model);
    rail_into(docs, 0, model)
}

fn rail_via_other(docs: &mut StartDocs, model: &StartModel) -> usize {
    rail(&mut docs.rail[0], model, StartCategory::Internet);
    rail_into(docs, 0, model)
}

fn rail_fresh(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.rail[1] = decode(START_ARTIFACT);
    rail_into(docs, 1, model)
}

fn rail_keep_prebuilt(_: &mut StartDocs, _: &StartModel) -> usize {
    0
}

fn rail_swap_pair(docs: &mut StartDocs, model: &StartModel) -> usize {
    docs.rail.swap(0, 1);
    rail_into(docs, 0, model)
}

fn rail_layout_before(docs: &mut StartDocs, model: &StartModel) -> usize {
    black_box(start_boxes(&docs.rail[0]));
    rail_into(docs, 0, model)
}

fn rail_both(docs: &mut StartDocs, model: &StartModel) -> usize {
    rail_into(docs, 1, model);
    rail_into(docs, 0, model)
}

fn rail_replace(docs: &mut StartDocs, model: &StartModel) -> usize {
    let mut document = decode(START_ARTIFACT);
    rail(&mut document, model, StartCategory::Development);
    docs.rail[0] = document;
    0
}

#[test]
#[ignore = "benchmark"]
fn bench_start_open_rail_variants() {
    let variants: [(&str, Rail); 10] = [
        ("current", rail_current),
        ("double_buffer", rail_double_buffer),
        ("project_twice", rail_twice),
        ("via_other_category", rail_via_other),
        ("fresh_into_slot", rail_fresh),
        ("keep_prebuilt", rail_keep_prebuilt),
        ("swap_pair", rail_swap_pair),
        ("layout_before", rail_layout_before),
        ("project_both", rail_both),
        ("replace_document", rail_replace),
    ];
    for scale in APP_SCALES {
        let model = StartModel::new(applications(scale));
        let mut reference = StartDocs::new(&model);
        let at = rail_current(&mut reference, &model);
        let expected = start_boxes(&reference.rail[at]);
        for (name, run) in variants {
            let mut docs = StartDocs::new(&model);
            for _ in 0..2 {
                let at = run(&mut docs, &model);
                assert!(start_boxes(&docs.rail[at]) == expected, "{name}");
            }
            harness::bench("start_open_rail", name, scale, || {
                black_box(run(&mut docs, black_box(&model)));
            });
        }
    }
}

type Scroll = fn(&mut StartDocs, &StartModel, usize) -> usize;

fn scroll_into(docs: &mut StartDocs, at: usize, model: &StartModel, scroll: usize) -> usize {
    flyout(&mut docs.fly[at], model, StartCategory::Development, scroll);
    at
}

fn scroll_current(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    scroll_into(docs, 0, model, scroll)
}

fn scroll_double_buffer(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    scroll_into(docs, scroll % 2, model, scroll)
}

fn scroll_twice(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    scroll_into(docs, 0, model, scroll);
    scroll_into(docs, 0, model, scroll)
}

fn scroll_via_other_offset(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    scroll_into(docs, 0, model, 1 - scroll);
    scroll_into(docs, 0, model, scroll)
}

fn scroll_via_other_category(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    flyout(&mut docs.fly[0], model, StartCategory::Internet, 0);
    scroll_into(docs, 0, model, scroll)
}

fn scroll_fresh(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    docs.fly[1] = decode(FLYOUT_ARTIFACT);
    scroll_into(docs, 1, model, scroll)
}

fn scroll_layout_before(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    black_box(start_boxes(&docs.fly[0]));
    scroll_into(docs, 0, model, scroll)
}

fn scroll_swap_pair(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    docs.fly.swap(0, 1);
    scroll_into(docs, 0, model, scroll)
}

fn scroll_via_zero(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    scroll_into(docs, 0, model, 0);
    scroll_into(docs, 0, model, scroll)
}

fn scroll_prebuilt(docs: &mut StartDocs, model: &StartModel, scroll: usize) -> usize {
    // The first two calls build one document per offset; later calls only pick one.
    if docs.step < 2 {
        docs.step += 1;
        scroll_into(docs, scroll, model, scroll);
    }
    scroll
}

#[test]
#[ignore = "benchmark"]
fn bench_start_scroll_variants() {
    let variants: [(&str, Scroll); 10] = [
        ("current", scroll_current),
        ("double_buffer", scroll_double_buffer),
        ("project_twice", scroll_twice),
        ("via_other_offset", scroll_via_other_offset),
        ("via_other_category", scroll_via_other_category),
        ("fresh_into_slot", scroll_fresh),
        ("layout_before", scroll_layout_before),
        ("swap_pair", scroll_swap_pair),
        ("via_zero", scroll_via_zero),
        ("prebuilt_swap", scroll_prebuilt),
    ];
    for scale in APP_SCALES {
        let model = StartModel::new(applications(scale));
        let mut reference = StartDocs::new(&model);
        let expected = [0, 1].map(|scroll| {
            let at = scroll_current(&mut reference, &model, scroll);
            start_boxes(&reference.fly[at])
        });
        for (name, run) in variants {
            let mut docs = StartDocs::new(&model);
            for (scroll, wanted) in expected.iter().enumerate() {
                let at = run(&mut docs, &model, scroll);
                assert!(start_boxes(&docs.fly[at]) == *wanted, "{name}");
            }
            let mut step = 0_usize;
            harness::bench("start_scroll", name, scale, || {
                step += 1;
                black_box(run(&mut docs, black_box(&model), step % 2));
            });
        }
    }
}
