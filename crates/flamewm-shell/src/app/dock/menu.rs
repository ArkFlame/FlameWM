//! Dock context menu: open, close and its event routing.

use super::*;

impl ShellLoop {
    /// Hides the right-click menu. The surface stays alive for the next open.
    pub(crate) fn close_dock_menu(&mut self, runtime: &mut SurfaceRuntime) {
        let was_open = self.dock_menu_slot.take().is_some();
        if let Some(menu) = self.dock_menu {
            let _ = runtime.ungrab_pointer(menu);
            let _ = runtime.hide(menu);
        }
        self.dock_menu_items.clear();
        if was_open {
            // The dock's pinned-open hold must be stepped out by a real sync even when the
            // idle early-out would otherwise skip it (notably a fullscreen window on the dock
            // output while auto-hide is off).
            self.dock_settings_key = None;
        }
    }

    /// Shows the menu beside dock slot `index` on the dock's edge.
    pub(crate) fn open_dock_menu(&mut self, runtime: &mut SurfaceRuntime, index: usize) {
        // E173: same refuse/fresh-read ordering as sibling popup opens (E172).
        // `dock_last` is only refreshed by `sync_dock`; a RandR move/resize or
        // panel-inset change that has not been synced yet would otherwise place
        // the menu from the stale cached rect.
        self.note_popup_generation("dock-menu");
        if self.refuse_popup_on_inconsistent_geometry().is_some() {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock menu open refused: inconsistent geometry"
            );
            return;
        }
        // E174: the fresh `place` below reads output rect/scale and panel
        // geometry from the current snapshot, but `frame` and the taskbar
        // inset gate come from cached fields. A settings change (edge, icon
        // size, taskbar enabled) that has not been synced yet would make
        // those cached inputs stale while the recomputation still matches
        // the cached rect. `dock_settings_key` is the key `sync_dock`
        // stamps when it rebuilds the frame from current settings, so
        // refuse until a sync has done so.
        //
        // E175: sync once here instead of refusing outright. The only caller
        // is the right-click release, which first calls `close_dock_menu`;
        // closing an open menu nulls the key, so the gate below would refuse
        // every slot-switch (and any open racing the first settings apply,
        // where `settings_cache.is_some()` flips) even though an ordinary
        // sync would re-stamp the current key. `sync_dock` early-outs are
        // still safe: disabled dock, no panel, or no output leaves the key
        // unstamped and the gate refuses.
        if self.dock_settings_key != Some((self.settings_revision, self.settings_cache.is_some())) {
            self.sync_dock(
                runtime,
                flamewm_shell::runtime::ChangedDomains::default(),
                false,
            );
        }
        if self.dock_settings_key != Some((self.settings_revision, self.settings_cache.is_some())) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: dock menu open refused: dock settings are stale"
            );
            return;
        }
        let Some((frame, rect, ..)) = self.dock_last.as_ref() else {
            flamewm_api::diag_eprintln!("flamewm-shell: dock menu open refused: dock not synced");
            return;
        };
        // The menu is clamped to the output it opens on; an edge slot must not push it off screen.
        let mut output_bounds = None;
        {
            let snapshot = self.shell.snapshot();
            // The output the dock sits on (by its centre), and the panel on that output, not the
            // first panel's output.
            let dock_centre =
                flamewm_api::Point::new(rect.0 + rect.2 as i32 / 2, rect.1 + rect.3 as i32 / 2);
            let fresh = snapshot
                .displays
                .outputs
                .iter()
                .find(|o| {
                    flamewm_shell::runtime::logical_rect_to_native(o.geometry).contains(dock_centre)
                })
                .and_then(|output| {
                    let geometry = flamewm_shell::runtime::logical_rect_to_native(output.geometry);
                    output_bounds = Some(geometry);
                    let output_rect = (geometry.x, geometry.y, geometry.width, geometry.height);
                    let scale = flamewm_shell::runtime::panel_ui_scale(
                        flamewm_shell::runtime::output_x_scale_percent(Some(output)),
                    );
                    let taskbar_shown = self.settings_cache.as_ref().is_none_or(taskbar_enabled);
                    let panel = snapshot
                        .panels
                        .panels
                        .iter()
                        .find(|p| p.output == output.id);
                    let inset = match panel {
                        Some(panel) if taskbar_shown && dock_edge(panel.edge) == frame.edge => {
                            if frame.edge.is_vertical() {
                                panel.geometry.width
                            } else {
                                panel.geometry.height
                            }
                        }
                        _ => 0,
                    };
                    Some(dock::place(frame, output_rect, scale, inset))
                });
            if fresh != Some(*rect) {
                return;
            }
        }
        let Some(entry) = self.dock_entries.get(index) else {
            return;
        };
        if entry.app_id == TRASH_SLOT_ID || entry.app_id == OVERFLOW_SLOT_ID {
            // Trash and the `+N` cell have no pin or run state to act on.
            return;
        }
        let Some(slot) = frame.slots.get(index).copied() else {
            return;
        };
        let mut items = flamewm_shell_core::dock::menu_items(entry.pinned, entry.running);
        if !dock::keep_offered(&entry.app_id, self.stored_dock_pins().len()) {
            items.retain(|item| *item != flamewm_shell_core::dock::DockMenuAction::KeepInDock);
        }
        let scale = rect.2 as f32 / frame.width.max(1.0);
        let (w, h) = (180.0 * scale, (items.len() as f32 * 28.0 + 10.0) * scale);
        let (w, h) = (w.round() as i32, h.round() as i32);
        let bar = frame.bar;
        let (x, y) = match frame.edge {
            Edge::Bottom => (
                rect.0 + (slot.x * scale) as i32,
                rect.1 + ((bar.y * scale) as i32) - h - 4,
            ),
            Edge::Top => (
                rect.0 + (slot.x * scale) as i32,
                rect.1 + (((bar.y + bar.h) * scale) as i32) + 4,
            ),
            Edge::Left => (
                rect.0 + (((bar.x + bar.w) * scale) as i32) + 4,
                rect.1 + (slot.y * scale) as i32,
            ),
            Edge::Right => (
                rect.0 + ((bar.x * scale) as i32) - w - 4,
                rect.1 + (slot.y * scale) as i32,
            ),
        };
        let wanted = flamewm_api::Rect::new(x, y, w.max(1), h.max(1));
        let placed = output_bounds.map_or(wanted, |bounds| wanted.clamp_inside(bounds));
        let geometry = (
            placed.x,
            placed.y,
            placed.width as u32,
            placed.height as u32,
        );
        let menu = match self.dock_menu {
            Some(menu) => {
                let logical = flamewm_shell::runtime::x_rect_to_logical(geometry);
                let _ = runtime.move_resize(menu, logical.0, logical.1, logical.2, logical.3);
                menu
            }
            None => match flamewm_shell::runtime::create_dock_menu_surface(runtime, geometry) {
                Ok(menu) => {
                    self.dock_menu = Some(menu);
                    menu
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-shell: dock menu create failed: {error}");
                    return;
                }
            },
        };
        let labels: Vec<&str> = items.iter().map(|item| dock::menu_label(*item)).collect();
        let settings = self.settings_cache.as_ref();
        if let Some(settings) = settings {
            let percents = crate::entry::settings_projection::surface_backdrop_percents(settings);
            if let Err(error) = runtime.set_popup_backdrop(menu, Some(percents)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: dock menu backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        let _ = runtime.with_document(menu, |document| {
            if let Some(settings) = settings {
                crate::entry::settings_projection::apply_surface_glass(
                    document,
                    settings,
                    "dock-menu",
                )?;
            }
            for n in 1..=4usize {
                let item = format!("dock-menu-{n}");
                match labels.get(n - 1) {
                    Some(label) => {
                        document.visible(&item, true)?;
                        document.text_ref(&format!("{item}-label"), label)?;
                    }
                    None => document.visible(&item, false)?,
                }
            }
            Ok::<(), String>(())
        });
        let _ = runtime.show(menu);
        let _ = runtime.redraw(menu);
        // Grab so a press outside the menu arrives as `surface.outside.release`.
        if let Err(error) = runtime.grab_pointer(menu) {
            flamewm_api::diag_eprintln!("flamewm-shell: dock menu pointer grab refused: {error:?}");
        }
        self.dock_menu_slot = Some(index);
        if let Some(dock_surface) = self.dock_surface {
            self.set_dock_hover_scale(runtime, None);
            self.dock_hover = None;
            let _ = runtime.redraw(dock_surface);
            self.sync_dock_label(runtime);
        }
        self.dock_menu_items = items;
    }

    /// Runs the picked menu item for the slot the menu was opened on.
    pub(crate) fn route_dock_menu_event(
        &mut self,
        runtime: &mut SurfaceRuntime,
        event: &SurfaceEvent,
    ) -> Result<(), UiBackendError> {
        // Escape or a press outside the menu dismisses it without an action.
        if is_escape_key(&event.action.action, event.action.text.as_deref())
            || (event.action.phase == ActionPhase::Release
                && !event.action.inside
                && event.action.action == "surface.outside.release")
        {
            self.close_dock_menu(runtime);
            return Ok(());
        }
        if event.action.phase != ActionPhase::Release
            || !event.action.inside
            || event.action.button != 1
        {
            return Ok(());
        }
        let pick = event
            .action
            .action
            .strip_prefix("dock.menu.")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| self.dock_menu_items.get(n.wrapping_sub(1)).copied());
        let slot = self.dock_menu_slot;
        self.close_dock_menu(runtime);
        let (Some(action), Some(slot)) = (pick, slot) else {
            return Ok(());
        };
        let Some(entry) = self.dock_entries.get(slot).cloned() else {
            return Ok(());
        };
        match action {
            flamewm_shell_core::dock::DockMenuAction::KeepInDock => {
                // `stored_dock_pins` already holds the hidden pins, so the visible cap in `pin_app`
                // is the whole rule; adding `dock_hidden_pins` on top counted them twice.
                let mut ids = self.stored_dock_pins();
                if dock::can_keep_in_dock(&entry.app_id)
                    && flamewm_shell_core::dock::pin_app(&mut ids, &entry.app_id)
                {
                    self.persist_dock_pins(ids);
                }
            }
            flamewm_shell_core::dock::DockMenuAction::RemoveFromDock => {
                let mut ids = self.stored_dock_pins();
                flamewm_shell_core::dock::unpin_app(&mut ids, &entry.app_id);
                self.persist_dock_pins(ids);
            }
            flamewm_shell_core::dock::DockMenuAction::Open => {
                self.submit(ControlRequest::LaunchApplication {
                    app: flamewm_api::DesktopAppId::new(entry.app_id.as_str()),
                    options: flamewm_api::applications::ApplicationLaunchOptions::default(),
                });
            }
            flamewm_shell_core::dock::DockMenuAction::CloseWindows => {
                let snapshot = self.shell.snapshot();
                let known: Vec<&str> = std::iter::once(entry.app_id.as_str())
                    .chain(snapshot.windows.iter().map(|w| w.app_id.as_str()))
                    .collect();
                let windows: Vec<flamewm_api::WindowRef> = snapshot
                    .windows
                    .iter()
                    .filter(|w| {
                        !w.skip_taskbar
                            && flamewm_api::app_identity::same_identity_among(
                                &entry.app_id,
                                w.app_id.as_str(),
                                &known,
                            )
                    })
                    .map(|w| w.reference)
                    .collect();
                for window in windows {
                    self.submit(ControlRequest::CloseWindow(window));
                }
            }
        }
        Ok(())
    }
}
