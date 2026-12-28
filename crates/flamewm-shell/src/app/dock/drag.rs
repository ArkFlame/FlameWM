//! Dock pins, drag reorder and dock pointer event routing.

use super::*;

impl ShellLoop {
    /// Every stored pin in order, including those past the visible capacity (they stay hidden
    /// behind the `+N` cell). Rebuilding the list from `dock_entries` would drop them on the next
    /// pin write.
    pub(super) fn stored_dock_pins(&self) -> Vec<String> {
        dock::dock_settings(self.settings_cache.as_ref()).pinned
    }

    /// Writes the pinned list to `dock.pinned` through the settings service.
    pub(super) fn persist_dock_pins(&mut self, mut ids: Vec<String>) {
        // Stored pins past the slot capacity are not shown, but they stay after the visible ones
        // so an edit to the visible pins never erases them.
        let hidden: Vec<String> = self
            .dock_hidden_pins
            .iter()
            .filter(|id| !ids.contains(*id))
            .cloned()
            .collect();
        ids.extend(hidden);
        self.submit(ControlRequest::ApplySettings(
            flamewm_api::settings::SettingsTransaction {
                expected_revision: self.settings_revision,
                changes: vec![flamewm_api::settings::SettingsChange {
                    key: "dock.pinned".to_owned(),
                    value: Some(flamewm_api::settings::SettingValue::Text(ids.join(","))),
                }],
                reset_section: None,
            },
        ));
    }

    /// Reorders or unpins the dragged pinned slot, then persists the new list.
    /// Live preview: moves the dragged slot with the pointer (`position` only, no relayout) and
    /// dims it while it sits past the unpin distance. The next rebuild restores its rest place.
    fn preview_dock_drag(&mut self, runtime: &mut SurfaceRuntime, drag: DockDrag) {
        let Some((frame, ..)) = self.dock_last.as_ref() else {
            return;
        };
        let (Some(base), Some(surface)) = (frame.slots.get(drag.from).copied(), self.dock_surface)
        else {
            return;
        };
        // The frame's edge is the one the slots were laid out on. Reading the settings here would
        // rebuild the whole `DockSettings` (the pinned list included) on every drag motion.
        let vertical = frame.edge.is_vertical();
        let (origin_x, origin_y) = flamewm_shell_core::dock::drag_preview_origin(
            (base.x, base.y),
            drag.start,
            drag.pos,
            vertical,
        );
        let (cross, bar_extent) = if vertical {
            (drag.pos.0 - frame.bar.x, frame.bar.w)
        } else {
            (drag.pos.1 - frame.bar.y, frame.bar.h)
        };
        let off_bar = drag_off_removes(cross, bar_extent, DRAG_OFF_PX);
        let slot_id = format!("dock-slot-{}", drag.from + 1);
        let result = runtime.with_document(surface, |document| {
            document.position(&slot_id, origin_x, origin_y)?;
            document.opacity(&slot_id, if off_bar { 0.4 } else { 1.0 })
        });
        if let Err(error) = result {
            flamewm_api::diag_eprintln!("flamewm-shell: dock drag preview failed: {error:?}");
        }
    }

    fn finish_dock_drag(&mut self, drag: DockDrag) {
        // Taking the cached state forces the next sync to rebuild on every exit below, which
        // restores the preview's slot place and opacity.
        let Some(state) = self.dock_last.take() else {
            return;
        };
        let frame = state.0;
        let Some(strip) = frame.slots.first().copied() else {
            return;
        };
        let vertical = frame.edge.is_vertical();
        let (along, cross) = if vertical {
            (drag.pos.1 - strip.y, drag.pos.0 - frame.bar.x)
        } else {
            (drag.pos.0 - strip.x, drag.pos.1 - frame.bar.y)
        };
        let bar_extent = if vertical { frame.bar.w } else { frame.bar.h };
        let pitch = if frame.slots.len() > 1 {
            if vertical {
                frame.slots[1].y - strip.y
            } else {
                frame.slots[1].x - strip.x
            }
        } else if vertical {
            strip.h
        } else {
            strip.w
        };
        let pinned_count = self.dock_entries.iter().take_while(|e| e.pinned).count();
        // Visible pinned slots are a prefix of the stored list, so `drag.from` indexes both.
        let mut ids = self.stored_dock_pins();
        if drag_off_removes(cross, bar_extent, DRAG_OFF_PX) {
            if drag.from < ids.len() {
                ids.remove(drag.from);
            }
        } else {
            let target = slot_at(along, pitch, pinned_count);
            if !move_pinned(&mut ids, drag.from, target) || target == drag.from {
                return;
            }
        }
        self.persist_dock_pins(ids);
    }

