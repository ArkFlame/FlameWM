use super::*;

impl ShellRuntime {
    /// A removal from an old menu must never target a possibly different workspace.
    #[must_use]
    pub fn workspace_removal_is_stale(
        &self,
        action: &str,
        menu: Option<&ContextMenuState>,
    ) -> bool {
        if action.strip_prefix("workspace.menu.")
            != Some(crate::taskbar::context_menu::WORKSPACE_ROW_REMOVE)
        {
            return false;
        }
        let Some(menu) = menu else { return false };
        let ContextMenuKind::Workspace { index } = &menu.kind else {
            return false;
        };
        self.snapshot
            .workspaces
            .as_ref()
            .is_none_or(|snapshot| snapshot.revision != menu.revision || *index >= snapshot.count)
    }

    /// Maps a pager cell action (`workspace-{k}` / `workspace.{k}`) to the
    /// activation control for the workspace the live snapshot places in cell
    /// `k`. Cells are column-major and count-dependent, so an empty cell (or a
    /// missing snapshot) is a no-op instead of a nearby workspace.
    #[must_use]
    pub fn control_request_for_action(&self, action: &str) -> Option<ControlRequest> {
        let cell = crate::taskbar::workspaces::cell_from_action(action)?;
        let snapshot = self.snapshot.workspaces.as_ref()?;
        let index = crate::taskbar::workspaces::cell_index(cell, snapshot.count)?;
        crate::taskbar::workspaces::control_request_for_click(Some(snapshot), index)
    }

    /// Switch a file drag held over pager cell `cell` (1-based) requests, against the live
    /// snapshot. `None` when the cell is empty or already the active workspace.
    #[must_use]
    pub fn workspace_hover_request(&self, cell: usize) -> Option<ControlRequest> {
        crate::taskbar::workspaces::hover_request_for_cell(self.snapshot.workspaces.as_ref(), cell)
    }

    /// Map a stable context-menu row action (`task.menu.<row>` /
    /// `workspace.menu.<row>`) plus the open menu state to a typed control.
    /// Row identity is the row id, never the label. Pinned task entries
    /// resolve `unpin`; running entries resolve `activate`/`close`/`pin`.
    /// Workspace rows are revision-fenced against the
    /// open menu.
    #[must_use]
    pub fn context_menu_request_for_action(
        &self,
        action: &str,
        menu: Option<&ContextMenuState>,
    ) -> Option<ControlRequest> {
        let menu = menu?;
        match &menu.kind {
            ContextMenuKind::Task(id) => {
                // Resolve the entry against the current snapshot, not the revision the menu
                // opened at: any window opening or closing (qmmp's playlist or EQ window)
                // moves the panels revision, and a row must still act while its target lives.
                // `TaskEntryId` carries the window generation, so a recycled window never matches.
                let row = action.strip_prefix("task.menu.")?;
                let entry = self
                    .snapshot
                    .panels
                    .tasks
                    .iter()
                    .find(|entry| &entry.id == id)?;
                if entry.id.is_pinned() {
                    if row == crate::taskbar::context_menu::TASK_ROW_UNPIN {
                        return Some(ControlRequest::UnpinApp {
                            app: entry.app_id.clone(),
                            expected_revision: self.snapshot.panels.revision,
                        });
                    }
                    // A running pinned entry also offers Close and the move row; anything else is
                    // not a row here.
                    if row != crate::taskbar::context_menu::TASK_ROW_CLOSE
                        && row != crate::taskbar::context_menu::TASK_ROW_MOVE_OUTPUT
                    {
                        return None;
                    }
                }
                let window = match entry.kind {
                    flamewm_api::panels::TaskEntryKind::PinnedSlot { window } => window,
                    flamewm_api::panels::TaskEntryKind::Window { window } => Some(window),
                }?;
                if !self
                    .snapshot
                    .windows
                    .iter()
                    .any(|snapshot| snapshot.reference == window)
                {
                    return None;
                }
                match row {
                    crate::taskbar::context_menu::TASK_ROW_CLOSE => {
                        Some(ControlRequest::CloseWindow(window))
                    }
                    crate::taskbar::context_menu::TASK_ROW_PIN => Some(ControlRequest::PinApp {
                        app: entry.app_id.clone(),
                        expected_revision: self.snapshot.panels.revision,
                    }),
                    crate::taskbar::context_menu::TASK_ROW_MOVE_OUTPUT => {
                        let current = self
                            .snapshot
                            .windows
                            .iter()
                            .find(|snapshot| snapshot.reference == window)?;
                        flamewm_shell_core::menu_policy::next_output(
                            &self.snapshot.displays.outputs,
                            Some(&current.output),
                        )
                        .map(|output| ControlRequest::MoveWindowToOutput { window, output })
                    }
                    _ => None,
                }
            }
            ContextMenuKind::TaskOverflow { entries } => {
                // Same rule as the task rows: the window must still be live, the panels revision
                // may have moved since the menu opened.
                let index: usize = action.strip_prefix("task.overflow.")?.parse().ok()?;
                let window = entries.get(index)?.window?;
                self.snapshot
                    .windows
                    .iter()
                    .any(|snapshot| snapshot.reference == window)
                    .then_some(ControlRequest::ActivateWindow(window))
            }
            // The taskbar menu keeps the panels revision, not the workspace one, so its row is
            // built from the live workspace snapshot; the platform refuses a stale revision.
            ContextMenuKind::Taskbar => {
                if action != crate::taskbar::context_menu::TASKBAR_NEW_WORKSPACE_ACTION {
                    return None;
                }
                self.snapshot
                    .workspaces
                    .as_ref()
                    .and_then(crate::taskbar::context_menu::taskbar_new_workspace_action)
                    .map(crate::taskbar::context_menu::ContextAction::into_control_request)
            }
            ContextMenuKind::StatusIndicator { .. }
            | ContextMenuKind::StatusDisableConfirm { .. }
            | ContextMenuKind::StartApp(_)
            | ContextMenuKind::TrayItem { .. } => None,
            ContextMenuKind::Workspace { index } => {
                let row = action.strip_prefix("workspace.menu.")?;
                let snapshot = self.snapshot.workspaces.as_ref()?;
                if snapshot.revision != menu.revision {
                    return None;
                }
                crate::taskbar::context_menu::workspace_action(snapshot, *index, row)
                    .map(crate::taskbar::context_menu::ContextAction::into_control_request)
            }
        }
    }

    /// Typed `SystemAction` control for audio rows from a provider snapshot.
    /// The provider owns volumes/mutes; the shell only forwards the id-keyed
    /// action. Rejects out-of-range percents the same way the provider does.
    #[must_use]
    pub fn audio_system_action_for_row(
        &self,
        row_id: &str,
        percent: Option<u8>,
        muted: Option<bool>,
    ) -> Option<ControlRequest> {
        crate::taskbar::status::audio::system_action_for_row(
            &self.snapshot.system,
            row_id,
            percent,
            muted,
        )
    }

    /// Typed `SystemAction` control for network rows from a provider snapshot.
    /// Secrets travel via the `SecretAgent` snapshot only; this never carries
    /// a secret value.
    #[must_use]
    pub fn network_system_action_for_path(
        &self,
        path: &str,
        scan: bool,
        disconnect: bool,
    ) -> Option<ControlRequest> {
        crate::taskbar::status::network::system_action_for_path(
            &self.snapshot.system,
            path,
            scan,
            disconnect,
        )
    }
}
