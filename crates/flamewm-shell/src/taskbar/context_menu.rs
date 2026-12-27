use flamewm_api::panels::PanelsSnapshot;
use flamewm_api::settings::{SettingValue, SettingsTransaction};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::workspace::{WorkspaceSnapshot, MAX_WORKSPACES};
use flamewm_ui_core::context_menu::{settings_row, MenuRow, MenuRowKind};
use flamewm_ui_core::MenuEntry;

pub use flamewm_shell_core::menu_policy::{
    task_menu_for_entry, TASK_ROW_CLOSE, TASK_ROW_MOVE_OUTPUT, TASK_ROW_PIN, TASK_ROW_UNPIN,
    WORKSPACE_ROW_ACTIVATE, WORKSPACE_ROW_INSERT_AFTER, WORKSPACE_ROW_REMOVE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextAction {
    ActivateWorkspace {
        index: usize,
        expected_revision: u64,
    },
    InsertWorkspaceAfter {
        index: usize,
        expected_revision: u64,
    },
    RemoveWorkspace {
        index: usize,
        expected_revision: u64,
    },
}

impl ContextAction {
    #[must_use]
    pub fn into_control_request(self) -> flamewm_control_core::ControlRequest {
        use flamewm_control_core::ControlRequest;
        match self {
            Self::ActivateWorkspace {
                index,
                expected_revision,
            } => ControlRequest::ActivateWorkspace {
                index,
                expected_revision,
            },
            Self::InsertWorkspaceAfter {
                index,
                expected_revision,
            } => ControlRequest::InsertWorkspaceAfter {
                index,
                expected_revision,
            },
            Self::RemoveWorkspace {
                index,
                expected_revision,
            } => ControlRequest::RemoveWorkspace {
                index,
                expected_revision,
            },
        }
    }
}

#[must_use]
pub fn workspace_menu(
    snapshot: &WorkspaceSnapshot,
    index: usize,
) -> Vec<(MenuEntry, ContextAction)> {
    if index >= snapshot.count {
        return Vec::new();
    }
    let mut entries = vec![
        (
            MenuEntry::Action {
                id: WORKSPACE_ROW_ACTIVATE.to_owned(),
                label: "Activate".to_owned(),
                icon: None,
                enabled: index != snapshot.active_index,
            },
            ContextAction::ActivateWorkspace {
                index,
                expected_revision: snapshot.revision,
            },
        ),
        (
            MenuEntry::Action {
                id: WORKSPACE_ROW_INSERT_AFTER.to_owned(),
                label: "Insert workspace after".to_owned(),
                icon: None,
                enabled: true,
            },
            ContextAction::InsertWorkspaceAfter {
                index,
                expected_revision: snapshot.revision,
            },
        ),
    ];
    if snapshot.count > 1 {
        entries.push((
            MenuEntry::Action {
                id: WORKSPACE_ROW_REMOVE.to_owned(),
                label: "Remove workspace".to_owned(),
                icon: None,
                enabled: true,
            },
            ContextAction::RemoveWorkspace {
                index,
                expected_revision: snapshot.revision,
            },
        ));
    }
    entries
}

/// Map a stable workspace row id to a typed control, revision-fenced.
/// Row identity is the id, never the label.
#[must_use]
pub fn workspace_action(
    snapshot: &WorkspaceSnapshot,
    index: usize,
    row: &str,
) -> Option<ContextAction> {
    if index >= snapshot.count {
        return None;
    }
    match row {
        // Matches `workspace_menu`'s `enabled` rule: the active workspace's Activate row is disabled.
        WORKSPACE_ROW_ACTIVATE => {
            (index != snapshot.active_index).then_some(ContextAction::ActivateWorkspace {
                index,
                expected_revision: snapshot.revision,
            })
        }
        WORKSPACE_ROW_INSERT_AFTER => Some(ContextAction::InsertWorkspaceAfter {
            index,
            expected_revision: snapshot.revision,
        }),
        WORKSPACE_ROW_REMOVE => (snapshot.count > 1).then_some(ContextAction::RemoveWorkspace {
            index,
            expected_revision: snapshot.revision,
        }),
        _ => None,
    }
}

/// Overflow popup rows; row N is action `task.overflow.N` (rows exist in `ui/shell/task-menu.html`).
/// shortcut: 16 rows; windows past the sixteenth are not listed. Revisit when the list needs paging.
pub const TASK_OVERFLOW_MENU_ROWS: usize = 16;

/// Taskbar-background actions, with stable ids used by the context-menu projection.
pub const TASKBAR_ROW_SETTINGS: &str = "taskbar-settings";
pub const TASKBAR_ROW_TASK_MANAGER: &str = "taskbar-task-manager";
/// Adds a workspace at the end through the pager's insert-after control. Shown only while the
/// product maximum leaves room for one (see [`taskbar_new_workspace_action`]).
pub const TASKBAR_ROW_NEW_WORKSPACE: &str = "taskbar-new-workspace";
pub const TASKBAR_NEW_WORKSPACE_ACTION: &str = "taskbar.menu.new-workspace";

/// One-row status-indicator menu. The row id is the element id suffix
/// (`context-status-disable`); the action comes from `taskbar::status`.
pub const STATUS_ROW_DISABLE: &str = "status-disable";
pub const STATUS_ROW_BATTERY_PERCENT: &str = "status-battery-percent";
pub const STATUS_ROW_WIFI: &str = "status-wifi";
pub const STATUS_ROW_AIRPLANE: &str = "status-airplane";
/// Confirmation nodes in `ui/shell/task-menu.html`. The text node is sized to
/// two menu rows by the projection so the prompt wraps instead of clipping.
pub const STATUS_CONFIRM_TEXT_ID: &str = "context-confirm-text";
pub const STATUS_CONFIRM_CANCEL_ID: &str = "context-confirm-cancel";
pub const STATUS_CONFIRM_OK_ID: &str = "context-confirm-ok";

/// Status menus share the disable action and add controls for the selected indicator.
#[must_use]
pub fn status_indicator_menu(indicator: &str) -> Vec<MenuRow> {
    let check = |id, label| MenuRow {
        id,
        label,
        icon: None,
        enabled: true,
        visible: true,
        kind: MenuRowKind::Action,
    };
    let mut rows = Vec::new();
    match indicator {
        "battery" => rows.push(check(STATUS_ROW_BATTERY_PERCENT, "Show battery percentage")),
        "network" => {
            rows.push(check(STATUS_ROW_WIFI, "Wi-Fi"));
            rows.push(check(STATUS_ROW_AIRPLANE, "Airplane mode"));
        }
        _ => {}
    }
    rows.push(MenuRow {
        id: STATUS_ROW_DISABLE,
        label: "Disable icon",
        icon: Some("edit-delete"),
        enabled: true,
        visible: true,
        kind: MenuRowKind::Action,
    });
    rows
}

#[must_use]
pub fn status_row_action(id: &str) -> Option<&'static str> {
    match id {
        STATUS_ROW_BATTERY_PERCENT => Some("status.menu.battery-percent"),
        STATUS_ROW_WIFI => Some("status.menu.wifi"),
        STATUS_ROW_AIRPLANE => Some("status.menu.airplane"),
        STATUS_ROW_DISABLE => Some(crate::taskbar::status::DISABLE_MENU_ACTION),
        _ => None,
    }
}

