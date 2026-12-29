//! Dock sync: slot state, the idle check and the hover label surface.

use super::*;

impl ShellLoop {
    /// True when `sync_dock` would return without rebuilding: the last projection is current for
    /// the given domains and settings, and no slide, drag, menu or bounce is running.
    pub(super) fn dock_idle(
        &self,
        changed: flamewm_shell::runtime::ChangedDomains,
        force: bool,
        now: std::time::Instant,
    ) -> bool {
        // A slide still in progress (for example auto-hide just turned off) must keep stepping.
        let stage_settled = self
            .dock_stage
            .autohide
            .is_none_or(|model| model.deadline(now).is_none());
        // Peek the one flag the idle test needs; the full settings (which allocate the pinned
        // app list) are built only for a real rebuild.
        let auto_hide = dock::dock_auto_hide(self.settings_cache.as_ref());
        // The dock owns the status tray while the taskbar is off, so a system-only change
        // (volume, battery, clock, network) must reach the strip instead of being skipped.
        let status_shown = self
            .settings_cache
            .as_ref()
            .is_some_and(|settings| !taskbar_enabled(settings));
        // A catalog refresh changes pinned-app names and icons without any shell domain change.
        // The shared catalog read (Arc/RwLock) is the last term, so unchanged motion stays cheap.
        !force
            && self.dock_last.is_some()
            && !changed.windows
            && !changed.workspaces
            && !changed.panels
            && (!status_shown || !changed.system)
            && self.dock_settings_key
                == Some((self.settings_revision, self.settings_cache.is_some()))
            && (!auto_hide || !self.dock_stage.autohide_dirty)
            && stage_settled
            && self.dock_drag.is_none()
            && self.dock_menu_slot.is_none()
            && self.dock_bounce.is_none()
            && {
                let shared = flamewm_applications::ready_shared_application_catalog();
                if let Some(stale) = catalog_idle_stale(
                    self.dock_stage.catalog_source.is_some(),
                    self.dock_stage.catalog_revision,
                    shared.is_some(),
                    shared.map(flamewm_applications::SharedApplicationCatalog::revision),
                ) {
                    !stale
                } else {
                    let current_catalog =
                        shared.map(flamewm_applications::SharedApplicationCatalog::current);
                    !catalog_snapshot_stale(
                        self.dock_stage.catalog_source.as_ref(),
                        current_catalog.as_ref(),
                    )
                }
            }
    }

