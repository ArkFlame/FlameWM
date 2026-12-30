//! Taskbar task projection: per-output, per-workspace visual task states.
//! Split out of the crate root; the root re-exports this module so every
//! `flamewm_shell_core::{TaskVisualState, task_*}` path stays unchanged.

use std::collections::HashMap;

use flamewm_api::applications::DesktopApplication;
use flamewm_api::panels::{PanelsSnapshot, TaskEntry, TaskEntryKind};
use flamewm_api::window::{WindowSnapshot, WindowState};
use flamewm_api::{DesktopAppId, OutputId, TaskEntryId, WindowRef};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskVisualState {
    pub id: TaskEntryId,
    pub app_id: DesktopAppId,
    pub window: Option<WindowRef>,
    pub icon_name: String,
    pub running: bool,
    pub focused: bool,
    pub minimized: bool,
    /// The task's window missed its `_NET_WM_PING`; the shell marks the task as not responding.
    pub unresponsive: bool,
    /// The task's window asked for attention (`_NET_WM_STATE_DEMANDS_ATTENTION`) and has not focused.
    pub attention: bool,
}

fn entry_window(entry: &TaskEntry) -> Option<WindowRef> {
    match entry.kind {
        TaskEntryKind::PinnedSlot { window } => window,
        TaskEntryKind::Window { window } => Some(window),
    }
}

#[must_use]
pub fn task_visual_states(
    panels: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    applications: &[DesktopApplication],
) -> Vec<TaskVisualState> {
    task_visual_states_on_output(panels, windows, applications, None)
}

/// Task states listed by the panel on `output`. A running entry is listed only
/// on the output its window is on; an entry with no live window (pinned, not
/// running) or no window snapshot is listed on every panel. `None` lists all.
#[must_use]
pub fn task_visual_states_on_output(
    panels: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    applications: &[DesktopApplication],
    output: Option<&OutputId>,
) -> Vec<TaskVisualState> {
    task_visual_states_on_output_and_workspace(panels, windows, applications, output, None)
}

/// Window snapshots keyed by reference, built once per call. The first snapshot with a
/// reference wins, as a linear `find` would pick it.
type WindowIndex<'a> = HashMap<WindowRef, &'a WindowSnapshot>;

fn window_index(windows: &[WindowSnapshot]) -> WindowIndex<'_> {
    let mut index = HashMap::with_capacity(windows.len());
    for item in windows {
        index.entry(item.reference).or_insert(item);
    }
    index
}

/// Desktop applications keyed by id, built once per call. The first application with an id
/// wins, as a linear `find` would pick it.
fn app_index(applications: &[DesktopApplication]) -> HashMap<&str, &DesktopApplication> {
    let mut index = HashMap::with_capacity(applications.len());
    for app in applications {
        index.entry(app.id.as_str()).or_insert(app);
    }
    index
}

/// One task entry as listed on `output`/`workspace`: its slot window (`None` for an
/// inert pinned launcher) and that window's snapshot. `None` when the entry is not
/// listed there. Single owner of the listing rule for states, counts and windows.
fn listed_task<'a>(
    entry: &TaskEntry,
    lookup: impl Fn(WindowRef) -> Option<&'a WindowSnapshot>,
    output: Option<&OutputId>,
    workspace: Option<usize>,
) -> Option<(Option<WindowRef>, Option<&'a WindowSnapshot>)> {
    let mut window = entry_window(entry);
    let mut snapshot = window.and_then(lookup);
    let elsewhere = snapshot.is_some_and(|item| {
        output.is_some_and(|output| &item.output != output)
            || workspace.is_some_and(|index| {
                !item.sticky && usize::try_from(item.workspace.index) != Ok(index)
            })
    });
    // A skip-taskbar window is never a task; a pinned launcher stays, without its window.
    let skipped = snapshot.is_some_and(|item| item.skip_taskbar);
    if elsewhere || skipped {
        if matches!(entry.kind, TaskEntryKind::PinnedSlot { .. }) {
            // A pinned item stays in every workspace as an inert launcher.
            window = None;
            snapshot = None;
        } else {
            return None;
        }
    }
    Some((window, snapshot))
}

