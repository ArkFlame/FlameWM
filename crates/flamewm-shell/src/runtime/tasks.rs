use super::*;

impl ShellRuntime {
    /// Task slots of the shown panel output on the active workspace; empty when none is shown.
    pub(super) fn task_visual_states(&self) -> Vec<flamewm_shell_core::TaskVisualState> {
        let Some(output) = self.shown_panel_output() else {
            return Vec::new();
        };
        self.task_states_on(output)
    }

    /// Task slots of one output on the active workspace.
    pub(super) fn task_states_on(
        &self,
        output: &flamewm_api::OutputId,
    ) -> Vec<flamewm_shell_core::TaskVisualState> {
        flamewm_shell_core::task_visual_states_on_output_and_workspace(
            &self.snapshot.panels,
            &self.snapshot.windows,
            &self.snapshot.applications,
            crate::settings_projection::task_listing_output(Some(output)),
            self.snapshot
                .workspaces
                .as_ref()
                .map(|workspaces| workspaces.active_index),
        )
    }

    #[must_use]
    pub fn task_slot_count(&self) -> usize {
        let Some(output) = self.shown_panel_output() else {
            return 0;
        };
        flamewm_shell_core::task_slot_count_on_output_and_workspace(
            &self.snapshot.panels,
            &self.snapshot.windows,
            crate::settings_projection::task_listing_output(Some(output)),
            self.snapshot
                .workspaces
                .as_ref()
                .map(|workspaces| workspaces.active_index),
        )
    }

    /// `from`/`to` are task-slot indices on the shown output; the request carries the
    /// full task-list index of the entry now occupying `to`.
    #[must_use]
    pub fn task_reorder_request(&self, from: usize, to: usize) -> Option<ControlRequest> {
        self.shown_panel_output()?;
        let states = self.task_visual_states();
        let entry_id = states.get(from)?.id.clone();
        let target = &states.get(to)?.id;
        let index = self
            .snapshot
            .panels
            .tasks
            .iter()
            .position(|entry| &entry.id == target)?;
        Some(ControlRequest::ReorderTask {
            entry_id,
            index,
            expected_revision: self.snapshot.panels.revision,
        })
    }

    /// Reorder from a press-captured task identity, rejecting a stale drag
    /// and resolving the destination slot against the current output list.
    #[must_use]
    pub fn task_reorder_request_for_target(
        &self,
        source: &TaskSlotTarget,
        to_slot: usize,
    ) -> Option<ControlRequest> {
        self.current_task_for_target(source)?;
        let states = self.task_states_on(&source.output);
        let destination = &states.get(to_slot)?.id;
        let index = self
            .snapshot
            .panels
            .tasks
            .iter()
            .position(|entry| &entry.id == destination)?;
        Some(ControlRequest::ReorderTask {
            entry_id: source.id.clone(),
            index,
            expected_revision: self.snapshot.panels.revision,
        })
    }

    /// Moves the window of a press-captured task onto the workspace whose pager cell `action`
    /// names. The active workspace, an empty cell, a stale target and a target without a live
    /// window yield no request.
    #[must_use]
    pub fn task_workspace_drop_request(
        &self,
        source: &TaskSlotTarget,
        action: &str,
    ) -> Option<ControlRequest> {
        let window = source.window?;
        self.current_task_for_target(source)?;
        let snapshot = self.snapshot.workspaces.as_ref()?;
        let cell = crate::taskbar::workspaces::cell_from_action(action)?;
        let index = crate::taskbar::workspaces::cell_index(cell, snapshot.count)?;
        (index != snapshot.active_index).then_some(ControlRequest::MoveWindowToWorkspace {
            window,
            index,
            expected_revision: snapshot.revision,
        })
    }

