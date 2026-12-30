//! Dock hover previews: open, hide, timed transitions and preview events.

use super::*;

impl ShellLoop {
    /// Hides the hover window preview popup without changing the hover state machine.
    fn hide_dock_preview(&mut self, runtime: &mut SurfaceRuntime) {
        if let Some(preview) = self.dock_preview {
            let _ = runtime.ungrab_pointer(preview);
            let _ = runtime.hide(preview);
        }
        self.dock_preview_entry = None;
        self.dock_preview_windows.clear();
    }

    /// Escape, click-away, or a rebuild: close the popup and forget every pending transition.
    pub(crate) fn dismiss_dock_preview(&mut self, runtime: &mut SurfaceRuntime) {
        self.dock_stage.preview_hover.dismiss();
        self.hide_dock_preview(runtime);
        self.sync_dock_label(runtime);
    }

    /// True when the dock entry at `index` has at least one listed window for a preview popup.
    pub(super) fn dock_entry_has_preview(&self, index: usize) -> bool {
        let Some(entry) = self.dock_entries.get(index) else {
            return false;
        };
        if entry.app_id == TRASH_SLOT_ID || entry.app_id == OVERFLOW_SLOT_ID {
            return false;
        }
        let snapshot = self.shell.snapshot();
        has_windows_for_app(&entry.app_id, &snapshot.windows)
    }

    /// Applies the state machine's open/close result to the preview surface.
    pub(super) fn sync_dock_preview_transition(
        &mut self,
        runtime: &mut SurfaceRuntime,
        now: Instant,
    ) {
        let visible = self.dock_stage.preview_hover.poll(now);
        if visible == self.dock_preview_entry {
            return;
        }
        if let Some(index) = visible {
            if !self.open_dock_preview(runtime, index) {
                self.dock_stage.preview_hover.dismiss();
                self.hide_dock_preview(runtime);
            }
        } else {
            self.hide_dock_preview(runtime);
        }
        self.sync_dock_label(runtime);
    }

    /// Steps the hover preview state machine on the shell tick. Only a pending open or close
    /// deadline wakes the loop, so an idle dock costs nothing.
    pub(crate) fn tick_dock_preview(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        let hidden = self
            .dock_stage
            .autohide
            .as_ref()
            .is_some_and(AutoHide::is_hidden);
        let mapped = self.dock_stage.mapped.is_some_and(|(dock, _)| dock);
        if hidden || !mapped || self.dock_surface.is_none() {
            self.dock_stage.label_delay.change_slot(None, now);
            if self.dock_preview_entry.is_some()
                || self.dock_stage.preview_hover.visible().is_some()
                || self.dock_stage.preview_hover.deadline().is_some()
            {
                self.dismiss_dock_preview(runtime);
            }
            return;
        }
        self.sync_dock_preview_transition(runtime, now);
        if self.dock_stage.label_delay.poll(now) {
            self.sync_dock_label(runtime);
        }
    }

