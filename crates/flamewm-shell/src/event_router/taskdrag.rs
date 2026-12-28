use super::*;

/// A finished desktop-shortcut copy: `(app id, destination or error)`.
pub(crate) type ShortcutResult = (String, Result<PathBuf, String>);

/// Pure rule: the stderr line for a failed shortcut copy, `None` when the copy succeeded.
#[must_use]
pub(crate) fn shortcut_failure_line(
    app_id: &str,
    result: &Result<PathBuf, String>,
) -> Option<String> {
    result
        .as_ref()
        .err()
        .map(|error| format!("flamewm-shell: create desktop shortcut for {app_id}: {error}"))
}

/// Runs the copy on a short-lived worker and sends its outcome to the shell. Unlike
/// `spawn_app_shortcut` the worker does not log: the shell tick reports each result once.
pub(super) fn spawn_shortcut_reporting(
    app_id: flamewm_api::DesktopAppId,
    results: std::sync::mpsc::Sender<ShortcutResult>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("flamewm-desktop-shortcut".to_owned())
        .spawn(move || {
            let result = create_app_shortcut(&app_id);
            // A closed receiver means the shell is shutting down; the copy has already finished.
            let _ = results.send((app_id.as_str().to_owned(), result));
        })
        .map(|_handle| ())
}

impl ShellLoop {
    /// Reports finished shortcut copies on the shell tick; each failure is logged once.
    pub(crate) fn drain_shortcut_results(&mut self) {
        while let Ok((app_id, result)) = self.shortcut_results.1.try_recv() {
            if let Some(line) = shortcut_failure_line(&app_id, &result) {
                flamewm_api::diag_eprintln!("{line}");
            }
        }
    }

