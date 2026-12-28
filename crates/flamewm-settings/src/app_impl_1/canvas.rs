use super::*;
use crate::settings_jobs::JobFollow;
use flamewm_settings_core::SettingsJob;

impl<T: ControlTransport> SettingsApplication<T> {
    /// Clears the inline error and projects the authoritative snapshots. Called
    /// only after a request succeeded.
    /// Reloads this window's cursor owners when the resolved `cursorTheme` changed. A failed
    /// reload keeps the previous theme (rollback) and is retried at the next settings snapshot.
    pub(crate) fn sync_cursor_theme(&mut self) {
        let Ok(requested) = self.text_setting("cursorTheme") else {
            return;
        };
        // Resolution stats theme directories; once this exact request was dealt with, only a
        // change of `cursorTheme` can make it stale. A failed load clears the request so the
        // next settle retries it.
        if self.applied_cursor_request.as_deref() == Some(requested.as_str()) {
            return;
        }
        let search_path = std::env::var("XCURSOR_PATH").unwrap_or_default();
        let Some(theme) = flamewm_session_core::cursor_theme_reload(
            self.applied_cursor_theme.as_deref(),
            &requested,
            &search_path,
        ) else {
            // `None` means the applied theme already equals the resolved request; remember the
            // request so the next settle does not probe again.
            self.applied_cursor_request = Some(requested);
            return;
        };
        let errors = flamewm_ui_x11::apply_cursor_theme(&theme);
        if errors.is_empty() {
            self.applied_cursor_theme = Some(theme);
            self.applied_cursor_request = Some(requested);
        } else {
            self.applied_cursor_request = None;
        }
        for error in errors {
            eprintln!("settings: cursor theme reload failed: {error}");
        }
    }