    /// Output of the panel whose task slots are shown; `None` on a single-panel desktop.
    pub(super) fn shown_panel_output(&self) -> Option<&flamewm_api::OutputId> {
        self.selected_panel_output.as_ref().filter(|selected| {
            self.snapshot
                .panels
                .panels
                .iter()
                .any(|panel| &panel.output == *selected)
        })
    }

    #[must_use]
    pub fn task_click_requests_for_slot(&self, slot: usize) -> Option<Vec<ControlRequest>> {
        let target = self.task_target_for_slot(slot)?;
        self.task_click_requests_for_target(&target)
    }

    /// Capture the task identity at input press time, including its owning
    /// output and exact window generation.
    #[must_use]
    pub fn task_target_for_slot(&self, slot: usize) -> Option<TaskSlotTarget> {
        let output = self.shown_panel_output()?.clone();
        self.task_target_for_slot_on_output(slot, &output)
    }

    /// Capture a task target using the output resolved from the event's
    /// source surface. Pointer routing must not infer an output from ambient
    /// selection or fall back to the first panel.
    #[must_use]
    pub fn task_target_for_slot_on_output(
        &self,
        slot: usize,
        output: &flamewm_api::OutputId,
    ) -> Option<TaskSlotTarget> {
        if !self
            .snapshot
            .panels
            .panels
            .iter()
            .any(|panel| &panel.output == output)
        {
            return None;
        }
        let states = self.task_states_on(output);
        let state = states.get(slot)?;
        Some(TaskSlotTarget {
            id: state.id.clone(),
            app_id: state.app_id.clone(),
            window: state.window,
            output: output.clone(),
        })
    }

    /// Hover text of task button `slot` on `output`: the text the panel projection writes as the
    /// slot's `title`, built from the same slot mapping clicks use, so the tooltip card and the
    /// title cannot disagree. `None` when the slot is empty.
    #[must_use]
    /// The window behind task button `slot`, if it has one.
    pub(crate) fn task_window_for_slot_on_output(
        &self,
        slot: usize,
        output: &flamewm_api::OutputId,
    ) -> Option<flamewm_api::WindowRef> {
        self.task_states_on(output).get(slot)?.window
    }

    #[must_use]
    pub fn task_tooltip_for_slot_on_output(
        &self,
        slot: usize,
        output: &flamewm_api::OutputId,
    ) -> Option<String> {
        let states = self.task_states_on(output);
        let state = states.get(slot)?;
        let applications = crate::projection::app_name_index(&self.snapshot);
        let label = crate::projection::task_label_from_index(&applications, state);
        let window_title = state.window.and_then(|window| {
            self.snapshot
                .windows
                .iter()
                .find(|candidate| candidate.reference == window)
                .map(|candidate| candidate.title.as_str())
        });
        Some(crate::taskbar::hover_preview::task_tooltip(
            window_title,
            label,
        ))
    }