    /// Task-slot drag gesture. Returns true when the event is consumed; a
    /// short press returns false so the normal release click still runs.
    pub(super) fn route_task_drag(
        &mut self,
        event: &SurfaceEvent,
        runtime: &mut SurfaceRuntime,
        event_output: &flamewm_api::OutputId,
    ) -> bool {
        use flamewm_shell::taskbar::tasks::drag::{along_strip, TaskDrag, TaskDragRelease};
        let action = event.action.action.as_str();
        if self.task_drag.is_some()
            && action == "keyboard.input"
            && event.action.text.as_deref() == Some("\u{1b}")
        {
            self.cancel_task_drag(runtime);
            return true;
        }
        if self.task_drag.is_some()
            && !task_drag_stays_on_origin(
                self.task_press_target.as_ref().map(|(_, target)| target),
                event_output,
            )
        {
            self.cancel_task_drag(runtime);
            return true;
        }
        match event.action.phase {
            ActionPhase::Press => {
                // Only the press arm reads the slot; parsing the action on every
                // motion/release/hover would repeat that work for nothing.
                let slot = slot_of(action, "task.slot.");
                let primary = matches!(
                    PointerButton::from_raw_x(event.action.button),
                    PointerButton::Primary
                );
                // A new gesture never inherits the previous drag's cached slot count,
                // nor a marker the previous drag left shown (no release/cancel ran).
                if let Some((panel, _, vertical)) = self.task_insert_marker {
                    self.set_task_insert_marker_on_panel(runtime, panel, None, vertical);
                }
                self.task_drag_slot_count = None;
                self.task_drag = slot
                    .filter(|slot| {
                        primary
                            && task_drag_can_start(
                                self.task_press_target.as_ref(),
                                *slot,
                                event_output,
                            )
                    })
                    .map(|slot| {
                        let vertical = self.task_strip_is_vertical(event_output);
                        TaskDrag::press_on_axis(
                            slot,
                            along_strip(vertical, event.action.x, event.action.y),
                            vertical,
                        )
                    });
                false
            }
            ActionPhase::Motion => {
                // Every pointer motion lands here; the slot count (a full visual-state build)
                // is resolved once per drag and reused by every later motion.
                let (vertical, delta, dragging) = match self.task_drag.as_mut() {
                    Some(drag) => {
                        let vertical = drag.is_vertical();
                        let pos = along_strip(vertical, event.action.x, event.action.y);
                        let delta = pos - drag.origin();
                        (vertical, delta, drag.motion_delta(delta))
                    }
                    None => return false,
                };
                if dragging {
                    let count = if let Some(count) = self.task_drag_slot_count {
                        count
                    } else {
                        let count = self.shell.task_slot_count();
                        self.task_drag_slot_count = Some(count);
                        count
                    };
                    let target = self
                        .task_drag
                        .as_ref()
                        .map_or(0, |drag| drag.target_delta(delta, count));
                    // Same-index motion is the common case: the marker for this
                    // target is already shown, so skip even the panel lookup in
                    // `set_task_insert_marker`. The output cannot have changed
                    // mid-drag (the origin check above cancels the drag first),
                    // so the stored marker's panel is this drag's panel.
                    let marker_shown = self.task_insert_marker.as_ref().is_some_and(
                        |(_, shown, shown_vertical)| {
                            *shown == Some(target) && *shown_vertical == vertical
                        },
                    );
                    if !marker_shown {
                        // Reuse the panel the marker was last written on. A shown
                        // index can only come from this drag: press, release and
                        // cancel always reset the index to `None`. The drag is pinned to
                        // its origin output by the check above, so no output
                        // re-resolution is needed. If that panel was retired in
                        // between, the document write fails, clears the marker,
                        // and the next motion resolves the current panel again.
                        match self.task_insert_marker {
                            Some((panel, Some(_), _)) => self.set_task_insert_marker_on_panel(
                                runtime,
                                panel,
                                Some(target),
                                vertical,
                            ),
                            _ => self.set_task_insert_marker(
                                runtime,
                                event_output,
                                Some(target),
                                vertical,
                            ),
                        }
                    }
                }
                true
            }
            ActionPhase::Release => {
                let Some(drag) = self.task_drag.take() else {
                    return false;
                };
                // The motion-time count may predate a task add/remove mid-drag; drop it.
                self.task_drag_slot_count = None;
                // Clear on the panel the marker was shown on: the release may be
                // over another output or that panel may already be gone, in which
                // case resolving by `event_output` would leave the node shown.
                match self.task_insert_marker {
                    Some((panel, _, _)) => {
                        self.set_task_insert_marker_on_panel(
                            runtime,
                            panel,
                            None,
                            drag.is_vertical(),
                        );
                    }
                    None => {
                        self.set_task_insert_marker(
                            runtime,
                            event_output,
                            None,
                            drag.is_vertical(),
                        );
                    }
                }
                // A drag released over a pager cell moves its window to that workspace instead of
                // reordering the strip.
                let pager_drop = if drag.is_dragging() && event.action.inside {
                    self.task_press_target.as_ref().and_then(|(_, target)| {
                        self.shell.task_workspace_drop_request(target, action)
                    })
                } else {
                    None
                };
                if let Some(request) = pager_drop {
                    self.task_press_target = None;
                    self.submit(request);
                    return true;
                }
                // A short press releases as a click before the count is read, so only a real
                // drag reads it, fresh: a stale count would clamp the drop to a moved slot.
                let count = if drag.is_dragging() {
                    self.shell.task_slot_count()
                } else {
                    0
                };
                match drag.release_on_strip(event.action.x, event.action.y, count) {
                    TaskDragRelease::Click => false,
                    TaskDragRelease::Noop => {
                        self.task_press_target = None;
                        true
                    }
                    TaskDragRelease::Reorder { to, .. } => {
                        let target = self.task_press_target.take().map(|(_, target)| target);
                        if let Some(request) = target
                            .as_ref()
                            .and_then(|target| self.reorder_task_target(target, to))
                        {
                            self.submit(request);
                        }
                        true
                    }
                }
            }
            ActionPhase::Hover => false,
        }
    }