/// The one settings write a confirmed "Disable icon" makes: exactly one
/// change, the indicator's own key, set off. Unknown indicator ids have no key
/// and produce no request, so they can never be hidden.
#[must_use]
pub fn disable_request(
    indicator: &str,
    expected_revision: u64,
) -> Option<flamewm_control_core::ControlRequest> {
    use flamewm_control_core::ControlRequest;
    let key = crate::taskbar::status::indicator_setting_key(indicator)?;
    Some(ControlRequest::ApplySettings(SettingsTransaction {
        expected_revision,
        changes: vec![flamewm_api::settings::SettingsChange {
            key: key.to_owned(),
            value: Some(SettingValue::Boolean(false)),
        }],
        reset_section: None,
    }))
}

/// The taskbar's "New workspace" is the pager's insert-after on the last workspace, so the new one
/// lands at the end. `None` without a snapshot and at the product maximum.
#[must_use]
pub fn taskbar_new_workspace_action(snapshot: &WorkspaceSnapshot) -> Option<ContextAction> {
    let index = snapshot.count.checked_sub(1)?;
    (snapshot.count < MAX_WORKSPACES).then_some(ContextAction::InsertWorkspaceAfter {
        index,
        expected_revision: snapshot.revision,
    })
}

/// Taskbar-background rows. The "New workspace" row is hidden (absent), not disabled, at the
/// product maximum, so the menu never offers an add that the platform would refuse.
#[must_use]
pub fn taskbar_menu(workspaces: Option<&WorkspaceSnapshot>) -> Vec<MenuRow> {
    let mut rows = vec![
        settings_row(TASKBAR_ROW_SETTINGS),
        MenuRow {
            id: TASKBAR_ROW_TASK_MANAGER,
            label: "Task Manager",
            icon: Some("utilities-system-monitor"),
            enabled: true,
            visible: true,
            kind: MenuRowKind::Action,
        },
    ];
    if workspaces.and_then(taskbar_new_workspace_action).is_some() {
        rows.push(MenuRow {
            id: TASKBAR_ROW_NEW_WORKSPACE,
            label: "New workspace",
            icon: Some("list-add"),
            enabled: true,
            visible: true,
            kind: MenuRowKind::Action,
        });
    }
    rows
}

