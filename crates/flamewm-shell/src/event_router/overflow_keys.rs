//! Keyboard operation of the open row menus (taskbar task, workspace and overflow), following the
//! WAI-ARIA menu-button pattern: Down/Up/Home/End move the highlighted row, Enter or Space activates
//! it through the same action id a mouse release uses. Escape closes through the shared route arm.
//! Precedent: WAI-ARIA APG menu button; KDE Plasma context menus (plasma-desktop, .vendor) also let
//! the arrows and Return drive the popup. Up and Down wrap at the ends (APG menu; KDE Plasma menus
//! wrap too). Every open row menu (task, workspace, overflow, taskbar, start app, tray) has rows.

use super::{START_MENU_FAVORITE_ACTION, START_MENU_PROPERTIES_ACTION};
use crate::runtime::{ContextMenuKind, ContextMenuState, ShellSnapshot};
use crate::taskbar::context_menu::{
    task_menu_for_entry, taskbar_menu, workspace_menu, TASK_OVERFLOW_MENU_ROWS,
};
use crate::tray_host::{TRAY_MENU_ACTION_PREFIX, TRAY_MENU_ROWS};
use flamewm_tray::{TrayMenuRow, TrayRowKind};

/// Action ids of the open menu's keyboard rows, in visual order. Each id is dispatched the same way
/// a mouse release on that row is (`context_menu_request_for_action`). Empty when no keyboard path.
pub(crate) fn menu_row_actions(
    menu: Option<&ContextMenuState>,
    snapshot: &ShellSnapshot,
) -> Vec<String> {
    let Some(menu) = menu else {
        return Vec::new();
    };
    match &menu.kind {
        ContextMenuKind::TaskOverflow { entries } => {
            (0..entries.len().min(TASK_OVERFLOW_MENU_ROWS))
                .map(|index| format!("task.overflow.{index}"))
                .collect()
        }
        ContextMenuKind::Task(id) => action_ids(
            "task.menu.",
            task_menu_for_entry(
                &snapshot.panels,
                &snapshot.windows,
                &snapshot.displays.outputs,
                id,
            ),
        ),
        ContextMenuKind::Workspace { index } => {
            snapshot.workspaces.as_ref().map_or_else(Vec::new, |ws| {
                action_ids(
                    "workspace.menu.",
                    workspace_menu(ws, *index)
                        .into_iter()
                        .map(|(entry, _)| entry),
                )
            })
        }
        ContextMenuKind::Taskbar => taskbar_menu(snapshot.workspaces.as_ref())
            .iter()
            .map(|row| taskbar_row_action(row.id))
            .collect(),
        ContextMenuKind::StatusIndicator { indicator } => {
            crate::taskbar::context_menu::status_indicator_menu(indicator)
                .iter()
                .filter_map(|row| crate::taskbar::context_menu::status_row_action(row.id))
                .map(str::to_owned)
                .collect()
        }
        ContextMenuKind::StatusDisableConfirm { .. } => vec![
            crate::taskbar::status::CONFIRM_CANCEL_ACTION.to_owned(),
            crate::taskbar::status::CONFIRM_OK_ACTION.to_owned(),
        ],
        // Favorite toggle ("Add" or "Remove" for the current state), then Properties.
        ContextMenuKind::StartApp(_) => vec![
            START_MENU_FAVORITE_ACTION.to_owned(),
            START_MENU_PROPERTIES_ACTION.to_owned(),
        ],
        ContextMenuKind::TrayItem { rows, .. } => tray_row_actions(rows),
    }
}

/// Taskbar row id (`taskbar-settings`) to its dispatched action (`taskbar.menu.settings`).
fn taskbar_row_action(id: &str) -> String {
    format!("taskbar.menu.{}", id.strip_prefix("taskbar-").unwrap_or(id))
}

/// Dbusmenu row actions (`tray.menu.<n>`) for the rows the tray projection shows that take a
/// key press: dividers and disabled rows are skipped. `n` is the row's index in the level, the
/// same index the projection and `menu_row_target` use.
fn tray_row_actions(rows: &[TrayMenuRow]) -> Vec<String> {
    rows.iter()
        .take(TRAY_MENU_ROWS)
        .enumerate()
        .filter(|(_, row)| row.enabled && row.kind != TrayRowKind::Separator)
        .map(|(index, _)| format!("{TRAY_MENU_ACTION_PREFIX}{index}"))
        .collect()
}

/// `prefix` + id for every action entry; separators are not keyboard rows.
fn action_ids(
    prefix: &str,
    entries: impl IntoIterator<Item = flamewm_ui_core::MenuEntry>,
) -> Vec<String> {
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            flamewm_ui_core::MenuEntry::Action { id, .. } => Some(format!("{prefix}{id}")),
            _ => None,
        })
        .collect()
}

