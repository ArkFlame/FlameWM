//! `task_states10`: taskbar update, production `task_visual_states_on_output_and_workspace`.

use std::collections::{BTreeMap, HashMap};
use std::hint::black_box;

use flamewm_api::Rect;
use flamewm_api::WorkspaceRef;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const WORKSPACE: usize = 0;

struct Input {
    panels: PanelsSnapshot,
    windows: Vec<WindowSnapshot>,
    apps: Vec<DesktopApplication>,
    output: OutputId,
}

fn input(count: usize) -> Input {
    let windows = (0..count)
        .map(|index| WindowSnapshot {
            reference: WindowRef::new(index as u64, 1),
            title: format!("Document {index} - Editor"),
            app_id: DesktopAppId::new(format!("app{}", index % 16)),
            outer_geometry: Rect::new(0, 0, 800, 600),
            restore_geometry: Rect::new(0, 0, 800, 600),
            state: if index % 5 == 0 {
                WindowState::Minimized
            } else {
                WindowState::Normal
            },
            sticky: index % 7 == 0,
            focused: index == 1,
            workspace: WorkspaceRef {
                index: (index % 4) as _,
                revision: 1,
            },
            output: OutputId::new(if index % 3 == 0 { "B" } else { "A" }),
            state_generation: 1,
            unresponsive: index % 11 == 0,
            skip_taskbar: index % 13 == 0,
            attention: index % 9 == 0,
        })
        .collect();
    let tasks = (0..count)
        .map(|index| {
            let window = WindowRef::new(index as u64, 1);
            TaskEntry {
                id: TaskEntryId::window(window),
                app_id: DesktopAppId::new(format!("app{}", index % 16)),
                kind: if index % 6 == 0 {
                    TaskEntryKind::PinnedSlot {
                        window: Some(window),
                    }
                } else {
                    TaskEntryKind::Window { window }
                },
                order_index: index,
            }
        })
        .collect();
    let apps = (0..200)
        .map(|index| DesktopApplication {
            id: DesktopAppId::new(format!("app{index}")),
            name: format!("Application {index}"),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: if index % 5 == 0 {
                String::new()
            } else {
                format!("icon-{index}")
            },
            categories: Vec::new(),
        })
        .collect();
    Input {
        panels: PanelsSnapshot {
            revision: 1,
            panels: Vec::new(),
            tasks,
            pinned_apps: Vec::new(),
        },
        windows,
        apps,
        output: OutputId::new("A"),
    }
}

fn state(
    entry: &TaskEntry,
    window: Option<WindowRef>,
    snapshot: Option<&WindowSnapshot>,
    app: Option<&DesktopApplication>,
) -> TaskVisualState {
    TaskVisualState {
        id: entry.id.clone(),
        app_id: entry.app_id.clone(),
        window,
        icon_name: app
            .map(|app| app.icon_name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| entry.app_id.as_str().to_owned()),
        running: window.is_some(),
        focused: snapshot.is_some_and(|item| item.focused),
        minimized: snapshot.is_some_and(|item| item.state == WindowState::Minimized),
        unresponsive: snapshot.is_some_and(|item| item.unresponsive),
        attention: snapshot.is_some_and(|item| item.attention && !item.focused),
    }
}

fn project<'a>(
    input: &'a Input,
    window: impl Fn(WindowRef) -> Option<&'a WindowSnapshot>,
    mut app: impl FnMut(&str) -> Option<&'a DesktopApplication>,
) -> Vec<TaskVisualState> {
    input
        .panels
        .tasks
        .iter()
        .filter_map(|entry| {
            let (slot, snapshot) =
                listed_task(entry, &window, Some(&input.output), Some(WORKSPACE))?;
            Some(state(entry, slot, snapshot, app(entry.app_id.as_str())))
        })
        .collect()
}

fn find_window(input: &Input, reference: WindowRef) -> Option<&WindowSnapshot> {
    input
        .windows
        .iter()
        .find(|item| item.reference == reference)
}

fn find_app<'a>(input: &'a Input, id: &str) -> Option<&'a DesktopApplication> {
    input.apps.iter().find(|app| app.id.as_str() == id)
}

type Projection = fn(&Input) -> Vec<TaskVisualState>;

fn current(input: &Input) -> Vec<TaskVisualState> {
    task_visual_states_on_output_and_workspace(
        &input.panels,
        &input.windows,
        &input.apps,
        Some(&input.output),
        Some(WORKSPACE),
    )
}

fn linear_scan(input: &Input) -> Vec<TaskVisualState> {
    project(
        input,
        |reference| find_window(input, reference),
        |id| find_app(input, id),
    )
}

fn hash_index(input: &Input) -> Vec<TaskVisualState> {
    let windows = window_index(&input.windows);
    let apps = app_index(&input.apps);
    project(
        input,
        |reference| windows.get(&reference).copied(),
        |id| apps.get(id).copied(),
    )
}

fn sorted_binary_search(input: &Input) -> Vec<TaskVisualState> {
    let mut windows: Vec<&WindowSnapshot> = input.windows.iter().collect();
    windows.sort_by_key(|item| item.reference);
    let mut apps: Vec<&DesktopApplication> = input.apps.iter().collect();
    apps.sort_by(|l, r| l.id.as_str().cmp(r.id.as_str()));
    project(
        input,
        |reference| {
            let at = windows.partition_point(|item| item.reference < reference);
            windows
                .get(at)
                .copied()
                .filter(|item| item.reference == reference)
        },
        |id| {
            let at = apps.partition_point(|app| app.id.as_str() < id);
            apps.get(at).copied().filter(|app| app.id.as_str() == id)
        },
    )
}

