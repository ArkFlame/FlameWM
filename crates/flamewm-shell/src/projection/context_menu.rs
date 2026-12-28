//! Context menu projection for the shell task-menu popup document.

use super::*;

use flamewm_tray::{MenuToggle, TrayMenuRow, TrayRowKind};

use crate::taskbar::context_menu::TASK_OVERFLOW_MENU_ROWS;

/// Fade of a disabled menu row; the same 0.4 the dock uses for its off-bar slots.
const DISABLED_ROW_OPACITY: f32 = 0.4;

pub fn project_context_menu(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    settings: &SettingsSnapshot,
    state: Option<&crate::ContextMenuState>,
    start_favorites: &[String],
    overflow_highlight: Option<usize>,
) -> Result<(), String> {
    // Shared menu surface (radius + glass) from the Surfaces settings, same owner as desktop menus.
    let surface = flamewm_ui_core::context_menu::menu_surface(settings);
    // The shell task-menu popup document holds only the `task-menu` root; desktop roots live in the desktop document.
    crate::settings_projection::apply_surface_glass(document, settings, "task-menu")?;
    document.corner_radius("task-menu", surface.radius as f32)?;
    for id in [
        "context-task-close",
        "context-task-move-output",
        "context-task-pin",
        "context-task-unpin",
        "context-workspace-activate",
        "context-workspace-insert-after",
        "context-workspace-remove",
        "context-taskbar-settings",
        "context-taskbar-task-manager",
        "context-taskbar-new-workspace",
        "context-start-add",
        "context-start-remove",
        "context-start-properties",
    ] {
        document.visible(id, false)?;
    }
    for id in [
        "context-status-disable",
        "context-status-battery-percent",
        "context-status-wifi",
        "context-status-airplane",
        crate::taskbar::context_menu::STATUS_CONFIRM_TEXT_ID,
        crate::taskbar::context_menu::STATUS_CONFIRM_CANCEL_ID,
        crate::taskbar::context_menu::STATUS_CONFIRM_OK_ID,
    ] {
        document.visible(id, false)?;
    }
    // One id buffer for the whole projection: every row id is rewritten in place instead of
    // allocating a fresh String per row on each menu projection.
    let mut id = String::new();
    for index in 0..crate::tray_host::TRAY_MENU_ROWS {
        id.clear();
        let _ = write!(id, "context-tray-{index}");
        document.visible(&id, false)?;
    }
    for index in 0..TASK_OVERFLOW_MENU_ROWS {
        id.clear();
        let _ = write!(id, "context-overflow-{index}");
        document.visible(&id, false)?;
    }
    let Some(state) = state else {
        return Ok(());
    };
    match &state.kind {
        crate::ContextMenuKind::Task(id) => {
            task_menu::project_task_rows(document, snapshot, id, overflow_highlight)?;
        }
        crate::ContextMenuKind::Workspace { index } => {
            if let Some(workspaces) = snapshot.workspaces.as_ref() {
                let actions = crate::taskbar::context_menu::workspace_menu(workspaces, *index)
                    .into_iter()
                    .filter_map(|(entry, _)| match entry {
                        flamewm_ui_core::MenuEntry::Action { id, enabled, .. } => {
                            Some((id, enabled))
                        }
                        _ => None,
                    });
                for (row, (mut id, enabled)) in actions.enumerate() {
                    id.insert_str(0, "context-workspace-");
                    document.visible(&id, true)?;
                    // A disabled row (the active workspace's Activate) is dimmed and marked; its action is refused.
                    document.opacity(&id, if enabled { 1.0 } else { DISABLED_ROW_OPACITY })?;
                    document.attribute(
                        &id,
                        "aria-disabled",
                        if enabled { "false" } else { "true" },
                    )?;
                    mark_menu_row(document, &id, overflow_highlight == Some(row))?;
                }
            }
        }
        crate::ContextMenuKind::Taskbar => {
            for (row, menu_row) in
                crate::taskbar::context_menu::taskbar_menu(snapshot.workspaces.as_ref())
                    .iter()
                    .enumerate()
            {
                id.clear();
                let _ = write!(id, "context-{}", menu_row.id);
                document.visible(&id, true)?;
                mark_menu_row(document, &id, overflow_highlight == Some(row))?;
            }
        }
        crate::ContextMenuKind::StatusIndicator { indicator } => {
            for (row, menu_row) in crate::taskbar::context_menu::status_indicator_menu(indicator)
                .iter()
                .enumerate()
            {
                id.clear();
                let _ = write!(id, "context-{}", menu_row.id);
                document.visible(&id, true)?;
                let checked = match menu_row.id {
                    crate::taskbar::context_menu::STATUS_ROW_BATTERY_PERCENT => Some(!matches!(
                        settings.values.get("taskbarShowBatteryPercentage"),
                        Some(flamewm_api::settings::SettingValue::Boolean(false))
                    )),
                    crate::taskbar::context_menu::STATUS_ROW_WIFI => Some(
                        snapshot
                            .system
                            .network
                            .wifi_pending
                            .unwrap_or(snapshot.system.network.wifi_enabled),
                    ),
                    crate::taskbar::context_menu::STATUS_ROW_AIRPLANE => {
                        Some(crate::projection::airplane_active(&snapshot.system))
                    }
                    _ => None,
                };
                if let Some(checked) = checked {
                    document.attribute(
                        &id,
                        "aria-checked",
                        if checked { "true" } else { "false" },
                    )?;
                    document.text(
                        &format!("{id}-check"),
                        if checked { "✓" } else { "\u{200b}" }.to_owned(),
                    )?;
                }
                // A Wi-Fi row with a hardware-blocked radio is dimmed and marked; its click is refused.
                let unavailable = menu_row.id == crate::taskbar::context_menu::STATUS_ROW_WIFI
                    && !snapshot.system.network.wifi_hardware_enabled;
                document.opacity(
                    &id,
                    if unavailable {
                        DISABLED_ROW_OPACITY
                    } else {
                        1.0
                    },
                )?;
                document.attribute(
                    &id,
                    "aria-disabled",
                    if unavailable { "true" } else { "false" },
                )?;
                mark_menu_row(document, &id, overflow_highlight == Some(row))?;
            }
        }
        crate::ContextMenuKind::StatusDisableConfirm { .. } => {
            // The prompt spans two row heights of the menu; the surface is sized
            // for four rows (the prompt plus Cancel and Ok), so the text wraps
            // inside the card instead of clipping.
            document.text_ref(
                crate::taskbar::context_menu::STATUS_CONFIRM_TEXT_ID,
                crate::taskbar::status::DISABLE_CONFIRM_TEXT,
            )?;
            document.size(
                crate::taskbar::context_menu::STATUS_CONFIRM_TEXT_ID,
                flamewm_ui_core::context_menu::MIN_ROW_WIDTH as f32,
                62.0,
            )?;
            document.visible(crate::taskbar::context_menu::STATUS_CONFIRM_TEXT_ID, true)?;
            document.visible(crate::taskbar::context_menu::STATUS_CONFIRM_CANCEL_ID, true)?;
            document.visible(crate::taskbar::context_menu::STATUS_CONFIRM_OK_ID, true)?;
            mark_menu_row(
                document,
                crate::taskbar::context_menu::STATUS_CONFIRM_CANCEL_ID,
                overflow_highlight == Some(0),
            )?;
            mark_menu_row(
                document,
                crate::taskbar::context_menu::STATUS_CONFIRM_OK_ID,
                overflow_highlight == Some(1),
            )?;
        }
        crate::ContextMenuKind::TaskOverflow { entries } => {
            for (index, state) in entries.iter().take(TASK_OVERFLOW_MENU_ROWS).enumerate() {
                let label = crate::projection::task_label(snapshot, state);
                id.clear();
                let _ = write!(id, "context-overflow-{index}");
                let base = id.len();
                id.push_str("-label");
                document.text_ref(&id, label)?;
                id.truncate(base);
                document.visible(&id, true)?;
                // WAI-ARIA APG menu button: one active item, roving tabindex.
                mark_menu_row(document, &id, overflow_highlight == Some(index))?;
            }
        }
        crate::ContextMenuKind::TrayItem { rows, .. } => {
            for (index, row) in rows
                .iter()
                .take(crate::tray_host::TRAY_MENU_ROWS)
                .enumerate()
            {
                project_tray_row(document, index, row, overflow_highlight == Some(index))?;
            }
        }
        crate::ContextMenuKind::StartApp(app) => {
            // Row 0 is the favorite toggle for the current state (the hidden pair member is
            // cleared); row 1 is Properties. The keyboard highlight selects between them; with no
            // highlight yet neither row is marked, as on every other row menu.
            let favorite = start_favorites.iter().any(|id| id == app.as_str());
            let (shown, hidden) = if favorite {
                ("context-start-remove", "context-start-add")
            } else {
                ("context-start-add", "context-start-remove")
            };
            document.visible(shown, true)?;
            document.visible(hidden, false)?;
            document.visible("context-start-properties", true)?;
            mark_menu_row(document, shown, overflow_highlight == Some(0))?;
            mark_menu_row(document, hidden, false)?;
            mark_menu_row(
                document,
                "context-start-properties",
                overflow_highlight == Some(1),
            )?;
        }
    }
    Ok(())
}