    /// Opens or updates the preview popup for dock slot `index`, showing one card per window.
    /// Returns false when there is no window or the surface/edit fails, so the caller can reset.
    fn open_dock_preview(&mut self, runtime: &mut SurfaceRuntime, index: usize) -> bool {
        let Some((frame, placed, ..)) = self.dock_last.as_ref() else {
            return false;
        };
        let Some(entry) = self.dock_entries.get(index).cloned() else {
            return false;
        };
        if entry.app_id == TRASH_SLOT_ID || entry.app_id == OVERFLOW_SLOT_ID {
            return false;
        }
        let frame = frame.clone();
        let placed = *placed;
        let snapshot = self.shell.snapshot();
        let windows = windows_for_app(&entry.app_id, &snapshot.windows);
        if windows.is_empty() {
            return false;
        }
        let card_windows = &windows[..windows.len().min(MAX_PREVIEW_CARDS)];
        let refs: Vec<flamewm_api::WindowRef> =
            card_windows.iter().map(|window| window.reference).collect();
        let (app_name, icon_name) = snapshot
            .applications
            .iter()
            .find(|app| app.id.as_str() == entry.app_id.as_str())
            .map(|app| (app.name.clone(), app.icon_name.clone()))
            .or_else(|| {
                self.dock_stage
                    .catalog_source
                    .as_deref()
                    .and_then(|catalog| {
                        catalog
                            .entries()
                            .iter()
                            .find(|candidate| candidate.application.id.as_str() == entry.app_id)
                            .map(|candidate| {
                                (
                                    candidate.application.name.clone(),
                                    candidate.application.icon_name.clone(),
                                )
                            })
                    })
            })
            .unwrap_or_else(|| (entry.app_id.clone(), String::new()));
        let cards: Vec<(String, String)> = card_windows
            .iter()
            .map(|window| {
                let title = if window.title.trim().is_empty() {
                    app_name.clone()
                } else {
                    window.title.clone()
                };
                let state = if window.state == flamewm_api::window::WindowState::Minimized {
                    "Minimized".to_owned()
                } else if window.focused {
                    "Focused".to_owned()
                } else {
                    String::new()
                };
                (title, state)
            })
            .collect();
        let scale = placed.2 as f32 / frame.width.max(1.0);
        let (x, y, w, h) = dock::preview_popup_rect(&frame, placed, index, cards.len(), scale);
        // Clamp to the output the dock itself sits on (its centre), not the first panel's output.
        let dock_centre = flamewm_api::Point::new(
            placed.0 + placed.2 as i32 / 2,
            placed.1 + placed.3 as i32 / 2,
        );
        let output_bounds = snapshot
            .displays
            .outputs
            .iter()
            .map(|output| flamewm_shell::runtime::logical_rect_to_native(output.geometry))
            .find(|bounds| bounds.contains(dock_centre));
        let wanted = flamewm_api::Rect::new(x, y, w as i32, h as i32);
        let clamped = output_bounds.map_or(wanted, |bounds| wanted.clamp_inside(bounds));
        let geometry = (
            clamped.x,
            clamped.y,
            clamped.width as u32,
            clamped.height as u32,
        );
        let preview = match self.dock_preview {
            Some(preview) => {
                let logical = flamewm_shell::runtime::x_rect_to_logical(geometry);
                let _ = runtime.move_resize(preview, logical.0, logical.1, logical.2, logical.3);
                preview
            }
            None => match flamewm_shell::runtime::create_dock_preview_surface(runtime, geometry) {
                Ok(preview) => {
                    self.dock_preview = Some(preview);
                    preview
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: dock preview create failed: {error}"
                    );
                    return false;
                }
            },
        };
        // The popup rect above is sized at the dock's scale (output scale, or less when the dock
        // shrank to fit), so the document must be laid out at that scale too.
        if let Err(error) = runtime.apply_output_scale(preview, scale) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock preview scale failed (nonfatal): {error:?}"
            );
        }
        let settings = self.settings_cache.as_ref();
        if let Some(settings) = settings {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(preview, Some(percents)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: dock preview backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        let icon_px = (PREVIEW_ICON_CSS * scale).round().max(1.0) as u32;
        let icon_loader = &mut self.icon_loader;
        let outcome = runtime.with_document(preview, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document,
                    settings,
                    "dock-preview",
                )?;
            }
            for n in 0..MAX_PREVIEW_CARDS {
                let card = format!("dock-preview-card-{}", n + 1);
                match cards.get(n) {
                    Some((title, state_label)) => {
                        document.visible(&card, true)?;
                        document.text_ref(&format!("{card}-title"), title)?;
                        let state_id = format!("{card}-state");
                        if state_label.is_empty() {
                            document.visible(&state_id, false)?;
                        } else {
                            document.text_ref(&state_id, state_label)?;
                            document.visible(&state_id, true)?;
                        }
                        let Ok(slot) = u8::try_from(n) else {
                            continue;
                        };
                        let target = IconTarget::DockPreview(slot);
                        let icon_id = async_projection::icon_node_id_for_target(target);
                        let mut loader = icon_loader.as_mut();
                        async_projection::schedule_visible(
                            document,
                            &icon_id,
                            &mut loader,
                            target,
                            &icon_name,
                            icon_px,
                            icon_px,
                        )?;
                    }
                    None => document.visible(&card, false)?,
                }
            }
            Ok::<(), String>(())
        });
        if let Err(error) = outcome {
            flamewm_api::diag_eprintln!("flamewm-shell: dock preview projection failed: {error:?}");
            return false;
        }
        let _ = runtime.show(preview);
        let _ = runtime.redraw(preview);
        if let Err(error) = runtime.grab_pointer(preview) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock preview pointer grab refused: {error:?}"
            );
        }
        self.dock_preview_entry = Some(index);
        self.dock_preview_windows = refs;
        true
    }

    /// Hover, Escape, click-away, card activation and per-card close on the preview popup.
    pub(crate) fn route_dock_preview_event(
        &mut self,
        runtime: &mut SurfaceRuntime,
        event: &SurfaceEvent,
    ) -> Result<(), UiBackendError> {
        let now = Instant::now();
        if is_escape_key(&event.action.action, event.action.text.as_deref())
            || (event.action.phase == ActionPhase::Release
                && !event.action.inside
                && event.action.action == "surface.outside.release")
        {
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        if event.action.phase == ActionPhase::Hover {
            self.dock_stage
                .preview_hover
                .hover_popup(event.action.inside, now);
            self.sync_dock_preview_transition(runtime, now);
            self.publish_wake(now);
            return Ok(());
        }
        if event.action.phase != ActionPhase::Release
            || !event.action.inside
            || event.action.button != 1
        {
            return Ok(());
        }
        let action = event.action.action.as_str();
        if let Some(n) = action
            .strip_prefix("dock.preview.close.")
            .and_then(|n| n.parse::<usize>().ok())
        {
            if let Some(window) = self.dock_preview_windows.get(n.wrapping_sub(1)).copied() {
                self.submit(ControlRequest::CloseWindow(window));
            }
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        if let Some(n) = action
            .strip_prefix("dock.preview.card.")
            .and_then(|n| n.parse::<usize>().ok())
        {
            if let Some(window) = self.dock_preview_windows.get(n.wrapping_sub(1)).copied() {
                let state = self
                    .shell
                    .snapshot()
                    .windows
                    .iter()
                    .find(|candidate| candidate.reference == window)
                    .map(|candidate| candidate.state);
                let request = if state == Some(flamewm_api::window::WindowState::Minimized) {
                    ControlRequest::RestoreWindow(window)
                } else {
                    ControlRequest::ActivateWindow(window)
                };
                self.submit(request);
            }
            self.dismiss_dock_preview(runtime);
        }
        Ok(())
    }
}