fn btree_index(input: &Input) -> Vec<TaskVisualState> {
    let mut windows = BTreeMap::new();
    for item in &input.windows {
        windows.entry(item.reference).or_insert(item);
    }
    let mut apps = BTreeMap::new();
    for app in &input.apps {
        apps.entry(app.id.as_str()).or_insert(app);
    }
    project(
        input,
        |reference| windows.get(&reference).copied(),
        |id| apps.get(id).copied(),
    )
}

/// Indexes windows only; the few distinct application ids are memoised on first use.
fn app_memo(input: &Input) -> Vec<TaskVisualState> {
    let windows = window_index(&input.windows);
    let mut seen: Vec<(&str, Option<&DesktopApplication>)> = Vec::new();
    project(
        input,
        |reference| windows.get(&reference).copied(),
        |id| {
            if let Some(hit) = seen.iter().find(|(known, _)| *known == id) {
                return hit.1;
            }
            let app = find_app(input, id);
            if let Some(app) = app {
                seen.push((app.id.as_str(), Some(app)));
            }
            app
        },
    )
}

/// Indexes only the windows and applications the tasks refer to, in one pass over each list.
fn inverted_join(input: &Input) -> Vec<TaskVisualState> {
    let mut windows: HashMap<WindowRef, Option<&WindowSnapshot>> = input
        .panels
        .tasks
        .iter()
        .filter_map(|entry| entry_window(entry).map(|window| (window, None)))
        .collect();
    for item in &input.windows {
        if let Some(slot) = windows.get_mut(&item.reference) {
            slot.get_or_insert(item);
        }
    }
    let mut apps: HashMap<&str, Option<&DesktopApplication>> = input
        .panels
        .tasks
        .iter()
        .map(|entry| (entry.app_id.as_str(), None))
        .collect();
    for app in &input.apps {
        if let Some(slot) = apps.get_mut(app.id.as_str()) {
            slot.get_or_insert(app);
        }
    }
    project(
        input,
        |reference| windows.get(&reference).copied().flatten(),
        |id| apps.get(id).copied().flatten(),
    )
}

/// Tries the slot with the task's own position before searching: both lists share creation order.
fn position_hint(input: &Input) -> Vec<TaskVisualState> {
    let apps = app_index(&input.apps);
    input
        .panels
        .tasks
        .iter()
        .enumerate()
        .filter_map(|(position, entry)| {
            let (slot, snapshot) = listed_task(
                entry,
                |reference| {
                    input
                        .windows
                        .get(position)
                        .filter(|item| item.reference == reference)
                        .or_else(|| find_window(input, reference))
                },
                Some(&input.output),
                Some(WORKSPACE),
            )?;
            Some(state(
                entry,
                slot,
                snapshot,
                apps.get(entry.app_id.as_str()).copied(),
            ))
        })
        .collect()
}

fn preallocated_loop(input: &Input) -> Vec<TaskVisualState> {
    let windows = window_index(&input.windows);
    let apps = app_index(&input.apps);
    let mut states = Vec::with_capacity(input.panels.tasks.len());
    for entry in &input.panels.tasks {
        if let Some((slot, snapshot)) = listed_task(
            entry,
            |reference| windows.get(&reference).copied(),
            Some(&input.output),
            Some(WORKSPACE),
        ) {
            states.push(state(
                entry,
                slot,
                snapshot,
                apps.get(entry.app_id.as_str()).copied(),
            ));
        }
    }
    states
}

#[test]
#[ignore = "benchmark"]
fn bench_task_states_variants() {
    let variants: [(&str, Projection); 9] = [
        ("current", current),
        ("linear_scan", linear_scan),
        ("hash_index", hash_index),
        ("sorted_binary_search", sorted_binary_search),
        ("btree_index", btree_index),
        ("app_memo", app_memo),
        ("inverted_join", inverted_join),
        ("position_hint", position_hint),
        ("preallocated_loop", preallocated_loop),
    ];
    for scale in [8, 64, 512] {
        let input = input(scale);
        let expected = current(&input);
        for (name, projection) in variants {
            assert_eq!(projection(&input), expected, "{name}");
            harness::bench("task_states10", name, scale, || {
                black_box(projection(black_box(&input)));
            });
        }

        // Caches held across updates; an update with unchanged inputs is the common event.
        let apps = app_index(&input.apps);
        let persistent_apps = || {
            let windows = window_index(&input.windows);
            project(
                &input,
                |reference| windows.get(&reference).copied(),
                |id| apps.get(id).copied(),
            )
        };
        assert_eq!(persistent_apps(), expected);
        harness::bench("task_states10", "persistent_app_index", scale, || {
            black_box(persistent_apps());
        });

        let memo = (
            input.panels.clone(),
            input.windows.clone(),
            expected.clone(),
        );
        let unchanged = || {
            if memo.0 == input.panels && memo.1 == input.windows {
                memo.2.clone()
            } else {
                current(&input)
            }
        };
        assert_eq!(unchanged(), expected);
        harness::bench("task_states10", "compare_inputs_memo", scale, || {
            black_box(unchanged());
        });
    }
}