/// One row of the tray dbusmenu popup, row `index` of its level. A divider shows its hairline and
/// nothing else. A checkmark or radio row shows its mark and `aria-checked`. A disabled row is
/// dimmed and marked `aria-disabled`. A submenu parent shows a trailing arrow, and the `Back` row
/// leads with one.
fn project_tray_row(
    document: &mut impl UiDocumentAccess,
    index: usize,
    row: &TrayMenuRow,
    highlighted: bool,
) -> Result<(), String> {
    let id = format!("context-tray-{index}");
    let rule = format!("{id}-rule");
    let check = format!("{id}-check");
    let label = format!("{id}-label");
    let arrow = format!("{id}-arrow");
    let divider = row.kind == TrayRowKind::Separator;
    document.visible(&id, true)?;
    document.visible(&rule, divider)?;
    document.visible(&label, !divider)?;
    document.visible(&arrow, false)?;
    document.visible(&check, false)?;
    if divider {
        document.attribute(&id, "aria-disabled", "true")?;
        document.opacity(&id, 1.0)?;
        return mark_menu_row(document, &id, false);
    }
    let (checked, mark) = match &row.kind {
        TrayRowKind::Toggle(MenuToggle::Check(on)) => (Some(*on), "✓"),
        TrayRowKind::Toggle(MenuToggle::Radio(on)) => (Some(*on), "●"),
        _ => (None, ""),
    };
    if let Some(on) = checked {
        // An off toggle keeps its empty box, as Plasma draws it; only the mark is cleared.
        document.visible(&check, true)?;
        document.text_ref(&check, if on { mark } else { "" })?;
        document.attribute(&id, "aria-checked", if on { "true" } else { "false" })?;
    }
    if matches!(row.kind, TrayRowKind::Submenu(_)) {
        document.visible(&arrow, true)?;
        document.text_ref(&arrow, "›")?;
    }
    let text = if row.kind == TrayRowKind::Back {
        format!("‹ {}", row.label)
    } else {
        row.label.clone()
    };
    document.text_ref(&label, &text)?;
    document.opacity(
        &id,
        if row.enabled {
            1.0
        } else {
            DISABLED_ROW_OPACITY
        },
    )?;
    document.attribute(
        &id,
        "aria-disabled",
        if row.enabled { "false" } else { "true" },
    )?;
    mark_menu_row(document, &id, highlighted)
}