    /// Resolve a press-captured target only while the same task identity and
    /// window generation still occupy that output. A refreshed slot cannot
    /// redirect a delayed release to another application.
    #[must_use]
    pub fn task_click_requests_for_target(
        &self,
        target: &TaskSlotTarget,
    ) -> Option<Vec<ControlRequest>> {
        self.current_task_for_target(target)?;
        let entry = self
            .snapshot
            .panels
            .tasks
            .iter()
            .find(|entry| entry.id == target.id)?;
        // A pinned launcher whose live window belongs to another workspace
        // must not activate that hidden window when clicked here.
        if target.window.is_none() {
            return Some(vec![ControlRequest::LaunchApplication {
                app: target.app_id.clone(),
                options: ApplicationLaunchOptions::default(),
            }]);
        }
        Some(
            match flamewm_shell_core::task_click_action(entry, &self.snapshot.windows) {
                flamewm_shell_core::TaskClickAction::Launch(app) => {
                    vec![ControlRequest::LaunchApplication {
                        app,
                        options: ApplicationLaunchOptions::default(),
                    }]
                }
                // Restore maps the frame and focuses it, and bumps the window generation: a second
                // ActivateWindow carrying the pre-restore reference would fail with StaleRevision.
                flamewm_shell_core::TaskClickAction::RestoreAndActivate(window) => {
                    flamewm_debug::emit(
                        flamewm_debug::DebugEventId("restore.trace.shell.send"),
                        std::time::Duration::ZERO,
                        || {
                            let ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_millis());
                            format!("t_ms={ms} window={window:?} request=RestoreWindow")
                        },
                    );
                    vec![ControlRequest::RestoreWindow(window)]
                }
                flamewm_shell_core::TaskClickAction::Minimize(window) => {
                    vec![ControlRequest::MinimizeWindow(window)]
                }
                flamewm_shell_core::TaskClickAction::Activate(window) => {
                    vec![ControlRequest::ActivateWindow(window)]
                }
            },
        )
    }

    /// Middle-click requests for a press-captured task target, under the `taskbarMiddleClickAction`
    /// setting. A stale target (the task left the output) yields nothing, as with the primary click.
    #[must_use]
    pub fn task_middle_click_requests_for_target(
        &self,
        target: &TaskSlotTarget,
    ) -> Option<Vec<ControlRequest>> {
        self.current_task_for_target(target)?;
        let minimized = target.window.is_some_and(|window| {
            self.snapshot.windows.iter().any(|item| {
                item.reference == window
                    && item.state == flamewm_api::window::WindowState::Minimized
            })
        });
        Some(crate::taskbar::tasks::middle_click::middle_click_requests(
            crate::settings_projection::middle_click_action(),
            &target.app_id,
            target.window,
            minimized,
        ))
    }

    /// Requests for a file drag held over one task slot: the activation a click on that entry
    /// sends (a running entry activates or restores its most recent window, groups cycle), minus
    /// any launch. A pinned entry without a live window yields nothing.
    #[must_use]
    pub fn task_hover_activation_requests(
        &self,
        slot: usize,
        output: &flamewm_api::OutputId,
    ) -> Option<Vec<ControlRequest>> {
        let target = self.task_target_for_slot_on_output(slot, output)?;
        target.window?;
        let requests = self.task_click_requests_for_target(&target)?;
        Some(without_launches(requests))
    }

    pub(super) fn current_task_for_target(
        &self,
        target: &TaskSlotTarget,
    ) -> Option<&flamewm_api::panels::TaskEntry> {
        if !self
            .snapshot
            .panels
            .panels
            .iter()
            .any(|panel| panel.output == target.output)
        {
            return None;
        }
        let states = self.task_states_on(&target.output);
        let state = states.iter().find(|state| state.id == target.id)?;
        if state.app_id != target.app_id || state.window != target.window {
            return None;
        }
        self.snapshot
            .panels
            .tasks
            .iter()
            .find(|entry| entry.id == target.id)
    }
}

/// Hover activation never starts an application: launch requests are dropped.
pub(crate) fn without_launches(requests: Vec<ControlRequest>) -> Vec<ControlRequest> {
    requests
        .into_iter()
        .filter(|request| !matches!(request, ControlRequest::LaunchApplication { .. }))
        .collect()
}

#[cfg(test)]
mod hover_activation_tests {
    use super::*;

    #[test]
    fn hover_activation_keeps_activation_and_restore_but_never_launches() {
        let requests = vec![
            ControlRequest::LaunchApplication {
                app: flamewm_api::DesktopAppId::new("org.example.pinned"),
                options: ApplicationLaunchOptions::default(),
            },
            ControlRequest::ActivateWindow(flamewm_api::WindowRef::new(7, 1)),
            ControlRequest::RestoreWindow(flamewm_api::WindowRef::new(7, 1)),
        ];
        let kept = without_launches(requests);
        assert_eq!(kept.len(), 2);
        assert!(kept
            .iter()
            .all(|request| !matches!(request, ControlRequest::LaunchApplication { .. })));
    }
}
