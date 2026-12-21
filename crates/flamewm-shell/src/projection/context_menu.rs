//! Context menu projection for the shell task-menu popup document.

use super::*;

use crate::taskbar::context_menu::TASK_OVERFLOW_MENU_ROWS;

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
        "context-task-pin",
        "context-task-unpin",
        "context-workspace-activate",
        "context-workspace-insert-after",
        "context-workspace-remove",
        "context-taskbar-settings",
        "context-taskbar-task-manager",
        "context-start-add",
        "context-start-remove",
        "context-start-properties",
    ] {
        document.visible(id, false)?;
    }
    for id in [
        "context-status-disable",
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
                        flamewm_ui_core::MenuEntry::Action { id, .. } => Some(id),
                        _ => None,
                    });
                for (row, mut id) in actions.enumerate() {
                    id.insert_str(0, "context-workspace-");
                    document.visible(&id, true)?;
                    mark_menu_row(document, &id, overflow_highlight == Some(row))?;
                }
            }
        }
        crate::ContextMenuKind::Taskbar => {
            for (row, menu_row) in crate::taskbar::context_menu::taskbar_menu()
                .iter()
                .enumerate()
            {
                id.clear();
                let _ = write!(id, "context-{}", menu_row.id);
                document.visible(&id, true)?;
                mark_menu_row(document, &id, overflow_highlight == Some(row))?;
            }
        }
        crate::ContextMenuKind::StatusIndicator { .. } => {
            for (row, menu_row) in crate::taskbar::context_menu::status_indicator_menu()
                .iter()
                .enumerate()
            {
                id.clear();
                let _ = write!(id, "context-{}", menu_row.id);
                document.visible(&id, true)?;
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
                id.clear();
                let _ = write!(id, "context-tray-{index}");
                let base = id.len();
                id.push_str("-label");
                document.text_ref(&id, &row.label)?;
                id.truncate(base);
                document.visible(&id, true)?;
                mark_menu_row(document, &id, overflow_highlight == Some(index))?;
            }
        }
        crate::ContextMenuKind::StartApp(app) => {
            // Row 0 is the favorite toggle for the current state (the hidden pair member is
            // cleared); row 1 is Properties. The keyboard highlight selects between them.
            let favorite = start_favorites.iter().any(|id| id == app.as_str());
            let (shown, hidden) = if favorite {
                ("context-start-remove", "context-start-add")
            } else {
                ("context-start-add", "context-start-remove")
            };
            document.visible(shown, true)?;
            document.visible(hidden, false)?;
            document.visible("context-start-properties", true)?;
            mark_menu_row(document, shown, overflow_highlight != Some(1))?;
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
    const TASK_MENU_HTML: &str = include_str!("../../../../ui/shell/task-menu.html");
    const SHELL_CSS: &str = include_str!("../../../../ui/shell/flamewm.css");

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