/// Visible context-menu row count for a menu kind. Row identity is the
/// row id, never the label. Used to size the native surface to its content
/// rows so no spare (black) area remains.
/// Visible context-menu parts (C08): one `MenuPart::Row` per visible row.
/// Height derives from these parts via `menu_policy::context_menu_size`;
/// minimum width is the canonical `MIN_ROW_WIDTH`.
#[must_use]
pub fn visible_row_count_for_kind(
    panels: &PanelsSnapshot,
    windows: &[WindowSnapshot],
    outputs: &[flamewm_api::display::OutputSnapshot],
    workspaces: Option<&WorkspaceSnapshot>,
    kind: &crate::ContextMenuKind,
) -> usize {
    match kind {
        crate::ContextMenuKind::Task(id) => task_menu_for_entry(panels, windows, outputs, id).len(),
        crate::ContextMenuKind::Workspace { index } => {
            workspaces.map_or(0, |snapshot| workspace_menu(snapshot, *index).len())
        }
        crate::ContextMenuKind::Taskbar => taskbar_menu(workspaces).len(),
        crate::ContextMenuKind::StatusIndicator { indicator } => {
            status_indicator_menu(indicator).len()
        }
        // Two header rows (the wrapped prompt) plus Cancel and Ok.
        crate::ContextMenuKind::StatusDisableConfirm { .. } => 4,
        // Two rows: the favorite toggle ("Add to favorites" or "Remove from favorites") and
        // "Properties".
        crate::ContextMenuKind::StartApp(_) => 2,
        crate::ContextMenuKind::TrayItem { rows, .. } => {
            rows.len().min(crate::tray_host::TRAY_MENU_ROWS)
        }
        crate::ContextMenuKind::TaskOverflow { entries } => {
            entries.len().min(TASK_OVERFLOW_MENU_ROWS)
        }
    }
}

/// Stable row identity for a task entry slot: entry id plus policy row id.
pub use flamewm_shell_core::menu_policy::row_identity;