/// WAI-ARIA APG menu item state for one row: `aria-selected`, roving `tabindex`, and the pager's
/// active fill on the highlighted row only.
pub(super) fn mark_menu_row(
    document: &mut impl UiDocumentAccess,
    element: &str,
    highlighted: bool,
) -> Result<(), String> {
    document.attribute(
        element,
        "aria-selected",
        if highlighted { "true" } else { "false" },
    )?;
    document.attribute(element, "tabindex", if highlighted { "0" } else { "-1" })?;
    if highlighted {
        document.background(element, super::panel::pager_active_fill())
    } else {
        document.background_clear(element)
    }
}

#[cfg(test)]
mod tests {
    use super::{project_context_menu, DISABLED_ROW_OPACITY};
    use crate::runtime::{ContextMenuKind, ContextMenuState, ShellSnapshot};
    use crate::test_recorder::{NullDocument, Recording};
    use flamewm_api::settings::SettingsSnapshot;
    use flamewm_api::workspace::WorkspaceSnapshot;

    const TASK_MENU_HTML: &str = include_str!("../../../../ui/shell/task-menu.html");
    const SHELL_CSS: &str = include_str!("../../../../ui/shell/flamewm.css");

    #[test]
    fn status_checkboxes_reflect_settings_and_pending_wifi_state() {
        use flamewm_api::settings::SettingValue;

        let mut snapshot = ShellSnapshot::default();
        let network = &mut std::rc::Rc::make_mut(&mut snapshot.system).network;
        network.wifi_enabled = true;
        network.wifi_pending = Some(false);
        let mut settings = SettingsSnapshot::new(1);
        settings.values.insert(
            "taskbarShowBatteryPercentage".to_owned(),
            SettingValue::Boolean(false),
        );
        for (indicator, row, checked) in [
            ("battery", "context-status-battery-percent", false),
            ("network", "context-status-wifi", false),
        ] {
            let state = ContextMenuState {
                kind: ContextMenuKind::StatusIndicator {
                    indicator: indicator.to_owned(),
                },
                revision: 1,
                output: None,
                interaction: None,
                anchor: None,
            };
            let mut inner = NullDocument;
            let mut document = Recording::new(&mut inner);
            project_context_menu(&mut document, &snapshot, &settings, Some(&state), &[], None)
                .unwrap();
            assert!(document.recorded.visible[row]);
            assert_eq!(
                document.recorded.attribute(row, "aria-checked"),
                Some(if checked { "true" } else { "false" })
            );
        }
    }

