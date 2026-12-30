//! Panel benchmarks: task list on window events, workspace pager, dock and clock ticks.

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