    pub(super) fn route_start_app_drag(
        &mut self,
        event: &SurfaceEvent,
        runtime: &mut SurfaceRuntime,
    ) -> Result<bool, UiBackendError> {
        let action = event.action.action.as_str();
        match event.action.phase {
            ActionPhase::Press => {
                let primary = matches!(
                    PointerButton::from_raw_x(event.action.button),
                    PointerButton::Primary
                );
                self.start_drag = slot_of(action, "start.app.")
                    .filter(|_| primary && self.start_open)
                    .and_then(|slot| {
                        crate::entry::projection::start_application_for_slot(
                            &self.start_model,
                            self.start_category,
                            &self.start_query,
                            self.start_index_for_slot(slot),
                        )
                    })
                    .map(|app_id| StartAppDrag::press(app_id, event.action.x, event.action.y));
                Ok(false)
            }
            ActionPhase::Motion => {
                let Some(drag) = self.start_drag.as_mut() else {
                    return Ok(false);
                };
                Ok(drag.motion(event.action.x, event.action.y))
            }
            ActionPhase::Release => {
                let Some(drag) = self.start_drag.take() else {
                    return Ok(false);
                };
                if !drag.dragging {
                    return Ok(false);
                }
                if let Some(point) = root_pointer_for_surface(runtime, event) {
                    let surface_rect = runtime.surface_device_rect(event.surface).ok();
                    let outside_start = surface_rect.is_none_or(|rect| {
                        !flamewm_api::Rect::new(
                            rect.x.round() as i32,
                            rect.y.round() as i32,
                            rect.width.round() as i32,
                            rect.height.round() as i32,
                        )
                        .contains(point)
                    });
                    if outside_start && self.is_desktop_drop_target(point) {
                        // Off the event loop: catalog discovery and the copy touch the filesystem.
                        // The outcome returns on `shortcut_results` and is reported by the next tick.
                        if let Err(error) = spawn_shortcut_reporting(
                            drag.app_id.clone(),
                            self.shortcut_results.0.clone(),
                        ) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: create desktop shortcut for {}: {error}",
                                drag.app_id.as_str()
                            );
                        }
                    }
                }
                self.close_transients(runtime)?;
                Ok(true)
            }
            ActionPhase::Hover => Ok(false),
        }
    }

    pub(super) fn is_desktop_drop_target(&self, point: flamewm_api::Point) -> bool {
        let snapshot = self.shell.snapshot();
        if !snapshot
            .displays
            .outputs
            .iter()
            .any(|output| output.connected && output.geometry.contains(point))
            // The pointer and the output are both device pixels; so is the panel snapshot rect.
            || snapshot
                .panels
                .panels
                .iter()
                .any(|panel| panel.visible && panel.geometry.contains(point))
        {
            return false;
        }
        let active_workspace = snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index);
        !snapshot.windows.iter().any(|window| {
            window.is_visible()
                && (window.sticky
                    || active_workspace.is_none_or(|active| {
                        usize::try_from(window.workspace.index).ok() == Some(active)
                    }))
                && window.outer_geometry.contains(point)
        })
    }

    /// Show the 2 px accent insertion marker before slot `target`, or hide it
    /// (`None`). Only the marker node is written, so the panel repaints once.
    pub(super) fn set_task_insert_marker(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: &flamewm_api::OutputId,
        target: Option<usize>,
        vertical: bool,
    ) {
        if let Some(panel) = self.surfaces.panel_for_output(output) {
            self.set_task_insert_marker_on_panel(runtime, panel, target, vertical);
        } else {
            // No panel to project onto: forget the shown marker so the next
            // motion retries instead of trusting a marker never written here.
            self.task_insert_marker = None;
        }
    }

    /// True when the taskbar on `output` runs down a Left/Right edge.
    pub(super) fn task_strip_is_vertical(&self, output: &flamewm_api::OutputId) -> bool {
        self.shell
            .snapshot()
            .panels
            .panels
            .iter()
            .any(|panel| &panel.output == output && !panel.edge.is_horizontal())
    }

    pub(super) fn cancel_task_drag(&mut self, runtime: &mut SurfaceRuntime) {
        // Prefer the panel the marker was actually shown on: the press target
        // may already be gone (window closed mid-drag) or the output changed,
        // and resolving only through it would leave the marker node shown.
        let panel = self
            .task_insert_marker
            .map(|(panel, _, _)| panel)
            .or_else(|| {
                self.task_press_target
                    .as_ref()
                    .and_then(|(_, target)| task_drag_cleanup_output(Some(target)))
                    .and_then(|output| self.surfaces.panel_for_output(output))
            });
        self.task_drag = None;
        self.task_drag_slot_count = None;
        self.task_press_target = None;
        if let Some(panel) = panel {
            self.set_task_insert_marker_on_panel(runtime, panel, None, false);
        }
    }

    pub(super) fn set_task_insert_marker_on_panel(
        &mut self,
        runtime: &mut SurfaceRuntime,
        panel: flamewm_ui_x11::SurfaceHandle,
        target: Option<usize>,
        vertical: bool,
    ) {
        use flamewm_shell::taskbar::tasks::drag::insertion_marker_left;
        // Pointer motion repeats the same insertion index many times per drag; the
        // document write below is only needed when the marker actually moves.
        let marker = (panel, target, vertical);
        if self.task_insert_marker == Some(marker) {
            return;
        }
        let result = runtime.with_document(panel, |document| match target {
            Some(index) if vertical => {
                document.position("task-slot-insert", 6.0, insertion_marker_left(index))?;
                document.size("task-slot-insert", 32.0, 2.0)
            }
            Some(index) => {
                document.position("task-slot-insert", insertion_marker_left(index), 6.0)?;
                document.size("task-slot-insert", 2.0, 32.0)
            }
            None => document.size("task-slot-insert", 0.0, 0.0),
        });
        match result {
            Ok(()) => self.task_insert_marker = Some(marker),
            Err(error) => {
                // The document may be partly written; forget the shown marker
                // so the next motion retries the write instead of trusting it.
                self.task_insert_marker = None;
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: task insertion marker projection failed: {error:?}"
                );
            }
        }
    }
}