/// The visible taskbar on one monitor and one workspace. Running windows from
/// other workspaces disappear; sticky windows remain visible. Pinned launchers
/// remain available everywhere, but do not activate a window on a hidden
/// workspace (their `window` becomes `None` until it is local again).
#[must_use]
pub fn task_visual_states_on_output_and_workspace(
    panels: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    applications: &[DesktopApplication],
    output: Option<&OutputId>,
    workspace: Option<usize>,
) -> Vec<TaskVisualState> {
    // Indexing every window/application pays off only when many tasks are
    // projected: callers that pass a small changed subset (often one entry)
    // would otherwise build O(windows + applications) hash maps to serve a
    // handful of first-match linear scans, the same winners the index picks.
    let use_index =
        panels.tasks.len().saturating_mul(4) >= windows.len().saturating_add(applications.len());
    let window_idx = use_index.then(|| window_index(windows));
    let app_idx = use_index.then(|| app_index(applications));
    panels
        .tasks
        .iter()
        .filter_map(|entry| {
            let (window, snapshot) = listed_task(
                entry,
                |reference| match &window_idx {
                    Some(index) => index.get(&reference).copied(),
                    None => windows.iter().find(|item| item.reference == reference),
                },
                output,
                workspace,
            )?;
            let app = match &app_idx {
                Some(index) => index.get(entry.app_id.as_str()).copied(),
                None => applications
                    .iter()
                    .find(|app| app.id.as_str() == entry.app_id.as_str()),
            };
            // The icon name is cloned because `TaskVisualState::icon_name` is an owned `String`.
            let icon_name = app
                .map(|app| app.icon_name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| entry.app_id.as_str().to_owned());
            Some(TaskVisualState {
                id: entry.id.clone(),
                app_id: entry.app_id.clone(),
                window,
                icon_name,
                running: window.is_some(),
                focused: snapshot.is_some_and(|item| item.focused),
                minimized: snapshot.is_some_and(|item| item.state == WindowState::Minimized),
                unresponsive: snapshot.is_some_and(|item| item.unresponsive),
                // A focused window has answered its attention request; the field is documented as
                // "asked and not focused", so the marker never outlives focus.
                attention: snapshot.is_some_and(|item| item.attention && !item.focused),
            })
        })
        .collect()
}

/// Number of task slots [`task_visual_states_on_output_and_workspace`] would list,
/// without building the visual states. Slot counts run on every task-drag motion and
/// panel geometry pass, which read only the length, so this skips the per-entry
/// `TaskEntryId`/`DesktopAppId`/icon clones, the application lookup and the window index
/// allocation. Window lookup is a first-match linear scan, the same winner as the index.
#[must_use]
pub fn task_slot_count_on_output_and_workspace(
    panels: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    output: Option<&OutputId>,
    workspace: Option<usize>,
) -> usize {
    panels
        .tasks
        .iter()
        .filter(|entry| {
            listed_task(
                entry,
                |reference| windows.iter().find(|item| item.reference == reference),
                output,
                workspace,
            )
            .is_some()
        })
        .count()
}

