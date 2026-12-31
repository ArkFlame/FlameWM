//! Panel benchmarks: task list on window events, workspace pager, dock and clock ticks.
//!
#![allow(clippy::type_complexity)] // bench scaffolding

use std::collections::HashMap;
use std::hint::black_box;

use flamewm_api::applications::DesktopApplication;
use flamewm_api::panels::{PanelsSnapshot, TaskEntry, TaskEntryKind};
use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_api::workspace::WorkspaceSnapshot;
use flamewm_api::{DesktopAppId, OutputId, Rect, TaskEntryId, WindowRef, WorkspaceRef};

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 3] = [8, 64, 512];

fn windows(count: usize) -> Vec<WindowSnapshot> {
    (0..count)
        .map(|index| WindowSnapshot {
            reference: WindowRef::new(index as u64, 1),
            title: format!("Document {index} - Editor"),
            app_id: DesktopAppId::new(format!("app{}", index % 16)),
            outer_geometry: Rect::new(0, 0, 800, 600),
            restore_geometry: Rect::new(0, 0, 800, 600),
            state: WindowState::Normal,
            sticky: false,
            focused: index == 0,
            workspace: WorkspaceRef {
                index: (index % 4) as _,
                revision: 1,
            },
            output: OutputId::new(if index % 2 == 0 { "A" } else { "B" }),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        })
        .collect()
}

fn panels(count: usize) -> PanelsSnapshot {
    PanelsSnapshot {
        revision: 1,
        panels: Vec::new(),
        tasks: (0..count)
            .map(|index| {
                let window = WindowRef::new(index as u64, 1);
                TaskEntry {
                    id: TaskEntryId::window(window),
                    app_id: DesktopAppId::new(format!("app{}", index % 16)),
                    kind: TaskEntryKind::Window { window },
                    order_index: index,
                }
            })
            .collect(),
        pinned_apps: Vec::new(),
    }
}