    #[test]
    fn tray_popup_rows_show_back_marks_dividers_arrows_and_disabled_state() {
        use flamewm_tray::{ItemKey, MenuToggle, TrayMenuRow, TrayRowKind};

        let row = |id: i32, label: &str, enabled: bool, kind: TrayRowKind| TrayMenuRow {
            id,
            label: label.into(),
            enabled,
            kind,
        };
        let state = ContextMenuState {
            kind: ContextMenuKind::TrayItem {
                key: ItemKey::new(":1.9", "/StatusNotifierItem").expect("key"),
                menu_path: "/MenuBar".to_owned(),
                rows: vec![
                    TrayMenuRow::back(),
                    row(
                        1,
                        "Checked",
                        true,
                        TrayRowKind::Toggle(MenuToggle::Check(true)),
                    ),
                    row(2, "", false, TrayRowKind::Separator),
                    row(
                        3,
                        "Radio",
                        true,
                        TrayRowKind::Toggle(MenuToggle::Radio(false)),
                    ),
                    row(4, "More", false, TrayRowKind::Submenu(Vec::new())),
                ],
                trail: vec![Vec::new()],
            },
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        };
        let snapshot = ShellSnapshot::default();
        let settings = SettingsSnapshot::new(1);
        let mut inner = NullDocument;
        let mut document = Recording::new(&mut inner);
        project_context_menu(&mut document, &snapshot, &settings, Some(&state), &[], None).unwrap();
        let recorded = &document.recorded;

        // Back leads its level with a chevron and stays a live row.
        assert_eq!(recorded.texts["context-tray-0-label"], "‹ Back");
        assert_eq!(
            recorded.attribute("context-tray-0", "aria-disabled"),
            Some("false")
        );
        // A divider shows only its hairline, is marked disabled and keeps full opacity.
        assert!(recorded.visible["context-tray-2-rule"]);
        assert!(!recorded.visible["context-tray-2-label"]);
        assert_eq!(
            recorded.attribute("context-tray-2", "aria-disabled"),
            Some("true")
        );
        assert_eq!(recorded.opacities["context-tray-2"], 1.0);
        // A checkmark on shows its mark; a radio off keeps its empty box.
        assert!(recorded.visible["context-tray-1-check"]);
        assert_eq!(recorded.texts["context-tray-1-check"], "✓");
        assert_eq!(
            recorded.attribute("context-tray-1", "aria-checked"),
            Some("true")
        );
        assert!(recorded.visible["context-tray-3-check"]);
        assert_eq!(recorded.texts["context-tray-3-check"], "");
        assert_eq!(
            recorded.attribute("context-tray-3", "aria-checked"),
            Some("false")
        );
        // A disabled submenu parent dims, shows its arrow and reports itself disabled.
        assert!(recorded.visible["context-tray-4-arrow"]);
        assert_eq!(recorded.texts["context-tray-4-arrow"], "›");
        assert_eq!(recorded.opacities["context-tray-4"], DISABLED_ROW_OPACITY);
        assert_eq!(
            recorded.attribute("context-tray-4", "aria-disabled"),
            Some("true")
        );
        // Plain rows and the Back row hide the check box and the arrow.
        assert!(!recorded.visible["context-tray-0-arrow"]);
        assert!(!recorded.visible["context-tray-0-check"]);
    }