    /// Creates, moves, projects, or destroys the dock surface to match the settings and windows.
    /// Auto-hide slides the dock toward its edge; once fully hidden, only the reveal strip is mapped.
    pub(crate) fn sync_dock(
        &mut self,
        runtime: &mut SurfaceRuntime,
        changed: flamewm_shell::runtime::ChangedDomains,
        force: bool,
    ) {
        if !dock::dock_enabled(self.settings_cache.as_ref()) {
            self.dock_entries.clear();
            self.dock_hidden_pins.clear();
            self.dock_last = None;
            self.dock_hover = None;
            self.close_dock_menu(runtime);
            self.dismiss_dock_preview(runtime);
            // A drag or bounce begun before disabling would otherwise survive into a re-enable:
            // a stale `dock_drag` pins the dock open and blocks the idle early-out.
            self.dock_drag = None;
            self.dock_bounce = None;
            self.dock_press_focus = None;
            self.dock_settings_key = None;
            if let Some(surface) = self.dock_surface.take() {
                let _ = runtime.destroy(surface);
            }
            if let Some(reveal) = self.dock_stage.reveal.take() {
                let _ = runtime.destroy(reveal);
            }
            if let Some(label) = self.dock_stage.label.take() {
                let _ = runtime.destroy(label);
            }
            self.dock_stage = DockStage::default();
            return;
        }
        // Pointer motion is the bulk of the event stream; only a domain change, a settings
        // revision change, or an owned animation (auto-hide, drag, menu) needs a rebuild.
        let now = std::time::Instant::now();
        // Apps installed or removed bump no revision here by themselves. The inotify watch refreshes
        // the shared catalog on its reactor callback; this throttled revalidation is the safety net
        // (every `catalog_revalidate_interval`) and the only path while the watch is inactive. The
        // zero-window check stats every dir and file, which is too much per tick. A published
        // snapshot bumps the revision, so the idle test then falls through to a rebuild instead of
        // returning early.
        if self
            .dock_stage
            .catalog_checked
            .is_none_or(|at| now.duration_since(at) >= catalog_revalidate_interval())
        {
            if flamewm_applications::ready_shared_application_catalog().is_some() {
                // Ready: the not-ready poll backoff is spent; the regular 5s rescan
                // deadline (`catalog_checked` below) takes over from here.
                self.dock_stage.catalog_not_ready_attempts = 0;
                self.dock_stage.catalog_not_ready_deadline = None;
                // Stamp before the request so a persistent scan error cannot retry every tick.
                self.dock_stage.catalog_checked = Some(now);
                // The stat walk runs on the catalog worker, not this turn. Its published snapshot
                // reaches the idle test on a later tick; `next_deadline` polls while it runs.
                flamewm_applications::refresh_installed_applications_in_background();
            } else if self
                .dock_stage
                .catalog_not_ready_deadline
                .is_none_or(|at| now >= at)
            {
                // Not ready: advance the poll backoff, but only once its armed deadline
                // has passed, so unrelated early ticks cannot push the next poll (and
                // readiness pickup) further out. While not ready `catalog_checked` is
                // never stamped, so this gated block runs every tick and the deadline
                // guard is what bounds the tick rate; the first enabled sync arms the
                // base interval. No stat scan happens on this path.
                let delay =
                    catalog_not_ready_poll_interval(self.dock_stage.catalog_not_ready_attempts);
                self.dock_stage.catalog_not_ready_deadline = Some(now + delay);
                self.dock_stage.catalog_not_ready_attempts =
                    self.dock_stage.catalog_not_ready_attempts.saturating_add(1);
            }
        }
        if self.dock_idle(changed, force, now) {
            return;
        }
        let mut rebuilt = false;
        let settings: DockSettings = dock::dock_settings(self.settings_cache.as_ref());
        if self.dock_last.is_none() {
            // A rebuild reads the Trash folder once; later changes re-read it only on reveal.
            self.dock_trash_full =
                flamewm_shell_core::dock::trash_has_items(&dock::trash_data_home());
        }
        let snapshot = self.shell.snapshot();
        let Some(panel) = snapshot.panels.panels.first() else {
            if let Some(surface) = self.dock_surface {
                let _ = runtime.hide(surface);
            }
            if let Some(reveal) = self.dock_stage.reveal {
                let _ = runtime.hide(reveal);
            }
            if let Some(label) = self.dock_stage.label {
                let _ = runtime.hide(label);
            }
            self.dismiss_dock_preview(runtime);
            self.dock_stage.mapped = Some((false, false));
            self.dock_stage.label_shown = None;
            // A drag with no panel would otherwise pin the dock open until the panel returns.
            self.dock_drag = None;
            // Not stamped, and the cached frame is dropped: with settings unchanged the
            // retained key and frame would satisfy `dock_idle`, so no later sync would
            // rebuild after the panel returns and the menu would refuse on the stale rect.
            self.dock_last = None;
            self.dock_settings_key = None;
            return;
        };
        let Some(output) = snapshot
            .displays
            .outputs
            .iter()
            .find(|o| o.id == panel.output)
        else {
            if let Some(surface) = self.dock_surface {
                let _ = runtime.hide(surface);
            }
            if let Some(reveal) = self.dock_stage.reveal {
                let _ = runtime.hide(reveal);
            }
            if let Some(label) = self.dock_stage.label {
                let _ = runtime.hide(label);
            }
            self.dismiss_dock_preview(runtime);
            self.dock_stage.mapped = Some((false, false));
            self.dock_stage.label_shown = None;
            self.dock_drag = None;
            // As in the no-panel branch: drop the cached frame/key so the next sync
            // after this output returns rebuilds and restamps instead of idling.
            self.dock_last = None;
            self.dock_settings_key = None;
            return;
        };
        // Pinned apps missing from the shell snapshot fall back to the shared launcher catalog. It is
        // read, never re-discovered on the UI thread; until it is ready the fallback is empty and the
        // next dock pass after it lands rebuilds from it. The gated stamp revalidation above already
        // ran this pass, so this snapshot is at most `CATALOG_REFRESH_INTERVAL` stale.
        // Revision is read before the snapshot: a refresh in between only causes one extra refetch.
        // The revision is the cheap test: while it is unchanged the snapshot is the same `Arc`, so the
        // per-tick `RwLock` read and `Arc` clone are skipped.
        let shared = flamewm_applications::ready_shared_application_catalog();
        let shared_revision = shared.map(flamewm_applications::SharedApplicationCatalog::revision);
        if shared_revision != self.dock_stage.catalog_revision {
            let shared_catalog =
                shared.map(flamewm_applications::SharedApplicationCatalog::current);
            if catalog_snapshot_stale(
                self.dock_stage.catalog_source.as_ref(),
                shared_catalog.as_ref(),
            ) {
                self.dock_stage.catalog_source.clone_from(&shared_catalog);
            }
            self.dock_stage.catalog_revision = shared_revision;
        }
        let geometry = crate::runtime::logical_rect_to_native(output.geometry);
        let output_rect = (geometry.x, geometry.y, geometry.width, geometry.height);
        // The taskbar keeps its strip when the dock shares its edge, unless `taskbar.enabled` is
        // off; with the taskbar off the dock carries the status tray instead.
        let taskbar_shown = self.settings_cache.as_ref().is_none_or(taskbar_enabled);
        let items = crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref());
        let status_width = if taskbar_shown {
            0.0
        } else {
            projection::dock_status_width(&snapshot.system, items)
        };
        let scale = flamewm_shell::runtime::panel_ui_scale(
            flamewm_shell::runtime::output_x_scale_percent(Some(output)),
        );
        // Layout and frame are the expensive part of a menu-open tick: pointer motion keeps
        // calling sync_dock, so reuse them while every input but the menu itself is unchanged.
        let layout_key = DockLayoutKey {
            settings: (self.settings_revision, self.settings_cache.is_some()),
            catalog: self.dock_stage.catalog_revision,
            output: (
                output_rect.0,
                output_rect.1,
                output_rect.2,
                output_rect.3,
                output.shell_scale_percent,
            ),
            autohide: autohide_key(self.dock_stage.autohide),
            status: status_width.to_bits(),
        };
        // Windows are not in the key: a changed window domain bypasses the cache instead of
        // fingerprinting the whole list. The entry is dropped on a bypass so a later call with
        // no changed domain cannot reuse a layout built from older windows.
        let cached = if force || changed.windows || changed.panels {
            self.dock_stage.layout_cache = None;
            None
        } else {
            self.dock_stage
                .layout_cache
                .take()
                .filter(|cache| cache.key == layout_key)
        };
        let (layout, frame) = if let Some(cache) = cached {
            (cache.layout, cache.frame)
        } else {
            // Cut to what fits this output: the cap drops trailing entries (running apps first)
            // and never Trash.
            let capacity = dock::slot_capacity(
                output_rect,
                settings.edge,
                scale,
                settings.icon_size,
                status_width,
            );
            let layout = dock::layout_for(&settings, &snapshot.windows, capacity);
            let states: Vec<DockEntryState> = layout
                .entries
                .iter()
                .map(|entry| dock_entry_state(&entry.app_id, &snapshot.windows))
                .collect();
            let frame = dock::dock_frame_with_state_status(
                &states,
                layout.separator_after,
                layout.trash_separator_after,
                settings.icon_size,
                settings.edge,
                status_width,
            );
            (layout, frame)
        };
        let inset = if taskbar_shown && dock_edge(panel.edge) == settings.edge {
            if settings.edge.is_vertical() {
                panel.geometry.width
            } else {
                panel.geometry.height
            }
        } else {
            0
        };
        let placed = dock::place(&frame, output_rect, scale, inset);
        let mut model = self
            .dock_stage
            .autohide
            .unwrap_or_else(|| AutoHide::new(settings.auto_hide, now));
        // Covered mode (`dock.autoHideCovered`): hide only while a visible window on this
        // output overlaps the dock. The scan is skipped unless both flags can use it.
        let covered = settings.auto_hide
            && settings.auto_hide_covered
            && snapshot.windows.iter().any(|window| {
                window.is_visible()
                    && !window.skip_taskbar
                    && window.output == panel.output
                    && flamewm_shell_core::dock::rect_overlaps(
                        (
                            window.outer_geometry.x,
                            window.outer_geometry.y,
                            window.outer_geometry.width,
                            window.outer_geometry.height,
                        ),
                        placed,
                    )
            });
        let hide = settings.auto_hide && (!settings.auto_hide_covered || covered);
        if let Some(motion) = self.settings_cache.as_ref() {
            model.set_motion(flamewm_api::motion::motion_scale(motion));
        }
        model.set_auto_hide(hide, now);
        model.set_fullscreen(snapshot.windows.iter().any(|window| {
            window.state == flamewm_api::window::WindowState::Fullscreen
                && window.output == panel.output
        }));
        model.set_pinned_open(
            self.dock_drag.is_some() || self.dock_menu_slot.is_some(),
            now,
        );
        model.step(now);
        self.dock_stage.autohide = Some(model);
        self.dock_stage.autohide_dirty = false;
        let surface = match self.dock_surface {
            Some(surface) => surface,
            None => match flamewm_shell::runtime::create_dock_surface(runtime, placed, scale) {
                Ok(surface) => {
                    self.dock_surface = Some(surface);
                    // A freshly created Dock paints the current taskbar material and outline at once.
                    if let Some(settings) = self.settings_cache.as_ref() {
                        let _ = runtime.with_document(surface, |document| {
                            crate::entry::settings_projection::project(
                                document,
                                settings,
                                crate::entry::settings_projection::SurfaceKind::Dock,
                            )
                        });
                    }
                    surface
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: dock surface create failed: {error}"
                    );
                    return;
                }
            },
        };
        let reveal_rect = dock::reveal_rect(placed, output_rect, settings.edge, scale);
        let reveal = match self.dock_stage.reveal {
            Some(reveal) => reveal,
            None => {
                match flamewm_shell::runtime::create_dock_surface(runtime, reveal_rect, scale) {
                    Ok(reveal) => {
                        // The reveal target is invisible. Never paint the dock document
                        // into this input surface, even on its first map.
                        let _ = runtime
                            .with_document(reveal, |document| document.visible("dock", false));
                        self.dock_stage.reveal = Some(reveal);
                        reveal
                    }
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: dock reveal create failed: {error}"
                        );
                        return;
                    }
                }
            }
        };
        let catalog: &[flamewm_applications::DesktopEntry] = self
            .dock_stage
            .catalog_source
            .as_deref()
            .map_or(&[], flamewm_applications::ApplicationCatalog::entries);
        let lookup = |id: &str| -> Option<(&str, &str)> {
            snapshot
                .applications
                .iter()
                .find(|app| app.id.as_str() == id)
                .map(|app| (app.name.as_str(), app.icon_name.as_str()))
                .or_else(|| {
                    catalog
                        .iter()
                        .find(|entry| entry.application.id.as_str() == id)
                        .map(|entry| {
                            (
                                entry.application.name.as_str(),
                                entry.application.icon_name.as_str(),
                            )
                        })
                })
        };
        // One catalog/snapshot lookup per entry, shared by the name, icon and label
        // passes; each entry used to scan both lists three times per rebuild.
        let resolved: Vec<Option<(&str, &str)>> = layout
            .entries
            .iter()
            .map(|entry| lookup(&entry.app_id))
            .collect();
        let names: Vec<String> = layout
            .entries
            .iter()
            .zip(&resolved)
            .map(|(entry, resolved)| {
                if entry.app_id == TRASH_SLOT_ID {
                    return "Trash".to_owned();
                }
                if entry.app_id == OVERFLOW_SLOT_ID {
                    return overflow_label(layout.overflow);
                }
                (*resolved).map_or_else(|| entry.app_id.clone(), |(name, _)| name.to_owned())
            })
            .collect();
        // Compare against the last published dock frame by reference, so an idle tick does not
        // clone the frame, the name list or the entry list just to throw them away.
        let squared = settings.squared_corners;
        // A settings edit past the slot cut changes only the hidden pins, which leaves the visible
        // dock unchanged; refresh them here so the next pin write does not resurrect a removed one.
        if self.dock_hidden_pins != layout.hidden_pins {
            self.dock_hidden_pins.clone_from(&layout.hidden_pins);
        }
        let unchanged = self.dock_last.as_ref().is_some_and(|last| {
            last.0 == frame
                && last.1 == placed
                && last.2 == names
                && self.dock_entries == layout.entries
                && last.3 == squared
                && slot_icon_names_match(
                    &self.dock_stage.shown_icon_names,
                    &layout.entries,
                    &resolved,
                    self.dock_trash_full,
                )
        });
        if !unchanged {
            let fallback_icon_px = (settings.icon_size * scale).round().max(1.0) as u32;
            let icon_names: Vec<String> = layout
                .entries
                .iter()
                .zip(&resolved)
                .map(|(entry, resolved)| {
                    slot_icon_name(entry, *resolved, self.dock_trash_full).to_owned()
                })
                .collect();
            let app_labels: Vec<String> = layout
                .entries
                .iter()
                .zip(&resolved)
                .map(|(entry, resolved)| {
                    if entry.app_id == OVERFLOW_SLOT_ID {
                        return overflow_label(layout.overflow);
                    }
                    let app_name = (*resolved).map(|(name, _)| name);
                    dock_slot_label(app_name, &entry.app_id, entry.app_id == TRASH_SLOT_ID)
                })
                .collect();
            let overflow_index = layout
                .entries
                .iter()
                .position(|entry| entry.app_id == OVERFLOW_SLOT_ID);
            async_projection::bump_dock_view_epoch();
            let icon_loader = &mut self.icon_loader;
            let outcome = runtime.with_document(surface, |document| {
                dock::project_dock(document, &frame, settings.squared_corners)?;
                dock::project_overflow(document, &frame, overflow_index, layout.overflow)?;
                set_slot_labels(&app_labels, |id, label| {
                    document.attribute(id, "aria-label", label)
                })?;
                // Same miss policy as the taskbar and launcher: a cached raster, else the transparent
                // placeholder plus one worker request. The dock's default glyph never shows for a miss.
                for (index, name) in icon_names.iter().enumerate() {
                    // `DockSlot` carries a u8: slots past 255 get no icon instead of aliasing slot 0.
                    let Ok(slot) = u8::try_from(index) else {
                        break;
                    };
                    let target = IconTarget::DockSlot(slot);
                    let icon_id = async_projection::icon_node_id_for_target(target);
                    // Request the snapped device edge of this slot's laid-out rect, so a
                    // fractional origin or shell scale never makes paint resample the raster.
                    let icon_px = frame
                        .icons
                        .get(index)
                        .copied()
                        .map_or(fallback_icon_px, |rect| {
                            dock::snapped_icon_edge(rect, scale)
                        });
                    let mut loader = icon_loader.as_mut();
                    async_projection::schedule_visible(
                        document,
                        &icon_id,
                        &mut loader,
                        target,
                        name,
                        icon_px,
                        icon_px,
                    )?;
                }
                Ok::<(), String>(())
            });
            if let Err(error) = &outcome {
                flamewm_api::diag_eprintln!("flamewm-shell: dock projection failed: {error:?}");
            }
            let _ = runtime.redraw(surface);
            if outcome.is_ok() {
                // `dock_entries` is the single retained copy of the entries; the retained key
                // compares against it, so a rebuild clones them once instead of twice.
                self.dock_entries.clone_from(&layout.entries);
                self.dock_stage.shown_icon_names = icon_names;
                self.dock_last = Some((frame.clone(), placed, names, squared));
                // A rebuilt slot table may put a different app under the stationary pointer.
                // Drop the old identity until the next real hover event hit-tests the new geometry.
                self.dock_hover = None;
                rebuilt = true;
            } else {
                // A failed pass may have written part of the dock. Drop the retained key so the
                // next tick re-projects instead of treating the partial document as committed.
                self.dock_last = None;
            }
        }
        match frame.status {
            Some(rect) => {
                let outcome = runtime.with_document(surface, |document| {
                    projection::project_dock_status(
                        document,
                        &snapshot.system,
                        items,
                        scale.to_bits(),
                        (rect.x, rect.y, rect.w, rect.h),
                        settings.edge.is_vertical(),
                        &mut self.dock_stage.status,
                    )
                });
                match outcome {
                    Ok(true) => {
                        let _ = runtime.redraw(surface);
                    }
                    Ok(false) => {}
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: dock status projection failed: {error:?}"
                        );
                        self.dock_stage.status.clear();
                    }
                }
            }
            None => self.dock_stage.status.clear(),
        }
        self.place_dock(
            runtime,
            (surface, reveal),
            &frame,
            DockPlacement {
                placed,
                output: output_rect,
                scale,
                auto_hide: settings.auto_hide,
                reserve_space: settings.reserve_space,
                squared: settings.squared_corners,
                shown: !layout.entries.is_empty() || status_width > 0.0,
                model,
            },
        );
        if rebuilt {
            self.dismiss_dock_preview(runtime);
        }
        self.sync_dock_label(runtime);
        self.dock_settings_key = Some((self.settings_revision, self.settings_cache.is_some()));
        self.dock_stage.layout_cache = Some(DockLayoutCache {
            key: layout_key,
            layout,
            frame,
        });
    }

    /// Shows the hover label of the hovered slot as its own popup above or below the bar, or
    /// hides it. The popup follows the dock's slide-adjusted rect and never paints inside the dock.
    pub(crate) fn sync_dock_label(&mut self, runtime: &mut SurfaceRuntime) {
        let dock_mapped = self.dock_stage.mapped.is_some_and(|(dock, _)| dock);
        let hovered = self.dock_hover.filter(|_| {
            dock_mapped
                && self.dock_stage.label_delay.deadline.is_none()
                && self.dock_menu_slot.is_none()
                && self.dock_preview_entry.is_none()
        });
        let shown = match (hovered, self.dock_stage.placed, self.dock_last.as_ref()) {
            (Some(index), Some(placed), Some(state)) => {
                let name = state.2.get(index).map_or("", String::as_str);
                state
                    .0
                    .labels
                    .get(index)
                    .copied()
                    .filter(|label| label.w > 0.0 && !name.is_empty())
                    .map(|label| (name, placed, label, state.0.width))
            }
            _ => None,
        };
        let Some((name, placed, label, frame_width)) = shown else {
            if self.dock_stage.label_shown.take().is_some() {
                if let Some(popup) = self.dock_stage.label {
                    let _ = runtime.hide(popup);
                }
            }
            return;
        };
        // `placed` is device px and the label is laid out in logical px: scale the offset and the
        // popup size to device px, the same ratio the preview and menu use.
        let scale = placed.2 as f32 / frame_width.max(1.0);
        let label_w = (dock::LABEL_W * scale).round() as u32;
        let label_h = (dock::LABEL_H * scale).round() as u32;
        let x = placed.0 + (label.x * scale).round() as i32;
        let y = placed.1 + (label.y * scale).round() as i32;
        // Unchanged text and place: the popup already shows it, so skip the per-tick re-map and
        // repaint that made the label flicker over window content. Compare borrowed: pointer
        // motion is the bulk of the event stream and must not allocate a label string per event.
        if self
            .dock_stage
            .label_shown
            .as_ref()
            .is_some_and(|(shown_name, position)| {
                shown_name.as_str() == name && *position == (x, y)
            })
        {
            return;
        }
        let popup = match self.dock_stage.label {
            Some(popup) => popup,
            None => match flamewm_shell::runtime::create_dock_label_surface(
                runtime,
                (x, y, label_w, label_h),
            ) {
                Ok(popup) => {
                    self.dock_stage.label = Some(popup);
                    popup
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!("flamewm-shell: dock label create failed: {error}");
                    return;
                }
            },
        };
        // Hidden while it moves and captures: a capture of a mapped label would bake the label itself.
        let _ = runtime.hide(popup);
        let logical = flamewm_shell::runtime::x_rect_to_logical((x, y, label_w, label_h));
        let _ = runtime.move_resize(popup, logical.0, logical.1, logical.2, logical.3);
        let _ = runtime.with_document(popup, |document| {
            document.text("dock-tip-text", name.to_owned())
        });
        Self::apply_label_backdrop(
            runtime,
            popup,
            (x, y, label_w, label_h),
        );
        let _ = runtime.show(popup);
        let _ = runtime.redraw(popup);
        self.dock_stage.label_shown = Some((name.to_owned(), (x, y)));
    }

    /// Bakes the real pixels beneath the label rect as its backdrop: X11 windows are opaque, so
    /// unbacked white text would sit on a grey box. No tint, so the label shows the true background.
    pub(super) fn apply_label_backdrop(
        runtime: &mut SurfaceRuntime,
        popup: flamewm_ui_x11::SurfaceHandle,
        rect: (i32, i32, u32, u32),
    ) {
        let words = match runtime.live_backdrop(popup, rect, 0) {
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Pixels(words))) => Some(words),
            // The surface already holds these pixels; nothing to upload.
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Unchanged)) => return,
            Ok(None) | Err(_) => runtime.desktop_backdrop(rect, 0, 0),
        };
        let _ = runtime
            .set_surface_backdrop(popup, words.as_deref().map(|words| (words, rect.2, rect.3)));
    }
}
