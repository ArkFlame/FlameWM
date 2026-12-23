//! Shell context-menu row policy. Pure menu identity; no control or
//! runtime state here. Row identity is the stable row id, never the label.

use flamewm_api::TaskEntryId;
use flamewm_api::display::OutputSnapshot;
use flamewm_api::panels::{PanelsSnapshot, TaskEntryKind};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::{OutputId, Point, Rect, Size};
use flamewm_ui_core::MenuEntry;
use flamewm_ui_core::context_menu::{self, MIN_ROW_WIDTH, MenuMetrics, MenuPart};

/// Stable context-menu row ids. Rows are keyed by id, never by label.
pub const TASK_ROW_CLOSE: &str = "close";
pub const TASK_ROW_PIN: &str = "pin";
pub const TASK_ROW_UNPIN: &str = "unpin";
/// Moves the task's window to the next connected screen, as Plasma's task manager does for the
/// "Move to Screen" entries. Offered only on a multi-screen desktop while the window runs.
pub const TASK_ROW_MOVE_OUTPUT: &str = "move-output";
pub const WORKSPACE_ROW_ACTIVATE: &str = "activate";
pub const WORKSPACE_ROW_INSERT_AFTER: &str = "insert-after";
pub const WORKSPACE_ROW_REMOVE: &str = "remove";

/// Rows of the task-entry menu, in visual order. The pin row (Pin or Unpin) sits directly above
/// Close, which is always last. Clicking the entry itself activates it, so there is no Activate row.
/// A running entry on a multi-screen desktop leads with the move row. Pinned entries expose Unpin
/// (plus Close while running); unpinned running entries expose Pin and Close; an unpinned entry
/// without a running window has no menu.
#[must_use]
pub fn task_menu_for_entry(
    snapshot: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    outputs: &[OutputSnapshot],
    id: &TaskEntryId,
) -> Vec<MenuEntry> {
    let Some(entry) = snapshot.tasks.iter().find(|entry| &entry.id == id) else {
        return Vec::new();
    };
    let window = match entry.kind {
        TaskEntryKind::PinnedSlot { window } => window,
        TaskEntryKind::Window { window } => Some(window),
    };
    let live =
        window.and_then(|window| windows.iter().find(|snapshot| snapshot.reference == window));
    let Some(live) = live else {
        return if entry.id.is_pinned() {
            vec![action(TASK_ROW_UNPIN, "Unpin from taskbar")]
        } else {
            Vec::new()
        };
    };
    let mut menu = Vec::new();
    if next_output(outputs, Some(&live.output)).is_some() {
        menu.push(action(TASK_ROW_MOVE_OUTPUT, "Move to next screen"));
    }
    if entry.id.is_pinned() {
        menu.push(action(TASK_ROW_UNPIN, "Unpin from taskbar"));
    } else {
        menu.push(action(TASK_ROW_PIN, "Pin to taskbar"));
    }
    menu.push(action(TASK_ROW_CLOSE, "Close"));
    menu
}

/// The connected output after `current` in snapshot order, wrapping around. An unknown `current`
/// (or one that is not connected) yields the first connected output. `None` when the only
/// connected output is `current` itself, or none is connected.
#[must_use]
pub fn next_output(outputs: &[OutputSnapshot], current: Option<&OutputId>) -> Option<OutputId> {
    let connected: Vec<&OutputId> = outputs
        .iter()
        .filter(|output| output.connected)
        .map(|output| &output.id)
        .collect();
    let next = match current.and_then(|current| connected.iter().position(|id| *id == current)) {
        Some(index) => connected[(index + 1) % connected.len()],
        None => *connected.first()?,
    };
    (Some(next) != current).then(|| next.clone())
}

fn action(id: &str, label: &str) -> MenuEntry {
    MenuEntry::Action {
        id: id.to_owned(),
        label: label.to_owned(),
        icon: None,
        enabled: true,
    }
}

/// Stable row identity for a task entry slot: entry id plus policy row id.
#[must_use]
pub fn row_identity(entry: &TaskEntryId, row: &str) -> String {
    format!("{}#{row}", entry.0)
}