/// Highlighted row after a typed navigation key on the open overflow menu. `None` when the key is
/// not a menu navigation key or no row exists. With no row highlighted yet, Down picks the first
/// row and Up the last, as the APG menu button does.
pub(crate) fn overflow_menu_step(
    payload: &str,
    rows: usize,
    highlight: Option<usize>,
) -> Option<usize> {
    if rows == 0 {
        return None;
    }
    let (_, key) = flamewm_shell::launcher::parse_typed_key(payload)?;
    let current = highlight.map(|row| row.min(rows - 1));
    match key {
        "Down" => Some(current.map_or(0, |row| (row + 1) % rows)),
        "Up" => Some(current.map_or(rows - 1, |row| (row + rows - 1) % rows)),
        "Home" => Some(0),
        "End" => Some(rows - 1),
        _ => None,
    }
}

/// True when a typed Tab closes the open overflow menu (APG: Tab leaves the menu).
pub(crate) fn overflow_menu_closes_on(payload: &str, rows: usize) -> bool {
    rows > 0
        && flamewm_shell::launcher::parse_typed_key(payload).is_some_and(|(_, key)| key == "Tab")
}

/// Row index that a typed Enter or Space activates on the open menu. `None` when no row exists, no
/// row is highlighted yet, or the text is another key.
pub(crate) fn overflow_activation_index(
    text: Option<&str>,
    rows: usize,
    highlight: Option<usize>,
) -> Option<usize> {
    if rows == 0 {
        return None;
    }
    match text? {
        "\n" | "\r" | " " => highlight.map(|row| row.min(rows - 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_and_space_activate_the_highlighted_row_while_rows_exist() {
        for text in ["\n", "\r", " "] {
            assert_eq!(
                overflow_activation_index(Some(text), 3, Some(0)),
                Some(0),
                "key {text:?}"
            );
            assert_eq!(
                overflow_activation_index(Some(text), 3, Some(2)),
                Some(2),
                "key {text:?}"
            );
            // No keyboard highlight yet: nothing is activated by Enter or Space.
            assert_eq!(overflow_activation_index(Some(text), 3, None), None);
        }
        assert_eq!(overflow_activation_index(Some("\n"), 0, Some(0)), None);
        assert_eq!(overflow_activation_index(Some(" "), 0, Some(0)), None);
    }

    #[test]
    fn other_keys_and_missing_text_do_not_activate() {
        assert_eq!(overflow_activation_index(Some("\u{1b}"), 3, Some(0)), None);
        assert_eq!(overflow_activation_index(Some("a"), 3, Some(0)), None);
        assert_eq!(overflow_activation_index(None, 3, Some(0)), None);
    }

    #[test]
    fn action_ids_skip_separators_and_keep_row_order() {
        use flamewm_ui_core::MenuEntry;
        let rows = vec![
            MenuEntry::Action {
                id: "pin".to_owned(),
                label: "P".to_owned(),
                icon: None,
                enabled: true,
            },
            MenuEntry::Separator,
            MenuEntry::Action {
                id: "close".to_owned(),
                label: "C".to_owned(),
                icon: None,
                enabled: true,
            },
        ];
        assert_eq!(
            action_ids("task.menu.", rows),
            ["task.menu.pin", "task.menu.close"]
        );
    }

    fn status_menu(kind: ContextMenuKind) -> ContextMenuState {
        ContextMenuState {
            kind,
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        }
    }

    #[test]
    fn status_menu_rows_are_disable_then_confirm_cancel_and_ok() {
        let snapshot = ShellSnapshot::default();
        let indicator = status_menu(ContextMenuKind::StatusIndicator {
            indicator: "weather".to_owned(),
        });
        assert_eq!(
            menu_row_actions(Some(&indicator), &snapshot),
            vec![crate::taskbar::status::DISABLE_MENU_ACTION.to_owned()]
        );
        let confirm = status_menu(ContextMenuKind::StatusDisableConfirm {
            indicator: "weather".to_owned(),
        });
        assert_eq!(
            menu_row_actions(Some(&confirm), &snapshot),
            vec![
                crate::taskbar::status::CONFIRM_CANCEL_ACTION.to_owned(),
                crate::taskbar::status::CONFIRM_OK_ACTION.to_owned()
            ]
        );
    }

    /// Typed-key payload `modifiers US key US text`, as the shell receives `__flamewm.ui.key`.
    fn key(name: &str) -> String {
        format!("\u{1f}{name}\u{1f}")
    }

    #[test]
    fn arrows_move_and_wrap_at_the_ends() {
        assert_eq!(overflow_menu_step(&key("Down"), 3, Some(0)), Some(1));
        assert_eq!(overflow_menu_step(&key("Down"), 3, Some(2)), Some(0));
        assert_eq!(overflow_menu_step(&key("Up"), 3, Some(0)), Some(2));
        assert_eq!(overflow_menu_step(&key("Up"), 3, Some(2)), Some(1));
        assert_eq!(overflow_menu_step(&key("End"), 3, Some(0)), Some(2));
        assert_eq!(overflow_menu_step(&key("Home"), 3, Some(2)), Some(0));
        // A single row wraps onto itself; a stale highlight past the end is clamped first.
        assert_eq!(overflow_menu_step(&key("Down"), 1, Some(0)), Some(0));
        assert_eq!(overflow_menu_step(&key("Up"), 3, Some(9)), Some(1));
    }

    #[test]
    fn first_arrow_press_highlights_a_row_when_none_is_highlighted() {
        // Nothing is highlighted when the menu opens; the first Down picks the first row, the
        // first Up the last row. Home and End behave as before.
        assert_eq!(overflow_menu_step(&key("Down"), 3, None), Some(0));
        assert_eq!(overflow_menu_step(&key("Up"), 3, None), Some(2));
        assert_eq!(overflow_menu_step(&key("Home"), 3, None), Some(0));
        assert_eq!(overflow_menu_step(&key("End"), 3, None), Some(2));
        assert_eq!(overflow_menu_step(&key("Down"), 0, None), None);
        assert_eq!(overflow_menu_step("a", 3, None), None);
    }

    #[test]
    fn taskbar_rows_dispatch_the_settings_launch_actions() {
        use super::super::helpers::general_settings_launch;
        let actions: Vec<String> = taskbar_menu(None)
            .iter()
            .map(|row| taskbar_row_action(row.id))
            .collect();
        assert_eq!(
            actions,
            ["taskbar.menu.settings", "taskbar.menu.task-manager"]
        );
        for action in &actions {
            assert!(general_settings_launch(action).is_some(), "{action}");
        }
    }

    #[test]
    fn taskbar_keyboard_rows_include_new_workspace_only_when_it_is_offered() {
        use crate::taskbar::context_menu::TASKBAR_NEW_WORKSPACE_ACTION;
        use flamewm_api::workspace::WorkspaceSnapshot;
        let menu = ContextMenuState {
            kind: ContextMenuKind::Taskbar,
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        };
        let with_count = |count: usize| ShellSnapshot {
            workspaces: Some(WorkspaceSnapshot {
                revision: 1,
                count,
                active_index: 0,
                last_index: None,
                occupancy: Vec::new(),
                names: Vec::new(),
            }),
            ..ShellSnapshot::default()
        };
        let one = menu_row_actions(Some(&menu), &with_count(1));
        assert_eq!(
            one.last().map(String::as_str),
            Some(TASKBAR_NEW_WORKSPACE_ACTION)
        );
        let full = menu_row_actions(
            Some(&menu),
            &with_count(flamewm_api::workspace::MAX_WORKSPACES),
        );
        assert!(!full
            .iter()
            .any(|action| action == TASKBAR_NEW_WORKSPACE_ACTION));
        assert_eq!(full.len(), 2);
    }

    #[test]
    fn tray_rows_follow_the_projected_row_count() {
        let row = |kind, enabled| TrayMenuRow {
            id: 0,
            label: String::new(),
            enabled,
            kind,
        };
        let action = row(TrayRowKind::Action, true);
        let divider = row(TrayRowKind::Separator, false);
        let disabled = row(TrayRowKind::Action, false);
        assert_eq!(
            tray_row_actions(&[action.clone(), divider, disabled, action.clone()]),
            ["tray.menu.0", "tray.menu.3"]
        );
        assert_eq!(tray_row_actions(&[]), Vec::<String>::new());
        let many = vec![action; TRAY_MENU_ROWS + 5];
        assert_eq!(tray_row_actions(&many).len(), TRAY_MENU_ROWS);
    }

    #[test]
    fn navigation_needs_rows_and_a_navigation_key() {
        assert_eq!(overflow_menu_step(&key("Down"), 0, None), None);
        assert_eq!(overflow_menu_step(&key("a"), 3, None), None);
        assert_eq!(overflow_menu_step(&key("Escape"), 3, Some(0)), None);
    }

    #[test]
    fn tab_closes_only_an_open_overflow_menu() {
        assert!(overflow_menu_closes_on(&key("Tab"), 3));
        assert!(!overflow_menu_closes_on(&key("Tab"), 0));
        assert!(!overflow_menu_closes_on(&key("Down"), 3));
    }
}