    /// Keyboard path of the Displays canvas. Arrows nudge the selected output, Tab cycles
    /// outputs, Enter keeps a dirty layout through the WM transaction, and Escape discards it.
    /// Returns `false` when the key belongs to the focused control instead.
    pub(crate) fn display_canvas_key(
        &mut self,
        key: &str,
        focused: Option<&str>,
    ) -> Result<bool, String> {
        if focused.is_some_and(|action| !action.starts_with("settings.display.")) {
            return Ok(false);
        }
        let dirty = self
            .display_canvas
            .as_ref()
            .is_some_and(display_canvas::CanvasLayout::is_dirty);
        match key {
            "Left" | "Right" | "Up" | "Down" | "Tab" if self.output_count() >= 2 => {
                if self.display_canvas.is_none() {
                    // Built from the mirror the Displays signal keeps current. A commit carries the
                    // canvas generation and the worker refuses it if the topology has moved since.
                    let snapshot = self
                        .client
                        .displays()
                        .ok_or_else(|| "display state unavailable".to_owned())?;
                    let selected = self
                        .client
                        .ui()
                        .selected_output
                        .clone()
                        .ok_or_else(|| "select an active monitor first".to_owned())?;
                    self.display_canvas = Some(display_canvas::CanvasLayout::from_snapshot(
                        snapshot, &selected,
                    )?);
                }
                let canvas = self
                    .display_canvas
                    .as_mut()
                    .ok_or("display canvas missing")?;
                if key == "Tab" {
                    canvas.select_next();
                    let id = canvas.selected_id().clone();
                    self.client.select_output(&id);
                    return Ok(true);
                }
                let dir = match key {
                    "Left" => display_canvas::Dir::Left,
                    "Right" => display_canvas::Dir::Right,
                    "Up" => display_canvas::Dir::Up,
                    _ => display_canvas::Dir::Down,
                };
                canvas.nudge(dir)?;
                Ok(true)
            }
            // X11 names the Return key "Return" (ui-x11 key events); keypad Enter is "KP_Enter".
            "Return" | "KP_Enter" if dirty => {
                self.commit_display_canvas()?;
                Ok(true)
            }
            "Escape" if self.display_canvas.is_some() => {
                self.display_canvas = None;
                Ok(true)
            }
            // With no canvas edit left to discard, Escape declines the pending Keep/Revert change,
            // the same call as the Revert button.
            "Escape" if self.client.ui().pending_display_transaction.is_some() => {
                if let Some(transaction) = self.client.ui().pending_display_transaction {
                    self.resolve_display_prompt(transaction, false)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The canvas to draw or drag: the pending layout if any, else one built from the last WM
    /// snapshot without a round trip.
    pub(crate) fn canvas_source(&self) -> Option<display_canvas::CanvasLayout> {
        self.display_canvas.clone().or_else(|| {
            let snapshot = self.client.displays()?;
            let selected = self.client.ui().selected_output.as_ref()?;
            display_canvas::CanvasLayout::from_snapshot(snapshot, selected).ok()
        })
    }

    /// A canvas built from a fresh WM snapshot, for starting an edit.
    fn fresh_canvas(&mut self) -> Result<display_canvas::CanvasLayout, String> {
        // The mirror is kept current by the Displays signal; the commit's generation check guards
        // against a topology change since this canvas was built.
        let snapshot = self
            .client
            .displays()
            .ok_or_else(|| "display state unavailable".to_owned())?;
        let selected = self
            .client
            .ui()
            .selected_output
            .clone()
            .ok_or_else(|| "select an active monitor first".to_owned())?;
        display_canvas::CanvasLayout::from_snapshot(snapshot, &selected)
    }

    /// Press, move and release on canvas node `index`. Release commits a moved layout through
    /// the keep/revert transaction; a press without movement only selects the output.
    pub(crate) fn handle_canvas_pointer(
        &mut self,
        index: usize,
        event: &UiActionEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        match event.phase {
            UiActionPhase::Press => {
                let mut canvas = match self.display_canvas.take() {
                    Some(canvas) => canvas,
                    None => self.fresh_canvas()?,
                };
                if index >= canvas.outputs().len() {
                    self.display_canvas = Some(canvas);
                    return Ok(());
                }
                let start = canvas.outputs()[index].rect;
                canvas.select_index(index);
                let id = canvas.selected_id().clone();
                self.client.select_output(&id);
                self.display_canvas = Some(canvas);
                self.canvas_drag = Some(display_canvas::CanvasDrag {
                    index,
                    pointer: (event.x, event.y),
                    start: (start.x, start.y),
                    moved: false,
                    initial: self
                        .display_canvas
                        .as_ref()
                        .expect("canvas just set")
                        .clone(),
                });
                self.settle(document)
            }
            UiActionPhase::Motion => {
                let Some(drag) = self.canvas_drag.as_mut() else {
                    return Ok(());
                };
                if drag.index != index {
                    return Ok(());
                }
                let dx = event.x - drag.pointer.0;
                let dy = event.y - drag.pointer.1;
                if !drag.moved && dx.abs() + dy.abs() < 4.0 {
                    return Ok(());
                }
                drag.moved = true;
                let start = drag.start;
                let Some(canvas) = self.display_canvas.as_mut() else {
                    return Ok(());
                };
                canvas.clone_from(&drag.initial);
                let (lx, ly) = canvas.px_to_logical(dx, dy);
                let preview = canvas.drag_with_swap(index, (start.0 + lx, start.1 + ly));
                self.canvas_snap = preview.snapped_to;
                self.canvas_hint = Some(
                    if preview.swapped {
                        "Swapped monitor positions"
                    } else if !preview.legal {
                        "Blocked: overlaps a monitor or splits the group"
                    } else if preview.snapped_to.is_some() {
                        "Snapped to an edge"
                    } else {
                        "Free position"
                    }
                    .to_owned(),
                );
                // The drag changes only the canvas preview, its snap and its hint, and those are read
                // by `sync_display_canvas` alone. A full settle would re-walk every section per motion.
                self.error = None;
                self.sync_error(document);
                self.sync_display_canvas(document)
            }
            UiActionPhase::Release => {
                let drag = self.canvas_drag.take();
                self.canvas_snap = None;
                self.canvas_hint = None;
                if drag.is_some_and(|drag| drag.index == index && drag.moved)
                    && self
                        .display_canvas
                        .as_ref()
                        .is_some_and(display_canvas::CanvasLayout::is_dirty)
                {
                    self.commit_display_canvas()?;
                }
                self.settle(document)
            }
            UiActionPhase::Hover => Ok(()),
        }
    }

    /// Commits the canvas layout as one keep/revert arrangement, refusing stale positions.
    fn commit_display_canvas(&mut self) -> Result<(), String> {
        let canvas = self
            .display_canvas
            .clone()
            .ok_or_else(|| "no display layout to keep".to_owned())?;
        // The worker refreshes the topology and refuses a canvas built from another one. A refused
        // or queued commit drops the dragged preview; the stored layout re-projects.
        self.display_canvas = None;
        self.submit_job(
            SettingsJob::SetDisplayArrangement {
                placements: canvas.placements(),
                expected_generation: canvas.generation(),
                now_ms: monotonic_now_ms(),
            },
            JobFollow::Arrangement(
                canvas.arrangement(),
                crate::display_prompt::confirmation_deadline(),
            ),
        )
    }
}