    #[test]
    fn blocked_wifi_row_is_dimmed_and_marked_disabled() {
        let mut snapshot = ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .network
            .wifi_hardware_enabled = false;
        let state = ContextMenuState {
            kind: ContextMenuKind::StatusIndicator {
                indicator: "network".to_owned(),
            },
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        };
        let mut inner = NullDocument;
        let mut document = Recording::new(&mut inner);
        project_context_menu(
            &mut document,
            &snapshot,
            &SettingsSnapshot::new(1),
            Some(&state),
            &[],
            None,
        )
        .unwrap();
        assert_eq!(
            document.recorded.opacities["context-status-wifi"],
            DISABLED_ROW_OPACITY
        );
        assert_eq!(
            document
                .recorded
                .attribute("context-status-wifi", "aria-disabled"),
            Some("true")
        );
        assert_eq!(
            document
                .recorded
                .attribute("context-status-airplane", "aria-disabled"),
            Some("false")
        );
    }

    #[test]
    fn active_workspace_activate_row_is_dimmed_and_marked_disabled() {
        let snapshot = ShellSnapshot {
            workspaces: Some(WorkspaceSnapshot {
                revision: 1,
                count: 2,
                active_index: 0,
                last_index: None,
                occupancy: Vec::new(),
                names: vec!["1".to_owned(), "2".to_owned()],
            }),
            ..ShellSnapshot::default()
        };
        let state = ContextMenuState {
            kind: ContextMenuKind::Workspace { index: 0 },
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        };
        let mut inner = NullDocument;
        let mut document = Recording::new(&mut inner);
        project_context_menu(
            &mut document,
            &snapshot,
            &SettingsSnapshot::new(1),
            Some(&state),
            &[],
            None,
        )
        .unwrap();
        let recorded = &document.recorded;
        assert_eq!(
            recorded.opacities.get("context-workspace-activate"),
            Some(&DISABLED_ROW_OPACITY)
        );
        assert_eq!(
            recorded.attribute("context-workspace-activate", "aria-disabled"),
            Some("true")
        );
        assert_eq!(
            recorded.opacities.get("context-workspace-insert-after"),
            Some(&1.0)
        );
        assert_eq!(
            recorded.attribute("context-workspace-insert-after", "aria-disabled"),
            Some("false")
        );
    }

    #[test]
    fn taskbar_new_workspace_row_is_shown_below_the_workspace_maximum_only() {
        let taskbar_with = |count: usize| {
            let snapshot = ShellSnapshot {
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
            let state = ContextMenuState {
                kind: ContextMenuKind::Taskbar,
                revision: 1,
                output: None,
                interaction: None,
                anchor: None,
            };
            let mut inner = NullDocument;
            let mut document = Recording::new(&mut inner);
            project_context_menu(
                &mut document,
                &snapshot,
                &SettingsSnapshot::new(1),
                Some(&state),
                &[],
                None,
            )
            .unwrap();
            document.recorded.visible
        };
        let row = "context-taskbar-new-workspace";
        let one = taskbar_with(1);
        assert_eq!(one.get(row), Some(&true));
        assert_eq!(one.get("context-taskbar-settings"), Some(&true));
        let full = taskbar_with(flamewm_api::workspace::MAX_WORKSPACES);
        assert_eq!(full.get(row), Some(&false));
        assert_eq!(full.get("context-taskbar-task-manager"), Some(&true));
    }

    #[test]
    fn start_app_rows_are_highlighted_only_by_the_keyboard_highlight() {
        let state = ContextMenuState {
            kind: ContextMenuKind::StartApp(flamewm_api::DesktopAppId::new("org.example.editor")),
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        };
        let selected = |highlight: Option<usize>| {
            let mut inner = NullDocument;
            let mut document = Recording::new(&mut inner);
            project_context_menu(
                &mut document,
                &ShellSnapshot::default(),
                &SettingsSnapshot::new(1),
                Some(&state),
                &[],
                highlight,
            )
            .unwrap();
            let recorded = document.recorded;
            (
                recorded.attribute("context-start-add", "aria-selected") == Some("true"),
                recorded.attribute("context-start-properties", "aria-selected") == Some("true"),
            )
        };
        // Nothing is highlighted until an arrow key moves the highlight, matching Enter's no-op.
        assert_eq!(selected(None), (false, false));
        assert_eq!(selected(Some(0)), (true, false));
        assert_eq!(selected(Some(1)), (false, true));
    }

    #[test]
    fn favorite_context_icons_use_the_yellow_symbolic_foreground() {
        assert_eq!(
            TASK_MENU_HTML
                .matches("class=\"symbolic-icon favorite-icon\"")
                .count(),
            2
        );
        assert!(SHELL_CSS.contains(".favorite-icon { color:var(--sticky-bg); }"));
        assert!(SHELL_CSS.contains("--sticky-bg:#ffe56b"));
    }
}
