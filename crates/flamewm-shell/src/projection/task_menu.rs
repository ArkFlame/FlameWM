//! Task menu rows: the task actions shown for one taskbar task entry.

use super::*;

/// Shows the task-menu action rows that apply to the task `id`; row `highlight` is the keyboard row,
/// `None` until a navigation key moves it.
pub(super) fn project_task_rows(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    id: &flamewm_api::TaskEntryId,
    highlight: Option<usize>,
) -> Result<(), String> {
    let actions = crate::taskbar::context_menu::task_menu_for_entry(
        &snapshot.panels,
        &snapshot.windows,
        &snapshot.displays.outputs,
        id,
    )
    .into_iter()
    .filter_map(|entry| match entry {
        flamewm_ui_core::MenuEntry::Action { id, .. } => Some(id),
        _ => None,
    });
    for (index, mut row) in actions.enumerate() {
        // The entry's own id String is reused for the element id: no second allocation per row.
        row.insert_str(0, "context-task-");
        document.visible(&row, true)?;
        super::context_menu::mark_menu_row(document, &row, highlight == Some(index))?;
    }
    Ok(())
}

#[cfg(test)]
mod root_tests;