#[cfg(test)]
mod taskbar_menu_tests {
    use super::*;
    use flamewm_shell_core::popup::context_menu_size;
    use flamewm_ui_core::context_menu::{
        settings_row, MenuRowKind, MENU_MIN_WIDTH, MENU_PADDING, ROW_HEIGHT, ROW_ICON_SIZE,
    };

    const TASK_MENU_HTML: &str = include_str!("../../../../ui/shell/task-menu.html");

    /// Every `class="menu-row"` button line in the task menu markup.
    fn menu_rows(html: &str) -> Vec<&str> {
        html.lines()
            .filter(|line| line.contains("class=\"menu-row\""))
            .collect()
    }

    fn row_for<'a>(html: &'a str, id: &str) -> &'a str {
        let marker = format!("id=\"{id}\"");
        menu_rows(html)
            .into_iter()
            .find(|line| line.contains(&marker))
            .unwrap_or_else(|| panic!("no menu row `{id}` in markup"))
    }

    #[test]
    fn every_markup_menu_row_has_canonical_icon_size_and_action() {
        // Tray rows are text-only: their labels come from the item's dbusmenu layout.
        // Overflow rows are text-only too: their labels are live window titles.
        let (tray, rows): (Vec<&str>, Vec<&str>) = menu_rows(TASK_MENU_HTML)
            .into_iter()
            .partition(|line| line.contains("data-action=\"tray.menu."));
        let rows: Vec<&str> = rows
            .into_iter()
            .filter(|line| !line.contains("data-action=\"task.overflow."))
            .collect();
        // Move to next screen, pin, unpin, close, favorite add/remove, Properties, workspace x3,
        // settings, task manager, new workspace, status controls, Disable icon, Cancel and Ok.
        assert_eq!(rows.len(), 19);
        assert_eq!(tray.len(), crate::tray_host::TRAY_MENU_ROWS);
        for line in rows {
            if line.contains("role=\"menuitemcheckbox\"") {
                assert!(line.contains("class=\"menu-check-box\""), "{line}");
                assert!(line.contains("data-action=\"status.menu."), "{line}");
                continue;
            }
            assert!(
                line.contains(&format!(
                    "width=\"{ROW_ICON_SIZE}\" height=\"{ROW_ICON_SIZE}\""
                )),
                "{line}"
            );
            assert!(line.contains("data-action=\""), "{line}");
        }
    }

    #[test]
    fn markup_rows_carry_policy_row_ids_and_actions() {
        let expected = [
            (
                format!("context-{STATUS_ROW_BATTERY_PERCENT}"),
                "status.menu.battery-percent",
            ),
            (format!("context-{STATUS_ROW_WIFI}"), "status.menu.wifi"),
            (
                format!("context-{STATUS_ROW_AIRPLANE}"),
                "status.menu.airplane",
            ),
            (
                format!("context-task-{TASK_ROW_MOVE_OUTPUT}"),
                "task.menu.move-output",
            ),
            (format!("context-task-{TASK_ROW_PIN}"), "task.menu.pin"),
            (format!("context-task-{TASK_ROW_UNPIN}"), "task.menu.unpin"),
            (format!("context-task-{TASK_ROW_CLOSE}"), "task.menu.close"),
            (
                format!("context-workspace-{WORKSPACE_ROW_ACTIVATE}"),
                "workspace.menu.activate",
            ),
            (
                format!("context-workspace-{WORKSPACE_ROW_INSERT_AFTER}"),
                "workspace.menu.insert-after",
            ),
            (
                format!("context-workspace-{WORKSPACE_ROW_REMOVE}"),
                "workspace.menu.remove",
            ),
            (
                format!("context-{TASKBAR_ROW_SETTINGS}"),
                "taskbar.menu.settings",
            ),
            (
                format!("context-{TASKBAR_ROW_TASK_MANAGER}"),
                "taskbar.menu.task-manager",
            ),
            (
                format!("context-{TASKBAR_ROW_NEW_WORKSPACE}"),
                "taskbar.menu.new-workspace",
            ),
        ];
        for (id, action) in expected {
            let row = row_for(TASK_MENU_HTML, &id);
            assert!(row.contains(&format!("data-action=\"{action}\"")), "{row}");
        }
    }

    #[test]
    fn taskbar_kind_size_matches_its_single_settings_row() {
        let rows = taskbar_menu(None);
        assert_eq!(rows.len(), 2);
        let size = context_menu_size(rows.len());
        assert_eq!(size.width, MENU_MIN_WIDTH);
        assert_eq!(size.height, 2 * MENU_PADDING + 2 * ROW_HEIGHT);
    }

    #[test]
    fn workspace_kind_size_matches_its_markup_rows() {
        let snapshot = WorkspaceSnapshot {
            revision: 1,
            count: 2,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: vec!["1".to_owned(), "2".to_owned()],
        };
        let rows = workspace_menu(&snapshot, 0);
        assert_eq!(rows.len(), 3);
        let size = context_menu_size(rows.len());
        assert_eq!(size.width, MENU_MIN_WIDTH);
        assert_eq!(size.height, 2 * MENU_PADDING + 3 * ROW_HEIGHT);
        for (entry, _) in rows {
            let MenuEntry::Action { id, .. } = entry else {
                panic!("workspace menu must contain only action rows");
            };
            row_for(TASK_MENU_HTML, &format!("context-workspace-{id}"));
        }
    }

    #[test]
    fn workspace_activate_is_refused_on_the_active_workspace_only() {
        let snapshot = WorkspaceSnapshot {
            revision: 1,
            count: 2,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: vec!["1".to_owned(), "2".to_owned()],
        };
        assert!(workspace_action(&snapshot, 0, WORKSPACE_ROW_ACTIVATE).is_none());
        assert!(matches!(
            workspace_action(&snapshot, 1, WORKSPACE_ROW_ACTIVATE),
            Some(ContextAction::ActivateWorkspace { index: 1, .. })
        ));
    }

    #[test]
    fn settings_markup_row_matches_shared_settings_row_contract() {
        let row = settings_row(TASKBAR_ROW_SETTINGS);
        let markup = row_for(TASK_MENU_HTML, &format!("context-{}", row.id));
        assert!(markup.contains(&format!("src=\"assets/breeze/{}.svg\"", row.icon.unwrap())));
        assert!(markup.contains(&format!("<span>{}</span>", row.label)));
        assert!(markup.contains("data-action=\"taskbar.menu.settings\""));
    }

    #[test]
    fn taskbar_settings_row_is_the_only_visible_taskbar_row() {
        let policy_ids: Vec<String> = taskbar_menu(None)
            .iter()
            .map(|row| format!("context-{}", row.id))
            .collect();
        assert_eq!(
            policy_ids,
            vec![
                "context-taskbar-settings".to_owned(),
                "context-taskbar-task-manager".to_owned()
            ]
        );
    }

    #[test]
    fn taskbar_background_menu_has_exactly_one_flamewm_settings_row() {
        let rows = taskbar_menu(None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], settings_row(TASKBAR_ROW_SETTINGS));
        assert_eq!(rows[1].label, "Task Manager");
        assert_eq!(rows[0].kind, MenuRowKind::Action);
        assert_eq!(rows[0].label, "FlameWM Settings");
        assert_eq!(rows[0].icon, Some("preferences-desktop"));
    }

    #[test]
    fn status_menu_is_one_disable_row_and_confirms_one_write() {
        let rows = status_indicator_menu("weather");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "Disable icon");
        assert_eq!(rows[0].id, STATUS_ROW_DISABLE);
        assert_eq!(format!("context-{}", rows[0].id), "context-status-disable");

        let request = disable_request("notifications", 7).expect("bell is settings-backed");
        let flamewm_control_core::ControlRequest::ApplySettings(transaction) = request else {
            panic!("expected a settings write");
        };
        assert_eq!(transaction.changes.len(), 1);
        assert_eq!(transaction.changes[0].key, "taskbarShowNotifications");
        assert_eq!(
            transaction.changes[0].value,
            Some(SettingValue::Boolean(false))
        );

        let request = disable_request("weather", 7).expect("weather is settings-backed");
        let flamewm_control_core::ControlRequest::ApplySettings(transaction) = request else {
            panic!("expected a settings write");
        };
        assert_eq!(transaction.expected_revision, 7);
        assert_eq!(transaction.changes.len(), 1);
        assert_eq!(transaction.changes[0].key, "taskbarShowWeather");
        assert_eq!(
            transaction.changes[0].value,
            Some(SettingValue::Boolean(false))
        );
        assert!(disable_request("future", 7).is_none());
    }

    #[test]
    fn status_menus_offer_the_expected_toggles() {
        let battery = status_indicator_menu("battery");
        assert_eq!(battery[0].id, STATUS_ROW_BATTERY_PERCENT);
        assert_eq!(
            status_row_action(battery[0].id),
            Some("status.menu.battery-percent")
        );
        let network = status_indicator_menu("network");
        assert_eq!(
            network.iter().map(|row| row.id).collect::<Vec<_>>(),
            vec![STATUS_ROW_WIFI, STATUS_ROW_AIRPLANE, STATUS_ROW_DISABLE]
        );
        assert_eq!(status_row_action(STATUS_ROW_WIFI), Some("status.menu.wifi"));
        assert_eq!(
            status_row_action(STATUS_ROW_AIRPLANE),
            Some("status.menu.airplane")
        );
    }

    #[test]
    fn task_menu_frame_is_the_shared_neutral_border() {
        const SHARED_MENU_CSS: &str = include_str!("../../../../ui/shared/menu.css");
        let frame = SHARED_MENU_CSS
            .lines()
            .find(|line| line.starts_with(".context-menu {"))
            .expect("shared menu frame rule");
        assert!(frame.contains("border:1px solid var(--rim)"), "{frame}");
        assert!(
            SHARED_MENU_CSS.contains("--rim:#ffffff7f"),
            "shared menu sheet must declare the literal --rim token"
        );
        assert!(
            !TASK_MENU_HTML.contains("style="),
            "task menu markup must not override the frame inline"
        );
    }

    #[test]
    fn task_and_desktop_menu_rows_share_one_structure() {
        const DESKTOP_HTML: &str = include_str!("../../../../ui/desktop/menu-popup.html");
        for (name, html) in [("task", TASK_MENU_HTML), ("desktop", DESKTOP_HTML)] {
            // `confirm.*`/`downloads.notice.*` rows live in the text-only `.desktop-confirm` notice dialogs, not icon menus.
            // `tray.menu.*` rows are text-only: their labels come from the tray item's dbusmenu layout.
            let rows: Vec<&str> = menu_rows(html)
                .into_iter()
                .filter(|line| {
                    !line.contains("data-action=\"confirm.")
                        && !line.contains("data-action=\"downloads.notice.")
                        && !line.contains("data-action=\"tray.menu.")
                        && !line.contains("data-action=\"task.overflow.")
                        && !line.contains("role=\"menuitemcheckbox\"")
                })
                .collect();
            assert!(!rows.is_empty(), "{name} menu has rows");
            for line in rows {
                assert!(line.contains("<img "), "{name}: {line}");
                assert!(
                    (line.contains("<span>") || line.contains("<span id="))
                        && line.contains("</span></button>"),
                    "{name}: {line}"
                );
            }
        }
    }

    #[test]
    fn taskbar_html_uses_shared_labels_and_settings_icon() {
        let html = include_str!("../../../../ui/shell/task-menu.html");
        assert!(
            !html.contains("Add Virtual Desktop"),
            "unrouted row removed"
        );
        assert!(!html.contains("Create New Virtual Desktop"));
        assert!(html.contains(
            "preferences-desktop.svg\" width=\"16\" height=\"16\"><span>FlameWM Settings</span>"
        ));
        assert!(html.contains(
            "data-action=\"taskbar.menu.new-workspace\"><img src=\"assets/breeze/list-add.svg\" width=\"16\" height=\"16\"><span>New workspace</span>"
        ));
    }

    fn topology(count: usize) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            revision: 4,
            count,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: Vec::new(),
        }
    }

    #[test]
    fn new_workspace_row_is_offered_only_when_a_workspace_can_be_added() {
        assert!(!taskbar_menu(None)
            .iter()
            .any(|row| row.id == TASKBAR_ROW_NEW_WORKSPACE));
        for count in [1, MAX_WORKSPACES - 1] {
            let rows = taskbar_menu(Some(&topology(count)));
            assert_eq!(rows.len(), 3, "count {count}");
            assert_eq!(rows[2].id, TASKBAR_ROW_NEW_WORKSPACE);
            assert_eq!(rows[2].label, "New workspace");
            assert_eq!(rows[2].kind, MenuRowKind::Action);
        }
        // At the maximum the row is absent, so the menu is two rows tall again.
        let rows = taskbar_menu(Some(&topology(MAX_WORKSPACES)));
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.id != TASKBAR_ROW_NEW_WORKSPACE));
    }

    #[test]
    fn new_workspace_action_reuses_the_pager_insert_after_control() {
        let snapshot = topology(1);
        assert_eq!(
            taskbar_new_workspace_action(&snapshot),
            Some(ContextAction::InsertWorkspaceAfter {
                index: 0,
                expected_revision: 4,
            })
        );
        assert_eq!(
            taskbar_new_workspace_action(&snapshot).map(ContextAction::into_control_request),
            Some(flamewm_control_core::ControlRequest::InsertWorkspaceAfter {
                index: 0,
                expected_revision: 4,
            })
        );
        // The new workspace goes after the last one, whatever the active index is.
        let mut third = topology(3);
        third.active_index = 2;
        assert!(matches!(
            taskbar_new_workspace_action(&third),
            Some(ContextAction::InsertWorkspaceAfter { index: 2, .. })
        ));
        assert!(taskbar_new_workspace_action(&topology(MAX_WORKSPACES)).is_none());
        assert!(taskbar_new_workspace_action(&topology(0)).is_none());
    }

    #[test]
    fn new_workspace_row_id_maps_to_its_dispatched_action() {
        let suffix = TASKBAR_ROW_NEW_WORKSPACE
            .strip_prefix("taskbar-")
            .expect("taskbar row ids carry the taskbar prefix");
        assert_eq!(
            TASKBAR_NEW_WORKSPACE_ACTION,
            format!("taskbar.menu.{suffix}")
        );
    }

    #[test]
    fn taskbar_menu_height_counts_only_the_rows_it_shows() {
        let snapshot = crate::runtime::ShellSnapshot::default();
        let count = |workspaces: Option<&WorkspaceSnapshot>| {
            visible_row_count_for_kind(
                &snapshot.panels,
                &snapshot.windows,
                &snapshot.displays.outputs,
                workspaces,
                &crate::ContextMenuKind::Taskbar,
            )
        };
        assert_eq!(count(None), 2);
        assert_eq!(count(Some(&topology(1))), 3);
        assert_eq!(count(Some(&topology(MAX_WORKSPACES))), 2);
        let size = context_menu_size(count(Some(&topology(1))));
        assert_eq!(size.height, 2 * MENU_PADDING + 3 * ROW_HEIGHT);
        let size = context_menu_size(count(Some(&topology(MAX_WORKSPACES))));
        assert_eq!(size.height, 2 * MENU_PADDING + 2 * ROW_HEIGHT);
    }
}