    /// Press, drag, and release on dock slots, then clicks that launch or focus.
    pub(crate) fn route_dock_event(
        &mut self,
        runtime: &mut SurfaceRuntime,
        event: &SurfaceEvent,
    ) -> Result<(), UiBackendError> {
        let slot = (event.action.phase != ActionPhase::Hover)
            .then(|| {
                event
                    .action
                    .action
                    .strip_prefix("dock.slot.")
                    .and_then(|n| n.parse::<usize>().ok())
            })
            .flatten();
        let (x, y) = (event.action.x, event.action.y);
        let action = event.action.action.as_str();
        if self.dock_preview_entry.is_some()
            && is_escape_key(&event.action.action, event.action.text.as_deref())
        {
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        // Status nodes (only present while the taskbar is off) reuse the taskbar's popover
        // controls. No dock slot owns these actions, so resolve them before the slot branches.
        if slot.is_none()
            && event.action.phase == ActionPhase::Release
            && event.action.inside
            && event.action.button == 1
            && matches!(
                action,
                "volume.open" | "network.open" | "bluetooth.open" | "battery.open" | "clock.open"
            )
        {
            let snapshot = self.shell.snapshot();
            let Some(panel) = snapshot.panels.panels.first() else {
                return Ok(());
            };
            let output = panel.output.clone();
            let interaction = flamewm_shell::runtime::InteractionContext {
                source_surface: event.surface,
                output: output.clone(),
                display_generation: snapshot.displays.generation,
                panels_revision: snapshot.panels.revision,
            };
            // Mirror the panel route: the popover is placed against the output the click came from.
            self.shell.select_panel_output(output);
            self.shell.dispatch_with_context(action, interaction);
            return self.apply_controls(runtime);
        }
        let inside_dock = event.action.phase == ActionPhase::Hover
            && self
                .dock_last
                .as_ref()
                .map_or(event.action.inside, |state| {
                    pointer_in_dock_bar(event.action.inside, x, y, state.0.bar)
                });
        if event.action.phase == ActionPhase::Hover {
            self.dock_pointer(runtime, PointerSurface::Dock, inside_dock);
        }
        // Press-time focus for this slot, consumed on release (a secondary release also clears
        // it). It must be read before the match so the click handling below can use it.
        let focus_before = if event.action.phase == ActionPhase::Release {
            self.dock_press_focus
                .take()
                .filter(|(pressed, _)| Some(*pressed) == slot)
                .and_then(|(_, focus)| focus)
        } else {
            None
        };
        match event.action.phase {
            ActionPhase::Press => {
                self.close_dock_menu(runtime);
                // A press also cancels a preview still inside its open delay, so a click that
                // lands before the cards appear does not pop them up over the window it activates.
                self.dismiss_dock_preview(runtime);
                // Capture focus now, before the click can change it: the release decides from the
                // press-time focus so a dock click cannot first focus the app and then treat it
                // as already focused (which would never minimise).
                self.dock_press_focus = slot.and_then(|n| {
                    let entry = self.dock_entries.get(n.wrapping_sub(1))?;
                    let snapshot = self.shell.snapshot();
                    let known: Vec<&str> = std::iter::once(entry.app_id.as_str())
                        .chain(snapshot.windows.iter().map(|w| w.app_id.as_str()))
                        .collect();
                    let focus = snapshot
                        .windows
                        .iter()
                        .find(|w| {
                            !w.skip_taskbar
                                && w.focused
                                && flamewm_api::app_identity::same_identity_among(
                                    &entry.app_id,
                                    w.app_id.as_str(),
                                    &known,
                                )
                        })
                        .map(|w| w.reference);
                    Some((n, focus))
                });
                let pinned_count = self.dock_entries.iter().take_while(|e| e.pinned).count();
                self.dock_drag = slot
                    .filter(|n| event.action.button == 1 && *n >= 1 && *n <= pinned_count)
                    .map(|n| DockDrag {
                        from: n - 1,
                        start: (x, y),
                        pos: (x, y),
                        active: false,
                    });
                return Ok(());
            }
            ActionPhase::Motion => {
                if let Some(drag) = self.dock_drag.as_mut() {
                    drag.pos = (x, y);
                    let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                    if dx * dx + dy * dy >= DRAG_START_PX * DRAG_START_PX {
                        drag.active = true;
                    }
                }
                if let Some(drag) = self.dock_drag.filter(|drag| drag.active) {
                    self.preview_dock_drag(runtime, drag);
                }
                return Ok(());
            }
            ActionPhase::Release => {
                if event.action.button == 1 && self.dock_preview_entry.is_some() {
                    self.dismiss_dock_preview(runtime);
                }
                // The backend emits press only for the primary button; secondary opens on release.
                if event.action.button == 3 {
                    let open_slot = self.dock_menu_slot;
                    self.close_dock_menu(runtime);
                    if let Some(n) = slot.filter(|n| *n >= 1 && *n <= self.dock_entries.len()) {
                        if event.action.inside {
                            // A second right-click on the same slot only closes its menu.
                            if open_slot != Some(n - 1) {
                                self.open_dock_menu(runtime, n - 1);
                            }
                        }
                    }
                    return Ok(());
                }
                if let Some(mut drag) = self.dock_drag.take() {
                    // The drag's pinned-open hold must be stepped out by a real sync.
                    self.dock_settings_key = None;
                    if drag.active {
                        drag.pos = (x, y);
                        self.finish_dock_drag(drag);
                        return Ok(());
                    }
                }
            }
            ActionPhase::Hover => {}
        }
        if event.action.phase == ActionPhase::Hover {
            // The open menu owns the space above the bar, so no hover label shows.
            // Hit-test the un-magnified slot rects, not the document node under the pointer: a
            // hover-grown icon can extend past its slot, and a hit on that overhang would
            // un-hover the slot, shrink the icon, and re-hover it on the next event.
            let hovered = self
                .dock_last
                .as_ref()
                .and_then(|state| {
                    // Same un-magnified rect containment as `dock::hover_slot`, scanned in place:
                    // pointer motion is the bulk of the event stream, so it must not build a
                    // rect `Vec` for every Hover event.
                    state
                        .0
                        .slots
                        .iter()
                        .position(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
                })
                .filter(|_| inside_dock && self.dock_menu_slot.is_none())
                .filter(|index| *index < self.dock_entries.len())
                // A slot with no name would paint an empty label box above the bar.
                .filter(|index| {
                    self.dock_last
                        .as_ref()
                        .and_then(|state| state.2.get(*index))
                        .is_some_and(|name| !name.is_empty())
                });
            if hovered != self.dock_hover {
                let now = Instant::now();
                self.set_dock_hover_scale(runtime, hovered);
                self.dock_hover = hovered;
                self.dock_stage.label_delay.change_slot(hovered, now);
                self.sync_dock_label(runtime);
                let eligible = hovered.filter(|index| self.dock_entry_has_preview(*index));
                if let Some(index) = eligible {
                    self.dock_stage.preview_hover.hover_entry(index, now);
                } else {
                    self.dock_stage.preview_hover.leave_entry(now);
                }
                self.sync_dock_preview_transition(runtime, now);
                self.publish_wake(now);
            }
            return Ok(());
        }
        if event.action.phase != ActionPhase::Release
            || !event.action.inside
            || event.action.button != 1
        {
            return Ok(());
        }
        let Some(slot) = slot else {
            return Ok(());
        };
        let Some(entry) = self.dock_entries.get(slot.wrapping_sub(1)) else {
            return Ok(());
        };
        if entry.app_id == OVERFLOW_SLOT_ID {
            // The `+N` cell lists nothing to open.
            return Ok(());
        }
        if entry.app_id == TRASH_SLOT_ID {
            if let Err(error) = flamewm_applications::open_directory(&dock::trash_files_dir()) {
                flamewm_api::diag_eprintln!("flamewm-shell: trash open failed: {error}");
            }
            return Ok(());
        }
        let request = {
            let snapshot = self.shell.snapshot();
            let windows = &snapshot.windows;
            // A launch (no running window yet) starts the optional hop; a focus click does not.
            if !entry.running {
                let now = std::time::Instant::now();
                // A repeat click while the same app is still launching is one activation burst:
                // drop it instead of submitting a second spawn.
                if self.dock_stage.is_launch_pending(&entry.app_id, now) {
                    return Ok(());
                }
                self.dock_stage
                    .mark_launch_pending(entry.app_id.clone(), now);
                if dock::dock_launch_bounce(self.settings_cache.as_ref()) {
                    // A bounce still running on another icon would otherwise stay lifted: the
                    // overwrite below drops it from the tick, so settle it to rest first.
                    if let Some((previous, _)) = self.dock_bounce.take() {
                        self.lift_dock_icon(runtime, previous, 0.0);
                    }
                    self.dock_bounce = Some((
                        slot.wrapping_sub(1),
                        flamewm_shell_core::dock::LaunchBounce::start(now, windows.len()),
                    ));
                }
            }
            dock::click_request(&entry.app_id, windows, focus_before)
        };
        self.submit(request);
        Ok(())
    }
}