/// C08 shell context-menu geometry. Height derives from the actual visible
/// part list (one `MenuPart::Row` per visible entry row); minimum width is
/// the canonical `MIN_ROW_WIDTH`. Only the returned `menu_rect` clamp
/// touches the work area/output.
#[must_use]
pub fn menu_parts_for_rows(visible_rows: usize) -> Vec<MenuPart> {
    vec![MenuPart::Row; visible_rows.max(1)]
}

#[must_use]
pub fn context_menu_size(parts: &[MenuPart]) -> Size {
    context_menu::menu_size(parts, MIN_ROW_WIDTH, MenuMetrics::canonical())
}

#[must_use]
pub fn context_menu_rect(work_area: Rect, anchor: Point, size: Size) -> Rect {
    context_menu::menu_rect(work_area, anchor, size)
}

#[cfg(test)]
mod task_menu_tests {
    use super::*;
    use flamewm_api::panels::{PanelsSnapshot, TaskEntry};
    use flamewm_api::window::{WindowSnapshot, WindowState};
    use flamewm_api::{DesktopAppId, OutputId, WindowRef, WorkspaceRef};

    fn app(name: &str) -> DesktopAppId {
        DesktopAppId::new(name)
    }

    fn window(id: u64) -> WindowSnapshot {
        WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: format!("window {id}"),
            app_id: app("org.example.term"),
            outer_geometry: Rect::default(),
            restore_geometry: Rect::default(),
            state: WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef::default(),
            output: OutputId::new("out"),
            state_generation: 0,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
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

    fn pinned_entry(name: &str, window: Option<WindowRef>) -> TaskEntry {
        let id = app(name);
        TaskEntry {
            id: TaskEntryId::pinned(&id),
            app_id: id,
            kind: TaskEntryKind::PinnedSlot { window },
            order_index: 0,
        }
    }

    fn window_entry(window: WindowRef) -> TaskEntry {
        TaskEntry {
            id: TaskEntryId::window(window),
            app_id: app("org.example.term"),
            kind: TaskEntryKind::Window { window },
            order_index: 0,
        }
    }

    /// Action row ids in visual order; the menu never has separators.
    fn rows(entries: &[MenuEntry]) -> Vec<(String, String)> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Action { id, label, .. } => Some((id.clone(), label.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn running_unpinned_entry_shows_pin_directly_above_close() {
        let win = WindowRef::new(7, 1);
        let snapshot = panels(vec![window_entry(win)]);
        let entry = TaskEntryId::window(win);
        let menu = task_menu_for_entry(&snapshot, &[window(7)], &[], &entry);
        assert_eq!(
            rows(&menu),
            [
                (TASK_ROW_PIN.to_owned(), "Pin to taskbar".to_owned()),
                (TASK_ROW_CLOSE.to_owned(), "Close".to_owned()),
            ]
        );
    }

    #[test]
    fn running_pinned_entry_shows_unpin_directly_above_close() {
        let win = WindowRef::new(7, 1);
        let snapshot = panels(vec![pinned_entry("org.example.term", Some(win))]);
        let entry = TaskEntryId::pinned(&app("org.example.term"));
        let menu = task_menu_for_entry(&snapshot, &[window(7)], &[], &entry);
        assert_eq!(
            rows(&menu),
            [
                (TASK_ROW_UNPIN.to_owned(), "Unpin from taskbar".to_owned()),
                (TASK_ROW_CLOSE.to_owned(), "Close".to_owned()),
            ]
        );
    }

    #[test]
    fn pinned_entry_without_a_running_window_shows_only_unpin() {
        let snapshot = panels(vec![pinned_entry("org.example.term", None)]);
        let entry = TaskEntryId::pinned(&app("org.example.term"));
        let menu = task_menu_for_entry(&snapshot, &[], &[], &entry);
        assert_eq!(
            rows(&menu),
            [(TASK_ROW_UNPIN.to_owned(), "Unpin from taskbar".to_owned())]
        );
    }

    #[test]
    fn unpinned_entry_without_a_running_window_has_no_menu() {
        let win = WindowRef::new(9, 1);
        let snapshot = panels(vec![window_entry(win)]);
        let entry = TaskEntryId::window(win);
        assert_eq!(
            task_menu_for_entry(&snapshot, &[], &[], &entry),
            Vec::<MenuEntry>::new()
        );
    }

    #[test]
    fn each_window_entry_gets_its_own_menu_and_no_activate_row() {
        let first = WindowRef::new(1, 1);
        let second = WindowRef::new(2, 1);
        let snapshot = panels(vec![window_entry(first), window_entry(second)]);
        let windows = [window(1), window(2)];
        for win in [first, second] {
            let menu = task_menu_for_entry(&snapshot, &windows, &[], &TaskEntryId::window(win));
            let ids: Vec<String> = rows(&menu).into_iter().map(|(id, _)| id).collect();
            assert_eq!(ids, [TASK_ROW_PIN, TASK_ROW_CLOSE]);
            assert!(!ids.iter().any(|id| id == "activate"));
        }
    }

    fn output(name: &str, connected: bool) -> OutputSnapshot {
        OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: String::new(),
            connected,
            primary: false,
            geometry: Rect::default(),
            current_mode: flamewm_api::ModeId(0),
            modes: Vec::new(),
            shell_scale_percent: 100,
            rotation: flamewm_api::display::Rotation::Normal,
        }
    }

    #[test]
    fn move_row_leads_a_running_task_only_on_a_multi_screen_desktop() {
        let win = WindowRef::new(7, 1);
        let snapshot = panels(vec![window_entry(win)]);
        let entry = TaskEntryId::window(win);
        let single = [output("out", true), output("B", false)];
        let multi = [output("out", true), output("B", true)];
        assert_eq!(
            rows(&task_menu_for_entry(
                &snapshot,
                &[window(7)],
                &single,
                &entry
            )),
            [
                (TASK_ROW_PIN.to_owned(), "Pin to taskbar".to_owned()),
                (TASK_ROW_CLOSE.to_owned(), "Close".to_owned()),
            ]
        );
        let ids: Vec<String> = rows(&task_menu_for_entry(
            &snapshot,
            &[window(7)],
            &multi,
            &entry,
        ))
        .into_iter()
        .map(|(id, _)| id)
        .collect();
        assert_eq!(ids, [TASK_ROW_MOVE_OUTPUT, TASK_ROW_PIN, TASK_ROW_CLOSE]);
    }

    #[test]
    fn next_output_wraps_in_snapshot_order_and_skips_disconnected_outputs() {
        let outputs = [output("A", true), output("B", false), output("C", true)];
        let id = |name: &str| Some(OutputId::new(name));
        assert_eq!(next_output(&outputs, Some(&OutputId::new("A"))), id("C"));
        assert_eq!(next_output(&outputs, Some(&OutputId::new("C"))), id("A"));
        // A disconnected or unknown current output starts from the first connected one.
        assert_eq!(next_output(&outputs, Some(&OutputId::new("B"))), id("A"));
        assert_eq!(next_output(&outputs, None), id("A"));
        assert_eq!(
            next_output(&[output("A", true)], Some(&OutputId::new("A"))),
            None
        );
        assert_eq!(next_output(&[], None), None);
    }

    #[test]
    fn task_menu_never_contains_activate() {
        let win = WindowRef::new(3, 1);
        let snapshot = panels(vec![
            window_entry(win),
            pinned_entry("org.example.term", Some(win)),
        ]);
        let windows = [window(3)];
        for id in [
            TaskEntryId::window(win),
            TaskEntryId::pinned(&app("org.example.term")),
        ] {
            let ids: Vec<String> = rows(&task_menu_for_entry(&snapshot, &windows, &[], &id))
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            assert!(!ids.iter().any(|id| id == "activate"), "{ids:?}");
            assert_eq!(ids.last().map(String::as_str), Some(TASK_ROW_CLOSE));
        }
    }
}