fn applications(count: usize) -> Vec<DesktopApplication> {
    (0..count)
        .map(|index| DesktopApplication {
            id: DesktopAppId::new(format!("app{index}")),
            name: format!("Application {index}"),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: format!("icon-{index}"),
            categories: Vec::new(),
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_task_states() {
    let apps = applications(200);
    let output = OutputId::new("A");
    for scale in SCALES {
        let panels = panels(scale);
        let windows = windows(scale);
        harness::bench("task_states", "current", scale, || {
            black_box(task_visual_states_on_output_and_workspace(
                black_box(&panels),
                &windows,
                &apps,
                Some(&output),
                Some(0),
            ));
        });
        harness::bench("task_states", "one_changed_entry", scale, || {
            let subset = PanelsSnapshot {
                revision: 1,
                panels: Vec::new(),
                tasks: panels.tasks[..1].to_vec(),
                pinned_apps: Vec::new(),
            };
            black_box(task_visual_states_on_output_and_workspace(
                black_box(&subset),
                &windows,
                &apps,
                Some(&output),
                Some(0),
            ));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_task_slot_count() {
    let output = OutputId::new("A");
    for scale in SCALES {
        let panels = panels(scale);
        let windows = windows(scale);
        harness::bench("task_slot_count", "current_linear", scale, || {
            black_box(task_slot_count_on_output_and_workspace(
                black_box(&panels),
                &windows,
                Some(&output),
                Some(0),
            ));
        });
        harness::bench("task_slot_count", "hash_index", scale, || {
            let index: HashMap<WindowRef, &WindowSnapshot> = black_box(&windows)
                .iter()
                .map(|item| (item.reference, item))
                .collect();
            let count = panels
                .tasks
                .iter()
                .filter(|entry| {
                    let TaskEntryKind::Window { window } = entry.kind else {
                        return true;
                    };
                    index.get(&window).is_none_or(|item| {
                        item.output == output
                            && (item.sticky || item.workspace.index == 0)
                            && !item.skip_taskbar
                    })
                })
                .count();
            black_box(count);
        });
        harness::bench("task_slot_count", "from_states", scale, || {
            black_box(
                task_visual_states_on_output_and_workspace(
                    black_box(&panels),
                    &windows,
                    &[],
                    Some(&output),
                    Some(0),
                )
                .len(),
            );
        });
        harness::bench("task_slot_count", "slot_windows", scale, || {
            black_box(task_slot_windows_on_output_and_workspace(
                black_box(&panels),
                &windows,
                Some(&output),
                Some(0),
            ));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_workspace_pager() {
    for scale in [4_usize, 18] {
        let snapshot = WorkspaceSnapshot {
            revision: 1,
            count: scale,
            active_index: 1,
            last_index: None,
            names: vec!["Workspace".to_owned(); scale],
            occupancy: vec![1; scale],
        };
        harness::bench("workspace_pager", "current_project", scale, || {
            black_box(workspaces::project(black_box(Some(&snapshot))));
        });
        harness::bench("workspace_pager", "flags_only", scale, || {
            for index in 0..black_box(&snapshot).count {
                black_box((
                    workspaces::pager_cell(index, snapshot.count),
                    index == snapshot.active_index,
                    snapshot
                        .occupancy
                        .get(index)
                        .is_some_and(|count| *count > 0),
                ));
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_dock_update() {
    for scale in SCALES {
        let windows = windows(scale);
        let pinned: Vec<String> = (0..8).map(|index| format!("app{index}")).collect();
        let running: Vec<String> = (0..scale)
            .map(|index| format!("app{}", index % 16))
            .collect();
        harness::bench("dock_update", "merge_dock", scale, || {
            black_box(dock::merge_dock(black_box(&pinned), &running, true));
        });
        harness::bench("dock_update", "state_per_app", scale, || {
            for app in &pinned {
                black_box(dock::dock_entry_state(black_box(app), &windows));
            }
        });
        harness::bench("dock_update", "windows_per_app", scale, || {
            for app in &pinned {
                black_box(dock::windows_for_app(black_box(app), &windows));
            }
        });
        harness::bench("dock_update", "grouped_once", scale, || {
            let mut groups: HashMap<&str, Vec<&WindowSnapshot>> = HashMap::new();
            for window in black_box(&windows) {
                groups
                    .entry(window.app_id.as_str())
                    .or_default()
                    .push(window);
            }
            for app in &pinned {
                black_box(groups.get(app.as_str()));
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_clock_schedule() {
    harness::bench("clock_schedule", "shows_seconds", 1, || {
        black_box(clock::clock_shows_seconds(black_box("%H:%M")));
    });
    harness::bench("clock_schedule", "next_delay", 1, || {
        black_box(clock::wall_clock_delay_ms(
            black_box(1_790_000_123_456),
            false,
        ));
    });
}

type Merge = fn(&[String], &[String]) -> dock::DockLayout;

fn merge_current(pinned: &[String], running: &[String]) -> dock::DockLayout {
    dock::merge_dock(pinned, running, true)
}

/// Same merge as production, with the identity test supplied by the variant.
fn merge_with(
    pinned: &[String],
    running: &[String],
    mut same: impl FnMut(&str, &str) -> bool,
) -> dock::DockLayout {
    let mut entries: Vec<dock::DockEntry> = Vec::with_capacity(pinned.len() + running.len());
    for id in pinned {
        if id.is_empty() || entries.iter().any(|entry| same(id, &entry.app_id)) {
            continue;
        }
        entries.push(dock::DockEntry {
            app_id: id.clone(),
            pinned: true,
            running: running.iter().any(|other| same(id, other)),
        });
    }
    let pinned_count = entries.len();
    for id in running {
        if id.is_empty() || entries.iter().any(|entry| same(id, &entry.app_id)) {
            continue;
        }
        entries.push(dock::DockEntry {
            app_id: id.clone(),
            pinned: false,
            running: true,
        });
    }
    let separator_after =
        (pinned_count > 0 && entries.len() > pinned_count).then(|| pinned_count - 1);
    dock::DockLayout {
        entries,
        separator_after,
        trash_separator_after: None,
        overflow: 0,
        hidden_pins: Vec::new(),
    }
}

fn known_ids<'a>(pinned: &'a [String], running: &'a [String]) -> Vec<&'a str> {
    pinned.iter().chain(running).map(String::as_str).collect()
}

fn same_among(left: &str, right: &str, known: &[&str]) -> bool {
    flamewm_api::app_identity::same_identity_among(left, right, known)
}

fn merge_sorted_known(pinned: &[String], running: &[String]) -> dock::DockLayout {
    let mut known = known_ids(pinned, running);
    known.sort_unstable();
    known.dedup();
    merge_with(pinned, running, |a, b| same_among(a, b, &known))
}

fn merge_equal_shortcut(pinned: &[String], running: &[String]) -> dock::DockLayout {
    let known = known_ids(pinned, running);
    merge_with(pinned, running, |a, b| a == b || same_among(a, b, &known))
}

fn merge_unique_running(pinned: &[String], running: &[String]) -> dock::DockLayout {
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<String> = running
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .cloned()
        .collect();
    dock::merge_dock(pinned, &unique, true)
}

fn merge_btree_unique_running(pinned: &[String], running: &[String]) -> dock::DockLayout {
    let mut seen = std::collections::BTreeSet::new();
    let unique: Vec<String> = running
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .cloned()
        .collect();
    dock::merge_dock(pinned, &unique, true)
}

fn merge_memo_identity(pinned: &[String], running: &[String]) -> dock::DockLayout {
    let known = known_ids(pinned, running);
    let mut memo: HashMap<(String, String), bool> = HashMap::new();
    merge_with(pinned, running, |a, b| {
        *memo
            .entry((a.to_owned(), b.to_owned()))
            .or_insert_with(|| same_among(a, b, &known))
    })
}

/// Exact ids only: equal to production while no id is an alias of another.
fn merge_exact_ids(pinned: &[String], running: &[String]) -> dock::DockLayout {
    merge_with(pinned, running, |a, b| a == b)
}

#[test]
#[ignore = "benchmark"]
fn bench_dock_update_variants() {
    let variants: [(&str, Merge); 7] = [
        ("current", merge_current),
        ("sorted_known", merge_sorted_known),
        ("equal_shortcut", merge_equal_shortcut),
        ("unique_running_hash", merge_unique_running),
        ("unique_running_btree", merge_btree_unique_running),
        ("memo_identity", merge_memo_identity),
        ("exact_ids_only", merge_exact_ids),
    ];
    for scale in SCALES {
        let pinned: Vec<String> = (0..8).map(|index| format!("app{index}")).collect();
        let running: Vec<String> = (0..scale)
            .map(|index| format!("app{}", index % 16))
            .collect();
        let expected = merge_current(&pinned, &running);
        for (name, merge) in variants {
            assert_eq!(merge(&pinned, &running), expected, "{name}");
            harness::bench("dock_update", name, scale, || {
                black_box(merge(black_box(&pinned), &running));
            });
        }
    }
}

fn listed<'a>(
    entry: &TaskEntry,
    found: Option<&'a WindowSnapshot>,
    output: &OutputId,
) -> Option<(Option<WindowRef>, Option<&'a WindowSnapshot>)> {
    let TaskEntryKind::Window { window } = entry.kind else {
        unreachable!("fixture tasks are windows");
    };
    match found {
        Some(item)
            if &item.output != output
                || (!item.sticky && item.workspace.index != 0)
                || item.skip_taskbar =>
        {
            None
        }
        other => Some((Some(window), other)),
    }
}

fn window_ref(entry: &TaskEntry) -> WindowRef {
    match entry.kind {
        TaskEntryKind::Window { window } => window,
        TaskEntryKind::PinnedSlot { .. } => unreachable!("fixture tasks are windows"),
    }
}

fn state(
    entry: &TaskEntry,
    window: Option<WindowRef>,
    snapshot: Option<&WindowSnapshot>,
    app: Option<&DesktopApplication>,
) -> TaskVisualState {
    let icon_name = match app {
        Some(app) if !app.icon_name.is_empty() => app.icon_name.clone(),
        _ => entry.app_id.as_str().to_owned(),
    };
    TaskVisualState {
        id: entry.id.clone(),
        app_id: entry.app_id.clone(),
        window,
        icon_name,
        running: window.is_some(),
        focused: snapshot.is_some_and(|item| item.focused),
        minimized: snapshot.is_some_and(|item| item.state == WindowState::Minimized),
        unresponsive: snapshot.is_some_and(|item| item.unresponsive),
        attention: snapshot.is_some_and(|item| item.attention && !item.focused),
    }
}

fn states_by<'a>(
    panels: &PanelsSnapshot,
    output: &OutputId,
    window: impl Fn(WindowRef) -> Option<&'a WindowSnapshot>,
    app: impl Fn(&str) -> Option<&'a DesktopApplication>,
) -> Vec<TaskVisualState> {
    panels
        .tasks
        .iter()
        .filter_map(|entry| {
            let (reference, snapshot) = listed(entry, window(window_ref(entry)), output)?;
            Some(state(
                entry,
                reference,
                snapshot,
                app(entry.app_id.as_str()),
            ))
        })
        .collect()
}

type States = fn(
    &PanelsSnapshot,
    &[WindowSnapshot],
    &[DesktopApplication],
    &OutputId,
) -> Vec<TaskVisualState>;

fn states_current(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    task_visual_states_on_output_and_workspace(p, w, a, Some(o), Some(0))
}

fn states_linear(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    states_by(
        p,
        o,
        |r| w.iter().find(|x| x.reference == r),
        |id| a.iter().find(|x| x.id.as_str() == id),
    )
}

fn states_hash(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    let wi: HashMap<WindowRef, &WindowSnapshot> = w.iter().map(|x| (x.reference, x)).collect();
    let ai: HashMap<&str, &DesktopApplication> = a.iter().map(|x| (x.id.as_str(), x)).collect();
    states_by(p, o, |r| wi.get(&r).copied(), |id| ai.get(id).copied())
}

fn states_sorted(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    let mut ai: Vec<&DesktopApplication> = a.iter().collect();
    ai.sort_by(|x, y| x.id.as_str().cmp(y.id.as_str()));
    states_by(
        p,
        o,
        |r| w.iter().find(|x| x.reference == r),
        |id| {
            ai.binary_search_by(|x| x.id.as_str().cmp(id))
                .ok()
                .map(|i| ai[i])
        },
    )
}

fn states_direct(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    states_by(
        p,
        o,
        |r| (0..w.len()).rev().map(|i| &w[i]).find(|x| x.reference == r),
        |id| {
            let index: usize = id.strip_prefix("app")?.parse().ok()?;
            a.get(index).filter(|x| x.id.as_str() == id)
        },
    )
}

fn states_cursor(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    let cursor = std::cell::Cell::new(0);
    states_by(
        p,
        o,
        |r| {
            let start = cursor.get();
            let at = (start..w.len())
                .chain(0..start)
                .find(|&i| w[i].reference == r)?;
            cursor.set(at + 1);
            Some(&w[at])
        },
        |id| a.iter().find(|x| x.id.as_str() == id),
    )
}

fn states_app_memo(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    let memo = std::cell::RefCell::new(HashMap::<String, Option<usize>>::new());
    states_by(
        p,
        o,
        |r| w.iter().find(|x| x.reference == r),
        |id| {
            let at = *memo
                .borrow_mut()
                .entry(id.to_owned())
                .or_insert_with(|| a.iter().position(|x| x.id.as_str() == id));
            at.map(|i| &a[i])
        },
    )
}

fn states_btree(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    let wi: std::collections::BTreeMap<String, &WindowSnapshot> = w
        .iter()
        .map(|x| (format!("{:?}", x.reference), x))
        .collect();
    let ai: std::collections::BTreeMap<&str, &DesktopApplication> =
        a.iter().map(|x| (x.id.as_str(), x)).collect();
    states_by(
        p,
        o,
        |r| wi.get(&format!("{r:?}")).copied(),
        |id| ai.get(id).copied(),
    )
}

fn states_prefiltered(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    let wi: HashMap<WindowRef, &WindowSnapshot> = w.iter().map(|x| (x.reference, x)).collect();
    let kept: Vec<_> = p
        .tasks
        .iter()
        .filter_map(|e| listed(e, wi.get(&window_ref(e)).copied(), o).map(|l| (e, l)))
        .collect();
    let mut out = Vec::with_capacity(kept.len());
    for (e, (r, s)) in kept {
        let app = a.iter().find(|x| x.id == e.app_id);
        out.push(state(e, r, s, app));
    }
    out
}

fn states_chunked(
    p: &PanelsSnapshot,
    w: &[WindowSnapshot],
    a: &[DesktopApplication],
    o: &OutputId,
) -> Vec<TaskVisualState> {
    p.tasks
        .chunks(16)
        .flat_map(|chunk| {
            let part = PanelsSnapshot {
                revision: p.revision,
                panels: Vec::new(),
                tasks: chunk.to_vec(),
                pinned_apps: Vec::new(),
            };
            task_visual_states_on_output_and_workspace(&part, w, a, Some(o), Some(0))
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_task_states_variants() {
    let variants: [(&str, States); 10] = [
        ("current", states_current),
        ("linear", states_linear),
        ("hash", states_hash),
        ("sorted_apps", states_sorted),
        ("direct_apps", states_direct),
        ("cursor", states_cursor),
        ("app_memo", states_app_memo),
        ("btree", states_btree),
        ("prefiltered", states_prefiltered),
        ("chunked", states_chunked),
    ];
    let apps = applications(200);
    let output = OutputId::new("A");
    for scale in SCALES {
        let panels = panels(scale);
        let windows = windows(scale);
        let expected = states_current(&panels, &windows, &apps, &output);
        for (name, run) in variants {
            assert_eq!(run(&panels, &windows, &apps, &output), expected, "{name}");
            harness::bench("task_states", name, scale, || {
                black_box(run(black_box(&panels), &windows, &apps, &output));
            });
        }
    }
}

type Count = fn(&PanelsSnapshot, &[WindowSnapshot], &OutputId) -> usize;

fn visible(item: &WindowSnapshot, output: &OutputId) -> bool {
    item.output == *output && (item.sticky || item.workspace.index == 0) && !item.skip_taskbar
}

fn count_current(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    task_slot_count_on_output_and_workspace(p, w, Some(o), Some(0))
}

fn count_hash(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    let index: HashMap<WindowRef, &WindowSnapshot> = w.iter().map(|x| (x.reference, x)).collect();
    p.tasks
        .iter()
        .filter(|e| index.get(&window_ref(e)).is_none_or(|x| visible(x, o)))
        .count()
}

fn count_from_states(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    task_visual_states_on_output_and_workspace(p, w, &[], Some(o), Some(0)).len()
}

fn count_slot_windows(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    task_slot_windows_on_output_and_workspace(p, w, Some(o), Some(0)).len()
}

fn count_subtract_hidden(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    p.tasks.len()
        - p.tasks
            .iter()
            .filter(|e| {
                w.iter()
                    .find(|x| x.reference == window_ref(e))
                    .is_some_and(|x| !visible(x, o))
            })
            .count()
}

fn count_hidden_set(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    let hidden: std::collections::HashSet<WindowRef> = w
        .iter()
        .filter(|x| !visible(x, o))
        .map(|x| x.reference)
        .collect();
    p.tasks
        .iter()
        .filter(|e| !hidden.contains(&window_ref(e)))
        .count()
}

fn count_fold(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    p.tasks.iter().fold(0, |n, e| {
        n + usize::from(listed(e, w.iter().find(|x| x.reference == window_ref(e)), o).is_some())
    })
}

fn count_cursor(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    let mut start = 0;
    let mut count = 0;
    for e in &p.tasks {
        let at = (start..w.len())
            .chain(0..start)
            .find(|&i| w[i].reference == window_ref(e));
        if let Some(at) = at {
            start = at + 1;
        }
        count += usize::from(at.is_none_or(|i| visible(&w[i], o)));
    }
    count
}

fn count_partition(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    let (shown, _): (Vec<&TaskEntry>, Vec<&TaskEntry>) = p.tasks.iter().partition(|e| {
        w.iter()
            .find(|x| x.reference == window_ref(e))
            .is_none_or(|x| visible(x, o))
    });
    shown.len()
}

fn count_reverse(p: &PanelsSnapshot, w: &[WindowSnapshot], o: &OutputId) -> usize {
    p.tasks
        .iter()
        .rev()
        .filter(|e| {
            w.iter()
                .rfind(|x| x.reference == window_ref(e))
                .is_none_or(|x| visible(x, o))
        })
        .count()
}

#[test]
#[ignore = "benchmark"]
fn bench_task_slot_count_variants() {
    let variants: [(&str, Count); 10] = [
        ("current", count_current),
        ("hash", count_hash),
        ("from_states", count_from_states),
        ("slot_windows", count_slot_windows),
        ("subtract_hidden", count_subtract_hidden),
        ("hidden_set", count_hidden_set),
        ("fold", count_fold),
        ("cursor", count_cursor),
        ("partition", count_partition),
        ("reverse", count_reverse),
    ];
    let output = OutputId::new("A");
    for scale in SCALES {
        let panels = panels(scale);
        let windows = windows(scale);
        let expected = count_current(&panels, &windows, &output);
        for (name, run) in variants {
            assert_eq!(run(&panels, &windows, &output), expected, "{name}");
            harness::bench("task_slot_count", name, scale, || {
                black_box(run(black_box(&panels), &windows, &output));
            });
        }
    }
}

type Pager = fn(&WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView>;

fn view(
    s: &WorkspaceSnapshot,
    index: usize,
    label: String,
    name: String,
) -> workspaces::WorkspaceView {
    let cell = workspaces::pager_cell(index, s.count).and_then(workspaces::cell_position);
    workspaces::WorkspaceView {
        index,
        label,
        name,
        active: index == s.active_index,
        occupied: s.occupancy.get(index).is_some_and(|n| *n > 0),
        row: cell.map_or(0, |c| c.row),
        column: cell.map_or(0, |c| c.column),
    }
}

fn name_of(s: &WorkspaceSnapshot, i: usize) -> String {
    if s.names.len() == s.count {
        s.names[i].clone()
    } else {
        String::new()
    }
}

fn pager_current(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    workspaces::project(Some(s))
}

fn pager_map(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    (0..s.count)
        .map(|i| view(s, i, (i + 1).to_string(), name_of(s, i)))
        .collect()
}

fn pager_push(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    let mut out = Vec::with_capacity(s.count);
    for i in 0..s.count {
        out.push(view(s, i, (i + 1).to_string(), name_of(s, i)));
    }
    out
}

fn pager_names_zip(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    s.names
        .iter()
        .cloned()
        .chain(std::iter::repeat(String::new()))
        .zip(workspace_labels(s.count))
        .enumerate()
        .map(|(i, (name, label))| view(s, i, label, name))
        .collect()
}

fn pager_format(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    (0..s.count)
        .map(|i| view(s, i, format!("{}", i + 1), name_of(s, i)))
        .collect()
}

fn pager_reverse(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    let mut out: Vec<_> = (0..s.count)
        .rev()
        .map(|i| view(s, i, (i + 1).to_string(), name_of(s, i)))
        .collect();
    out.reverse();
    out
}

fn pager_patch_flags(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    let mut bare = s.clone();
    bare.occupancy.clear();
    bare.active_index = usize::MAX;
    let mut out = workspaces::project(Some(&bare));
    for v in &mut out {
        v.active = v.index == s.active_index;
        v.occupied = s.occupancy.get(v.index).is_some_and(|n| *n > 0);
    }
    out
}

fn pager_patch_names(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    let mut bare = s.clone();
    bare.names.clear();
    let mut out = workspaces::project(Some(&bare));
    for (v, name) in out.iter_mut().zip(&s.names) {
        v.name.clone_from(name);
    }
    out
}

fn pager_grid_math(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    let rows: Vec<(usize, usize)> = (0..s.count)
        .map(|i| {
            workspaces::pager_cell(i, s.count)
                .and_then(workspaces::cell_position)
                .map_or((0, 0), |c| (c.row, c.column))
        })
        .collect();
    rows.into_iter()
        .enumerate()
        .map(|(index, (row, column))| workspaces::WorkspaceView {
            index,
            label: (index + 1).to_string(),
            name: name_of(s, index),
            active: index == s.active_index,
            occupied: s.occupancy.get(index).copied().unwrap_or(0) > 0,
            row,
            column,
        })
        .collect()
}

fn pager_extend(s: &WorkspaceSnapshot) -> Vec<workspaces::WorkspaceView> {
    let mut out = Vec::new();
    out.extend((0..s.count).map(|i| view(s, i, (i + 1).to_string(), name_of(s, i))));
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_workspace_pager_variants() {
    let variants: [(&str, Pager); 10] = [
        ("current", pager_current),
        ("map", pager_map),
        ("push", pager_push),
        ("names_zip", pager_names_zip),
        ("format_label", pager_format),
        ("reverse", pager_reverse),
        ("patch_flags", pager_patch_flags),
        ("patch_names", pager_patch_names),
        ("grid_math", pager_grid_math),
        ("extend", pager_extend),
    ];
    for scale in [4_usize, 18] {
        let snapshot = WorkspaceSnapshot {
            revision: 1,
            count: scale,
            active_index: 1,
            last_index: None,
            names: vec!["Workspace".to_owned(); scale],
            occupancy: vec![1; scale],
        };
        let expected = pager_current(&snapshot);
        for (name, run) in variants {
            assert_eq!(run(&snapshot), expected, "{name}");
            harness::bench("workspace_pager", name, scale, || {
                black_box(run(black_box(&snapshot)));
            });
        }
    }
}

const SECOND_TOKENS: [&str; 10] = [
    "%S", "%T", "%X", "%r", "%c", "%+", "%s", "%OS", "%EX", "%Ec",
];

fn secs_current(f: &str) -> bool {
    clock::clock_shows_seconds(f)
}
fn secs_loop(f: &str) -> bool {
    for t in SECOND_TOKENS {
        if f.contains(t) {
            return true;
        }
    }
    false
}
fn secs_find(f: &str) -> bool {
    SECOND_TOKENS.iter().any(|t| f.find(t).is_some())
}
fn secs_match_indices(f: &str) -> bool {
    f.match_indices('%')
        .any(|(i, _)| SECOND_TOKENS.iter().any(|t| f[i..].starts_with(t)))
}
fn secs_split(f: &str) -> bool {
    f.split('%')
        .skip(1)
        .any(|part| SECOND_TOKENS.iter().any(|t| part.starts_with(&t[1..])))
}
fn secs_bytes(f: &str) -> bool {
    let b = f.as_bytes();
    (0..b.len()).any(|i| {
        b[i] == b'%'
            && match b.get(i + 1) {
                Some(b'S' | b'T' | b'X' | b'r' | b'c' | b'+' | b's') => true,
                Some(b'O') => b.get(i + 2) == Some(&b'S'),
                Some(b'E') => matches!(b.get(i + 2), Some(b'X' | b'c')),
                _ => false,
            }
    })
}
fn secs_windows(f: &str) -> bool {
    SECOND_TOKENS
        .iter()
        .any(|t| f.as_bytes().windows(t.len()).any(|w| w == t.as_bytes()))
}
fn secs_early_percent(f: &str) -> bool {
    f.contains('%') && SECOND_TOKENS.iter().any(|t| f.contains(t))
}
fn secs_reverse(f: &str) -> bool {
    SECOND_TOKENS.iter().rev().any(|t| f.contains(t))
}
fn secs_replace(f: &str) -> bool {
    SECOND_TOKENS
        .iter()
        .any(|t| f.replace(t, "").len() != f.len())
}

fn delay_current(now: u64) -> u64 {
    clock::wall_clock_delay_ms(now, false)
}
fn delay_sub(now: u64) -> u64 {
    60_000 - now % 60_000
}
fn delay_div(now: u64) -> u64 {
    60_000 - (now - now / 60_000 * 60_000)
}
fn delay_next(now: u64) -> u64 {
    (now / 60_000 + 1) * 60_000 - now
}
fn delay_next_multiple(now: u64) -> u64 {
    (now + 1).next_multiple_of(60_000) - now
}
fn delay_rem_euclid(now: u64) -> u64 {
    60_000 - now.rem_euclid(60_000)
}
fn delay_checked(now: u64) -> u64 {
    now.checked_rem(60_000).map_or(60_000, |r| 60_000 - r)
}
fn delay_div_ceil(now: u64) -> u64 {
    (now + 1).div_ceil(60_000) * 60_000 - now
}
fn delay_via_seconds(now: u64) -> u64 {
    (59 - now / 1_000 % 60) * 1_000 + (1_000 - now % 1_000)
}

#[test]
#[ignore = "benchmark"]
fn bench_clock_schedule_variants() {
    let secs: [(&str, fn(&str) -> bool); 10] = [
        ("shows_current", secs_current),
        ("shows_loop", secs_loop),
        ("shows_find", secs_find),
        ("shows_match_indices", secs_match_indices),
        ("shows_split", secs_split),
        ("shows_bytes", secs_bytes),
        ("shows_windows", secs_windows),
        ("shows_early_percent", secs_early_percent),
        ("shows_reverse", secs_reverse),
        ("shows_replace", secs_replace),
    ];
    for (name, run) in secs {
        for f in [
            "%H:%M", "%H:%M:%S", "%T", "%OS x", "%Ec", "%d %EX", "100%", "",
        ] {
            assert_eq!(run(f), secs_current(f), "{name} {f}");
        }
        harness::bench("clock_schedule", name, 1, || {
            black_box(run(black_box("%H:%M")));
        });
    }
    let delays: [(&str, fn(u64) -> u64); 9] = [
        ("delay_current", delay_current),
        ("delay_sub", delay_sub),
        ("delay_div", delay_div),
        ("delay_next", delay_next),
        ("delay_next_multiple", delay_next_multiple),
        ("delay_rem_euclid", delay_rem_euclid),
        ("delay_checked", delay_checked),
        ("delay_div_ceil", delay_div_ceil),
        ("delay_via_seconds", delay_via_seconds),
    ];
    for (name, run) in delays {
        for now in [0, 1, 59_999, 60_000, 60_001, 1_790_000_123_456] {
            assert_eq!(run(now), delay_current(now), "{name} {now}");
        }
        harness::bench("clock_schedule", name, 1, || {
            black_box(run(black_box(1_790_000_123_456)));
        });
    }
}