/// Slot windows listed on `output`/`workspace`, in slot order: the icon-geometry
/// publisher reads no visual state, so it no longer clones ids and icon names.
#[must_use]
pub fn task_slot_windows_on_output_and_workspace(
    panels: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    output: Option<&OutputId>,
    workspace: Option<usize>,
) -> Vec<Option<WindowRef>> {
    panels
        .tasks
        .iter()
        .filter_map(|entry| {
            listed_task(
                entry,
                |reference| windows.iter().find(|item| item.reference == reference),
                output,
                workspace,
            )
            .map(|(window, _)| window)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskClickAction {
    Launch(DesktopAppId),
    RestoreAndActivate(WindowRef),
    Minimize(WindowRef),
    Activate(WindowRef),
}

#[must_use]
pub fn task_click_action(entry: &TaskEntry, windows: &[WindowSnapshot]) -> TaskClickAction {
    let Some(window) = entry_window(entry) else {
        return TaskClickAction::Launch(entry.app_id.clone());
    };
    let Some(snapshot) = windows.iter().find(|item| item.reference == window) else {
        return TaskClickAction::Activate(window);
    };
    if snapshot.state == WindowState::Minimized {
        TaskClickAction::RestoreAndActivate(window)
    } else if snapshot.focused {
        TaskClickAction::Minimize(window)
    } else {
        TaskClickAction::Activate(window)
    }
}

#[cfg(test)]
mod tests {
    mod task_output {
        use super::super::*;
        use flamewm_api::window::WindowState;
        use flamewm_api::{DesktopAppId, Rect, TaskEntryId, WindowRef};

        fn window(id: u64, output: &str, state: WindowState) -> WindowSnapshot {
            WindowSnapshot {
                reference: WindowRef::new(id, 1),
                title: String::new(),
                app_id: DesktopAppId::new("term"),
                outer_geometry: Rect::new(-1920, 0, 100, 100),
                restore_geometry: Rect::new(-1920, 0, 100, 100),
                state,
                sticky: false,
                focused: false,
                workspace: flamewm_api::WorkspaceRef {
                    index: 0,
                    revision: 1,
                },
                output: OutputId::new(output),
                state_generation: 1,
                unresponsive: false,
                skip_taskbar: false,
                attention: false,
            }
        }

        fn running(id: u64) -> TaskEntry {
            let window = WindowRef::new(id, 1);
            TaskEntry {
                id: TaskEntryId::window(window),
                app_id: DesktopAppId::new("term"),
                kind: TaskEntryKind::Window { window },
                order_index: id as usize,
            }
        }

        fn pinned(app: &str, window: Option<WindowRef>) -> TaskEntry {
            let app_id = DesktopAppId::new(app);
            TaskEntry {
                id: TaskEntryId::pinned(&app_id),
                app_id,
                kind: TaskEntryKind::PinnedSlot { window },
                order_index: 0,
            }
        }

        fn panels(tasks: Vec<TaskEntry>) -> PanelsSnapshot {
            PanelsSnapshot {
                revision: 1,
                panels: Vec::new(),
                tasks,
                pinned_apps: Vec::new(),
            }
        }

        fn ids(states: &[TaskVisualState]) -> Vec<TaskEntryId> {
            states.iter().map(|state| state.id.clone()).collect()
        }

        // REGRESSION: a task carries its window's unresponsive flag; a pinned slot with no window does not.
        #[test]
        fn unresponsive_window_marks_its_task_only() {
            let tasks = panels(vec![running(1), pinned("term", None)]);
            let mut hung = window(1, "A", WindowState::Normal);
            hung.unresponsive = true;
            let states = task_visual_states_on_output(&tasks, &[hung], &[], None);
            assert_eq!(states.len(), 2);
            assert!(states[0].unresponsive);
            assert!(!states[1].unresponsive);
        }

        // REGRESSION: a skip-taskbar window is not listed as a task; a pinned launcher stays but loses
        // its window, and an attention flag marks only its own task.
        #[test]
        fn skip_taskbar_window_is_not_a_task_and_attention_marks_its_task() {
            let tasks = panels(vec![
                running(1),
                running(2),
                pinned("term", Some(WindowRef::new(3, 1))),
            ]);
            let mut skipped = window(1, "A", WindowState::Normal);
            skipped.skip_taskbar = true;
            let mut asking = window(2, "A", WindowState::Normal);
            asking.attention = true;
            let mut pinned_skipped = window(3, "A", WindowState::Normal);
            pinned_skipped.skip_taskbar = true;
            let states =
                task_visual_states_on_output(&tasks, &[skipped, asking, pinned_skipped], &[], None);
            assert_eq!(states.len(), 2);
            assert_eq!(states[0].window, Some(WindowRef::new(2, 1)));
            assert!(states[0].attention);
            assert!(states[0].running);
            assert_eq!(states[1].window, None);
            assert!(!states[1].running);
            assert!(!states[1].attention);
        }

        // REGRESSION: a focused window never shows the attention marker, even if its flag is still set.
        #[test]
        fn focused_window_drops_attention_marker() {
            let tasks = panels(vec![running(1)]);
            let mut focused = window(1, "A", WindowState::Normal);
            focused.attention = true;
            focused.focused = true;
            let states = task_visual_states_on_output(&tasks, &[focused], &[], None);
            assert_eq!(states.len(), 1);
            assert!(states[0].focused);
            assert!(!states[0].attention);
        }

        #[test]
        fn window_moving_between_outputs_moves_its_entry() {
            let (a, b) = (OutputId::new("A"), OutputId::new("B"));
            let tasks = panels(vec![running(1)]);
            let on_a = [window(1, "A", WindowState::Normal)];
            assert_eq!(
                ids(&task_visual_states_on_output(&tasks, &on_a, &[], Some(&a))).len(),
                1
            );
            assert_eq!(
                task_visual_states_on_output(&tasks, &on_a, &[], Some(&b)),
                []
            );
            let on_b = [window(1, "B", WindowState::Normal)];
            assert_eq!(
                task_visual_states_on_output(&tasks, &on_b, &[], Some(&a)),
                []
            );
            assert_eq!(
                ids(&task_visual_states_on_output(&tasks, &on_b, &[], Some(&b))).len(),
                1
            );
        }

        #[test]
        fn minimized_window_stays_on_its_last_output() {
            let a = OutputId::new("A");
            let tasks = panels(vec![running(1)]);
            let windows = [window(1, "A", WindowState::Minimized)];
            let on_a = task_visual_states_on_output(&tasks, &windows, &[], Some(&a));
            assert_eq!(on_a.len(), 1);
            assert!(on_a[0].minimized);
            assert_eq!(
                task_visual_states_on_output(&tasks, &windows, &[], Some(&OutputId::new("B")))
                    .len(),
                0
            );
        }

        #[test]
        fn pinned_entry_without_window_lists_on_every_panel() {
            let tasks = panels(vec![
                pinned("term", None),
                pinned("ghost", Some(WindowRef::new(9, 1))),
            ]);
            let windows = [window(1, "A", WindowState::Normal)];
            for output in ["A", "B"] {
                let output = OutputId::new(output);
                assert_eq!(
                    task_visual_states_on_output(&tasks, &windows, &[], Some(&output)).len(),
                    2
                );
            }
        }

        #[test]
        fn same_app_windows_on_two_outputs_split_between_panels() {
            let tasks = panels(vec![running(1), running(2)]);
            let windows = [
                window(1, "A", WindowState::Normal),
                window(2, "B", WindowState::Normal),
            ];
            let a = task_visual_states_on_output(&tasks, &windows, &[], Some(&OutputId::new("A")));
            let b = task_visual_states_on_output(&tasks, &windows, &[], Some(&OutputId::new("B")));
            assert_eq!(ids(&a), vec![TaskEntryId::window(WindowRef::new(1, 1))]);
            assert_eq!(ids(&b), vec![TaskEntryId::window(WindowRef::new(2, 1))]);
        }

        #[test]
        fn workspace_tasks_are_isolated_even_when_minimized() {
            let output = OutputId::new("A");
            let tasks = panels(vec![running(1), running(2), running(3)]);
            let mut one = window(1, "A", WindowState::Normal);
            let mut two = window(2, "A", WindowState::Minimized);
            let mut sticky = window(3, "A", WindowState::Normal);
            one.workspace.index = 0;
            two.workspace.index = 1;
            sticky.workspace.index = 1;
            sticky.sticky = true;
            let windows = [one, two, sticky];
            let visible = |index| {
                ids(&task_visual_states_on_output_and_workspace(
                    &tasks,
                    &windows,
                    &[],
                    Some(&output),
                    Some(index),
                ))
            };
            assert_eq!(
                visible(0),
                vec![
                    TaskEntryId::window(WindowRef::new(1, 1)),
                    TaskEntryId::window(WindowRef::new(3, 1))
                ]
            );
            assert_eq!(
                visible(1),
                vec![
                    TaskEntryId::window(WindowRef::new(2, 1)),
                    TaskEntryId::window(WindowRef::new(3, 1))
                ]
            );
            let second = task_visual_states_on_output_and_workspace(
                &tasks,
                &windows,
                &[],
                Some(&output),
                Some(1),
            );
            assert!(second[0].minimized);
        }

        #[test]
        fn pinned_entry_remains_a_launcher_when_its_window_is_elsewhere() {
            let tasks = panels(vec![pinned("term", Some(WindowRef::new(1, 1))), running(2)]);
            let mut remote = window(1, "A", WindowState::Normal);
            remote.workspace.index = 1;
            let current = window(2, "A", WindowState::Normal);
            let states = task_visual_states_on_output_and_workspace(
                &tasks,
                &[remote, current],
                &[],
                Some(&OutputId::new("A")),
                Some(0),
            );
            assert_eq!(states.len(), 2);
            assert!(states[0].window.is_none());
            assert!(!states[0].running);
            assert_eq!(states[1].window, Some(WindowRef::new(2, 1)));
        }

        #[test]
        fn single_output_filter_matches_unfiltered_states() {
            let a = OutputId::new("A");
            let tasks = panels(vec![pinned("term", None), running(1), running(2)]);
            let windows = [
                window(1, "A", WindowState::Normal),
                window(2, "A", WindowState::Minimized),
            ];
            assert_eq!(
                task_visual_states(&tasks, &windows, &[]),
                task_visual_states_on_output(&tasks, &windows, &[], Some(&a)),
            );
            assert_eq!(
                task_visual_states(&tasks, &windows, &[]),
                task_visual_states_on_output(&tasks, &windows, &[], None),
            );
        }

        fn app(id: &str, icon: &str) -> DesktopApplication {
            DesktopApplication {
                id: DesktopAppId::new(id),
                name: String::new(),
                generic_name: String::new(),
                comment: String::new(),
                startup_wm_class: String::new(),
                argv: Vec::new(),
                keywords: Vec::new(),
                icon_name: icon.to_owned(),
                categories: Vec::new(),
            }
        }

        // The indexed lookups must match the linear `find` they replaced: the first snapshot
        // and the first application with a given key win; a missing window keeps its task.
        #[test]
        fn indexed_lookup_matches_first_linear_match() {
            let tasks = panels(vec![
                running(1),
                running(2),
                pinned("web", None),
                pinned("missing", None),
            ]);
            let mut duplicate = window(1, "A", WindowState::Normal);
            duplicate.unresponsive = true;
            let windows = [
                window(1, "A", WindowState::Normal),
                duplicate,
                window(3, "B", WindowState::Minimized),
            ];
            let apps = [
                app("term", "utilities-terminal"),
                app("term", "wrong-icon"),
                app("web", ""),
            ];
            let states =
                task_visual_states_on_output_and_workspace(&tasks, &windows, &apps, None, None);
            let got: Vec<_> = states
                .iter()
                .map(|state| {
                    (
                        state.window,
                        state.icon_name.as_str(),
                        state.running,
                        state.unresponsive,
                    )
                })
                .collect();
            assert_eq!(
                got,
                vec![
                    (
                        Some(WindowRef::new(1, 1)),
                        "utilities-terminal",
                        true,
                        false
                    ),
                    (
                        Some(WindowRef::new(2, 1)),
                        "utilities-terminal",
                        true,
                        false
                    ),
                    (None, "web", false, false),
                    (None, "missing", false, false),
                ]
            );
            assert_eq!(
                task_slot_count_on_output_and_workspace(&tasks, &windows, None, None),
                4
            );
            assert_eq!(
                task_slot_windows_on_output_and_workspace(&tasks, &windows, None, None),
                vec![
                    Some(WindowRef::new(1, 1)),
                    Some(WindowRef::new(2, 1)),
                    None,
                    None,
                ]
            );
        }
    }
}

#[cfg(test)]
mod bench_tasks;
