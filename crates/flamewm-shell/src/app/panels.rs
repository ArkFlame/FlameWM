//! Panel projection: dynamic refresh, partial panel projection, geometry resync, pager cells.

use super::*;

impl ShellLoop {
    /// Publishes each pager cell's window-relative rect on the panel X
    /// window (`FLAMEWM_PAGER_CELLS`), read from the panel's retained layout
    /// so the canary never hard-codes screen offsets. Nonfatal on failure.
    ///
    /// Entries are in workspace-index order (`index 0..count` -> its cell node),
    /// not cell order, so consumers that address the array by workspace index
    /// keep working; each entry stays 4 CARDINAL values (x, y, width, height).
    pub(crate) fn publish_pager_cells(&self, runtime: &mut SurfaceRuntime) -> bool {
        let count = self
            .shell
            .snapshot()
            .workspaces
            .as_ref()
            .map_or(0, |workspaces| workspaces.count);
        // The pager topology is the same for every panel: resolve each workspace's
        // cell id once instead of once per panel, and reuse the id strings.
        let cell_ids: Vec<String> = (0..count)
            .filter_map(|index| flamewm_shell_core::workspaces::pager_cell(index, count))
            .map(|cell| format!("workspace-{cell}"))
            .collect();
        let mut all_published = true;
        for panel in self.surfaces.panel_handles() {
            let Ok(origin) = runtime.surface_device_rect(panel) else {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: pager cells skipped (stage=panel-origin)"
                );
                all_published = false;
                continue;
            };
            let mut cells: Vec<[u64; 4]> = Vec::with_capacity(cell_ids.len());
            let mut complete = true;
            for id in &cell_ids {
                let Some(rect) = runtime.node_device_rect_by_id(panel, id) else {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: pager cells skipped (stage=layout, node={id})"
                    );
                    complete = false;
                    break;
                };
                cells.push(pager_cell_window_rect(
                    (rect.x, rect.y, rect.width, rect.height),
                    (origin.x, origin.y),
                ));
            }
            if complete {
                if let Err(error) = runtime.set_pager_cells(panel, &cells) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: pager cells publish failed (stage=x11-property): {error:?}"
                    );
                    all_published = false;
                }
            } else {
                all_published = false;
            }
        }
        all_published
    }

    /// Signal-driven dynamic refresh (§6): reconcile snapshot domains flagged
    /// by `ControlSignal` delivery, then project only the surfaces each
    /// changed domain owns. `now` is the tick-entry sample: the progress gate
    /// compares deadlines against it instead of reading the clock again, so a
    /// deadline that expires during the work before this call is admitted on
    /// the next tick (same documented class as the other tick consumers).
    pub(crate) fn refresh_dynamic(
        &mut self,
        runtime: &mut SurfaceRuntime,
        _now: std::time::Instant,
    ) -> flamewm_shell::runtime::ChangedDomains {
        use flamewm_shell::runtime::ProjectionKind;
        let changed = self.shell.reconcile_dirty();
        if changed.panels {
            self.refresh_task_progress();
        }
        let progress_changed = self.take_task_progress_due();
        let mut projection_changed = changed;
        if progress_changed || changed.panels || changed.applications {
            projection_changed.windows = true;
        }
        // F10: display geometry change may arrive without a panels dirty
        // flag, so check generation/revision/geometry drift even when no
        // changed domain fired. Sync happens BEFORE next open/projection.
        // The drift check borrows the snapshot; share the Rc only on the resync path.
        let resynced = if self.panel_geometry_drifted(runtime, self.shell.snapshot()) {
            let snapshot = self.shell.snapshot_rc();
            self.resync_panel_geometry(runtime, &snapshot)
        } else {
            false
        };
        if !changed.any() && !resynced && !progress_changed {
            return changed;
        }
        // Context menus belong to their opening workspace. A workspace change
        // invalidates the menu before any panel or popup projection can paint
        // stale rows on the destination workspace.
        // A task menu is fenced to the panels revision it opened on (`runtime/actions.rs`), so once
        // the revision moves (its window closed, a pin changed) every row is inert: close it
        // instead of leaving a menu whose rows do nothing.
        let task_menu_inert = self.context_menu.as_ref().is_some_and(|state| {
            matches!(state.kind, flamewm_shell::ContextMenuKind::Task(_))
                && state.revision != self.shell.snapshot().panels.revision
        });
        // Start, the launcher, the clipboard and the status popups hold keyboard focus; left open
        // across a switch they keep the destination window from receiving keys.
        let workspaces = self.shell.snapshot().workspaces.as_ref();
        let active = workspaces.map(|workspaces| workspaces.active_index);
        // `changed.workspaces` also covers window counts; only a new active desktop dismisses.
        let switched = std::mem::replace(&mut self.popup_workspace, active) != active;
        let popup_open = self.context_menu.is_some()
            || self.surfaces.is_start_group_open()
            || self.surfaces.is_launcher_open()
            || self.surfaces.is_clipboard_open()
            || self.surfaces.is_media_open()
            || self.surfaces.is_usage_open();
        if workspace_change_dismisses(changed.workspaces && switched, popup_open) || task_menu_inert
        {
            if let Err(error) = self.close_transients(runtime) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: workspace popup dismissal failed: {error:?}"
                );
            }
        }
        // Domain projectors retain their own semantic defaults. Reapply the
        // already-authoritative settings payload after them so a later task
        // or workspace update cannot erase the active presentation accent.
        if self.settings_cache.is_some() {
            self.settings_projection_pending = true;
        }
        let request_id = self
            .shell
            .snapshot()
            .system
            .network
            .pending_secret
            .as_ref()
            .map(|request| request.request_id);
        if request_id != self.network_secret_request_id {
            self.network_secret.clear();
            self.network_secret_request_id = request_id;
        }
        let snapshot = self.shell.snapshot_rc();
        self.ensure_loader();
        // Windows or panels or workspaces own the visible panel document.
        if panel_projection_needed(projection_changed, resynced) {
            // Only a full-scope pass rewrites the clock node with its own
            // default text (the snapshot-replace path in
            // `project_panel_scoped_reporting`, which drops every retained
            // key first); the cached value must then not suppress the next
            // real settings tick. Partial passes never touch `clock-time`
            // or drop its document, so clearing on them would force the
            // next timer tick to rewrite and redraw every panel even when
            // the displayed time is unchanged. A resync that rebuilds a
            // panel document clears through `resync_panel_geometry`.
            if async_projection::PanelScope::for_changed(projection_changed)
                == async_projection::PanelScope::full()
            {
                self.clock_text_cache.clear();
            }
            // C04: workspace/output/panel geometry changes invalidate the
            // helper anchor. F10: when the pre-projection resync above did
            // not fire but panels changed, resync now.
            let resynced_now = changed.panels && self.resync_panel_geometry(runtime, &snapshot);
            // The pre-projection resync already ran a partial pass over task slots and geometry
            // from this same snapshot, which is the whole scope unless workspaces or the tray
            // also changed; repeating it would rewrite and redraw every panel twice.
            // A progress tick keeps its own retry flag below, which only this pass sets.
            let covered_by_resync = resynced
                && !progress_changed
                && !projection_changed.workspaces
                && !projection_changed.system;
            if !resynced_now
                && !covered_by_resync
                && !self.project_panels_partial(
                    runtime,
                    &snapshot,
                    projection_changed,
                    "tick-partial",
                )
                && progress_changed
            {
                self.task_progress_pending = true;
            }
        }
        // Media popup closes when its tray slot is hidden (player gone or idle).
        let media_gone = changed.system
            && media_popup_must_close(&snapshot.system, self.surfaces.is_media_open());
        if media_gone {
            if let Err(error) = self.close_transients(runtime) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: media popup close failed (nonfatal): {error:?}"
                );
            }
        }
        // System owns only the currently open in-process status popup.
        if changed.system {
            let open = self.open_popup_name();
            let projected = match open {
                Some("media") => runtime.with_document(self.surfaces.media, |document| {
                    projection::project_media(document, &snapshot)
                }),
                _ => Ok(()),
            };
            if projected.is_ok() && open.is_some() {
                flamewm_shell::runtime::projection_counter(ProjectionKind::Popup).increment();
                if let Some("media") = open {
                    let _ = runtime.redraw(self.surfaces.media);
                }
            }
        }
        // Applications own the two Start documents (rail + flyout), only when the app
        // set changed and Start is open; hidden Start stays untouched.
        if start_icon_refresh_due(
            &mut self.start_icons_stale,
            changed.applications,
            self.start_open,
        ) {
            // Borrow the start fields directly: no `&mut self` call sits between
            // here and the projection, and `icon_loader` is a disjoint field.
            let show_all_programs_button = self.start_show_all_programs_button;
            let show_search_box = self.start_show_search_box;
            // Refresh the recorded icon edge from the output the Start group is
            // open on when a lease names it; otherwise reuse the stored edge.
            if let Some(output) = self
                .popup_session
                .active()
                .map(|lease| lease.output.clone())
            {
                if let Some(scale_percent) =
                    self.surfaces
                        .placement_for_output(&output)
                        .map(|placement| {
                            flamewm_shell::runtime::x_px_scale_percent(
                                placement.output.shell_scale_percent,
                            )
                        })
                {
                    let icon_px = async_projection::start_icon_device_px(
                        flamewm_shell::runtime::panel_ui_scale(scale_percent),
                    );
                    self.start_view.set_icon_device_px(icon_px);
                }
            }
            let icon_device_px = self.start_view.icon_device_px();
            // An application-set change rebinds every slot, so its selection
            // resets. An icon/scale-only refresh (the
            // `start_icons_stale` path a scale-only preserve in
            // `resync_panel_geometry` feeds) keeps the same app set, query
            // and scroll: carry the highlighted app id across the
            // reprojection and restore its slot instead of dropping the
            // cursor with the rewritten rows. Both run before the rail borrow
            // so the fill painted there agrees with the selection pass.
            let preserved_selection = (!changed.applications)
                .then(|| self.preserved_start_selection())
                .flatten();
            // Apply the app-set reset / same-set restore before the rail borrow: the
            // open-category fill painted there must match the selection state the
            // selection pass below sees, because that pass no longer rewrites it.
            let selection_before = self.start_selection;
            if changed.applications {
                // The list content changed: the stored slot cursor no longer names the same app.
                self.start_selection.reset();
            } else {
                self.restore_start_selection(preserved_selection);
            }
            let open_lit = self.start_highlight_open_lit();
            let loader = self.icon_loader.as_mut();
            let searching = !self.start_query.trim().is_empty();
            let (rail_loader, flyout_loader) = if searching {
                (loader, None)
            } else {
                (None, loader)
            };
            let rail = runtime.with_document(self.surfaces.start, |document| {
                async_projection::project_start_rail_with_category(
                    document,
                    &self.start_model,
                    self.start_category,
                    &self.start_query,
                    &snapshot.session,
                    show_all_programs_button,
                    show_search_box,
                    rail_loader,
                    self.start_scroll,
                    icon_device_px,
                    open_lit,
                )
            });
            let projected = match rail {
                Ok(()) => runtime.with_document(self.surfaces.start_flyout, |document| {
                    async_projection::project_start_flyout_at(
                        document,
                        &self.start_model,
                        self.start_category,
                        &self.start_query,
                        &snapshot.session,
                        flyout_loader,
                        self.start_scroll,
                        self.start_error.is_some(),
                        icon_device_px,
                    )
                }),
                Err(error) => Err(error),
            };
            if projected.is_ok() {
                flamewm_shell::runtime::projection_counter(ProjectionKind::Start).increment();
                // A changed application set changes the row count: keep the popup fitted.
                self.refit_start_surface(runtime);
                // The rail borrow above painted the open-category fill; this pass only
                // repaints the highlight delta, so the fill is written once.
                if let Err(error) = self.project_start_selection_after_category_fill(runtime) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: start selection after app set change failed (nonfatal): {error:?}"
                    );
                }
                let _ = runtime.redraw(self.surfaces.start);
                if self.surfaces.is_start_flyout_shown() {
                    let _ = runtime.redraw(self.surfaces.start_flyout);
                }
            } else {
                // A failed projection leaves the selection exactly where it was, as it
                // did when the reset/restore ran after the rail borrow.
                self.start_selection = selection_before;
            }
        }
        if changed.windows || changed.workspaces || changed.panels || resynced {
            self.sync_icon_geometry(runtime, &snapshot);
        }
        changed
    }

    /// Projects the changed domains into every panel, redraws them and republishes pager cells.
    /// Returns `false` when projection failed; `stage` names the caller in the diagnostic.
    pub(super) fn project_panels_partial(
        &mut self,
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
        changed: flamewm_shell::runtime::ChangedDomains,
        stage: &str,
    ) -> bool {
        let pressed_slot = self.task_press_target.as_ref().map(|(slot, _)| *slot);
        let scope = async_projection::PanelScope::for_changed(changed);
        let loader = &mut self.icon_loader;
        let icon_caches = &mut self.task_icon_caches;
        let items = crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref());
        let panel_outputs = self.surfaces.panel_outputs();
        // Redraw only needs the handles; keep them instead of cloning the whole
        // (handle, output id) list so the projection can consume the original.
        let redraw_handles: Vec<_> = panel_outputs.iter().map(|(handle, _)| *handle).collect();
        // Runs before the skip checks below, so the cache stays bounded by
        // the current panels even on a skipped walk, which creates no entry.
        icon_caches.retain(|handle, _| redraw_handles.contains(handle));
        // `project_panel_for_changed` is scoped but not separable from this
        // caller: task slots share its `ChangedDomains` with pager/geometry/
        // tray, so the task-cell block can only be skipped by skipping the
        // whole call, and only when task slots are the sole subsystem in
        // scope. Each panel document's retained `TaskCellsKey` covers the
        // window/progress/app inputs `projection_changed.windows` cannot
        // isolate (it is also forced for progress/panel/app ticks in
        // `refresh_dynamic`); the borrowed comparison allocates nothing, and
        // an applications or forced full-settings reprojection still goes
        // through. Every panel must match: a new or reset document has no
        // key and forces the walk.
        let skip_task_cells = scope.task_slots
            && !scope.pager
            && !scope.geometry
            && !scope.tray
            && !changed.applications
            && !self.settings_full_reprojection
            && !redraw_handles.is_empty()
            && redraw_handles.iter().all(|handle| {
                icon_caches
                    .get(handle)
                    .and_then(|cache| cache.cells.as_ref())
                    .is_some_and(|key| key.matches(snapshot, &self.task_progress, pressed_slot))
            });
        // Tray-only ticks (system scope: `scope.tray` alone) still ran the
        // scoped tray pass inside the document walk below even when every
        // panel's retained tray state already matched, and then redrew all
        // handles. Pre-check the same retained equality here: when every
        // walked panel's tray key matches, skip the walk and, with
        // `any_changed` staying false, the redraw entirely. A records-free
        // or unmatched panel forces the walk exactly as before.
        let tray_only = scope.tray && !scope.task_slots && !scope.pager && !scope.geometry;
        let skip_tray = tray_only
            && !changed.applications
            && !self.settings_full_reprojection
            && !redraw_handles.is_empty()
            && async_projection::tray_scope_unchanged(snapshot, &panel_outputs, items, |handle| {
                icon_caches
                    .get(handle)
                    .and_then(|cache| cache.tray.as_ref())
            });
        // Owned key, built only on the change path; committed per document
        // only after the projection below succeeds.
        let committed_key = (!skip_task_cells && scope.task_slots).then(|| {
            async_projection::TaskCellsKey::capture(snapshot, &self.task_progress, pressed_slot)
        });
        let mut any_changed = false;
        let projected: Result<(), flamewm_ui_x11::UiBackendError> = if skip_task_cells || skip_tray
        {
            Ok(())
        } else {
            projection::for_each_panel_record(snapshot, panel_outputs, |handle, view| {
                runtime.with_document(handle, |document| {
                    let changed_flag = async_projection::project_panel_for_changed_reporting(
                        document,
                        view.with_items(items)
                            .with_task_progress(&self.task_progress),
                        loader.as_mut(),
                        icon_caches.entry(handle).or_default(),
                        changed,
                    );
                    if matches!(changed_flag, Ok(true)) {
                        any_changed = true;
                    }
                    changed_flag.map(|_| ())
                })
            })
        };
        if let Err(error) = &projected {
            crate::log_limit::emit(
                "panel projection failed",
                format_args!("flamewm-shell: panel projection failed (stage={stage}): {error:?}"),
            );
            // A failed walk may have written part of a document, and an earlier success left
            // its keys in place. Drop every retained key of the walked documents so the next
            // tick (even one whose inputs match the old key) re-projects instead of skipping.
            for cache in icon_caches.values_mut() {
                cache.cells = None;
                cache.tray = None;
            }
        }
        // Explicit no-write signal: `skip_task_cells` means every panel's
        // retained task-cell key matched, so the document walk above never
        // ran. In a task-slots-only call that walk is the only writer of
        // panel documents, so nothing was written -- certain, not guessed.
        // A walk that does run cannot prove this from here:
        // `project_panel_for_changed_reporting` reports `true` for any
        // task-slot scope even when its sub-pass retained everything, so
        // those calls keep counting and redrawing exactly as before.
        let task_cells_wrote_nothing = skip_task_cells;
        if projected.is_ok() {
            if !task_cells_wrote_nothing {
                flamewm_shell::runtime::projection_counter(
                    flamewm_shell::runtime::ProjectionKind::Partial,
                )
                .increment();
            }
            // Only a pass that actually projected task slots may record the
            // key, and only on success; a tray/pager/geometry-only pass must
            // not mark unprojected task inputs as painted. `icon_caches` was
            // retained to `redraw_handles` above, so its entries are exactly
            // the projected documents. Committed after the projection, never
            // before it.
            if let Some(key) = &committed_key {
                for cache in icon_caches.values_mut() {
                    match cache.cells.as_ref() {
                        Some(retained) if *retained == *key => {}
                        _ => cache.cells = Some(key.clone()),
                    }
                }
            }
            // `project_panel_for_changed` is a no-op when the scope is
            // `none` (no windows/workspaces/system/panels domain), so a
            // redraw would repaint unchanged panel surfaces. Current
            // callers pass a non-empty scope; this gate keeps a future
            // empty-scope caller from forcing a redraw-all. The pager
            // publish below and caller trailing updates are unaffected.
            // A tray-only pass that wrote nothing (`any_changed` false,
            // including the pre-checked walk skip above) likewise repaints
            // nothing; a tray change still redraws every handle as before.
            let scope_none = scope == async_projection::PanelScope::none();
            if !task_cells_wrote_nothing && !scope_none && (!tray_only || any_changed) {
                for handle in &redraw_handles {
                    let _ = runtime.redraw(*handle);
                }
            }
            // Pager cell rects move only with panel geometry and the workspace
            // set. A system/clock/tray-only tick still projects the tray (and
            // paints only if a node value changed), but rewriting the
            // `FLAMEWM_PAGER_CELLS` property plus its XFlush per panel there is
            // pure churn, so publish once and then only on pager-relevant changes.
            if !self.pager_cells_published || changed.panels || changed.workspaces {
                // Retry on a later tick if a panel was not laid out yet.
                self.pager_cells_published = self.publish_pager_cells(runtime);
            }
        }
        projected.is_ok()
    }

    /// F10: panel/display geometry resync. Close popup/quick helper,
    /// sync the placement context BEFORE the next open/projection,
    /// `move_resize` the panel native surface when geometry changed,
    /// then reproject the panel. Returns true when a resync happened.
    /// Pure drift check against a borrowed snapshot; no clone, no mutation.
    pub(super) fn panel_geometry_drifted(
        &self,
        runtime: &SurfaceRuntime,
        snapshot: &ShellSnapshot,
    ) -> bool {
        // A held sync (refused or failed) leaves the placement stale, so the counters below would
        // report drift on every tick. Skip until its inputs change, or until a failure's retry is due.
        if self.surfaces.sync_held(snapshot, std::time::Instant::now()) {
            return false;
        }
        let (display_generation, panels_revision) = self.surfaces.placement_generation();
        snapshot.displays.generation != display_generation
            || snapshot.panels.revision != panels_revision
            || self.surfaces.panel_topology_drifted(snapshot)
            || self.surfaces.panel_native_geometry_drifted(
                runtime,
                (snapshot.displays.generation, snapshot.panels.revision),
            )
    }

    /// Shared recovery for a refused or failed panel sync. A failure can leave
    /// caches keyed by a recycled handle (or a destroyed panel's record), and
    /// handle-only retention would let a pair absent from `panels_before` inherit
    /// the old panel's caches and SNI/clock documents on the next successful sync.
    /// Prune by handle, then invalidate exactly the created pairs; destroy-only
    /// partial syncs keep the remaining caches untouched.
    fn recover_refused_panel_sync(
        &mut self,
        runtime: &mut SurfaceRuntime,
        panels_before: &[(flamewm_ui_x11::SurfaceHandle, flamewm_api::OutputId)],
        scale_only_start_popup: bool,
    ) {
        let live_pairs = self.surfaces.panel_outputs();
        let live: Vec<_> = live_pairs.iter().map(|(handle, _)| *handle).collect();
        self.task_icon_caches
            .retain(|handle, _| live.contains(handle));
        let created: Vec<_> = live_pairs
            .iter()
            .filter(|pair| !panels_before.contains(pair))
            .map(|(handle, _)| *handle)
            .collect();
        if !created.is_empty() {
            self.clock_text_cache.clear();
            self.weather_tray_retry.forget_projection();
            for handle in &created {
                self.task_icon_caches.remove(handle);
            }
            if let Some(tray) = self.tray.as_ref() {
                tray.borrow().forget_panel_documents();
            }
        }
        // The scale-only preserve assumed the sync lands the new placement; a
        // refusal or failure leaves the popup at the stale scale, so fall back
        // to the conservative close.
        if scale_only_start_popup {
            if let Err(error) = self.close_transients(runtime) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: close affected popup failed: {error:?}"
                );
            }
            self.end_start_session();
            self.context_menu = None;
        }
    }

    pub(crate) fn resync_panel_geometry(
        &mut self,
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
    ) -> bool {
        if !self.panel_geometry_drifted(runtime, snapshot) {
            return false;
        }
        let active_popup = self.popup_session.active().cloned();
        // A device-scale-only change (the compositor republished `_FLAMEWM_DEVICE_SCALE`, no snapshot
        // change) re-derives every logical-to-X conversion. An open popup laid out at the old scale
        // cannot be kept, so it must not be preserved by the snapshot checks below.
        let device_scale_changed = self.surfaces.device_scale_changed();
        let preserve_popup = !device_scale_changed
            && active_popup.as_ref().is_some_and(|lease| {
                self.surfaces
                    .popup_context_unchanged(&lease.output, snapshot)
            });
        // Scale-only preserve (Start only): `popup_context_unchanged`
        // rejects on `shell_scale_percent`, losing the session (query,
        // scroll) when the user merely changes the DPI scale percent.
        // Preserve instead when that percent is the sole topology trigger
        // for the lease output: every other output field must match the
        // retained placement exactly, and the panel's edge, logical size
        // and visibility must match too. Panel geometry/window are exempt
        // because the platform derives them from the scale (thickness and
        // floating inset are logical-to-physical at the new percent); the
        // context sync below recomputes them before any refit. Any mixed
        // change (mode, rotation, output geometry, edge, logical size,
        // modes list, ...) keeps the conservative close below.
        let scale_only_start_popup = active_popup.as_ref().is_some_and(|lease| {
            lease.kind == flamewm_shell_core::popup_session::PopupKind::Start
                && !device_scale_changed
                && self.start_open
                && self
                    .surfaces
                    .placement_for_output(&lease.output)
                    .is_some_and(|placement| {
                        let next_output = snapshot
                            .displays
                            .outputs
                            .iter()
                            .find(|output| output.id == lease.output);
                        let next_panel = snapshot
                            .panels
                            .panels
                            .iter()
                            .find(|panel| panel.output == lease.output);
                        match (next_output, next_panel) {
                            (Some(output), Some(panel)) => {
                                output.shell_scale_percent != placement.output.shell_scale_percent
                                    && output.connector == placement.output.connector
                                    && output.edid_identity == placement.output.edid_identity
                                    && output.connected == placement.output.connected
                                    && output.primary == placement.output.primary
                                    && output.geometry == placement.output.geometry
                                    && output.current_mode == placement.output.current_mode
                                    && output.modes == placement.output.modes
                                    && output.rotation == placement.output.rotation
                                    && panel.edge == placement.panel.edge
                                    && panel.logical_size == placement.panel.logical_size
                                    && panel.visible == placement.panel.visible
                            }
                            _ => false,
                        }
                    })
        });
        let preserve_popup = preserve_popup || scale_only_start_popup;
        let untracked_popup_open = active_popup.is_none()
            && (self.surfaces.is_start_group_open()
                || self.surfaces.is_media_open()
                || self.surfaces.is_usage_open()
                || self.context_menu.is_some()
                || self.quick_kind_open.is_some());
        if !preserve_popup {
            // Retire only the popup whose own output context is changing. A
            // global generation bump on another monitor leaves this lease up.
            if let Some(lease) = active_popup.as_ref() {
                if is_quick_popup_kind(&lease.kind) {
                    self.close_quick_control_nonfatal();
                } else if let Err(error) = self.close_transients(runtime) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: close affected popup failed: {error:?}"
                    );
                }
            } else if untracked_popup_open {
                let _ = self.close_transients(runtime);
                self.close_quick_control_nonfatal();
            }
            if untracked_popup_open || active_popup.is_some() {
                self.end_start_session();
                self.context_menu = None;
            }
        }
        // Sync BEFORE next open/projection; refusal keeps old context.
        let panels_before = self.surfaces.panel_outputs();
        // Capture retained tray state keyed by the full (handle, output)
        // pair BEFORE the context sync below can destroy/recreate panels:
        // a handle recycled for a different output during sync must never
        // inherit the old panel's key, and a post-sync cache read could
        // already reflect that recycled handle's fresh cache.
        // Only a retained tray key can be restored below; capturing the
        // `None` entries too would clone every pair's output id for rows
        // the restore loop skips, so keep just the `Some` captures.
        let retained_tray: Vec<_> = panels_before
            .iter()
            .filter_map(|(handle, output)| {
                self.task_icon_caches
                    .get(handle)
                    .and_then(|cache| cache.tray)
                    .map(|state| (*handle, output.clone(), state))
            })
            .collect();
        match self.surfaces.sync_panel_context(runtime, snapshot) {
            Ok(true) => self.surfaces.forget_sync_memo(),
            Ok(false) => {
                crate::log_limit::emit(
                    "panel context sync refused",
                    format_args!(
                        "flamewm-shell: panel context sync refused (missing output/panel)"
                    ),
                );
                self.surfaces.remember_refused_sync(snapshot);
                self.recover_refused_panel_sync(runtime, &panels_before, scale_only_start_popup);
                return false;
            }
            Err(error) => {
                crate::log_limit::emit(
                    "panel surface sync failed",
                    format_args!("flamewm-shell: panel surface sync failed: {error}"),
                );
                self.surfaces
                    .remember_failed_sync(snapshot, std::time::Instant::now());
                self.recover_refused_panel_sync(runtime, &panels_before, scale_only_start_popup);
                return false;
            }
        }
        if preserve_popup {
            if let Some(lease) = active_popup.as_ref() {
                self.popup_session.refresh_target(
                    &lease.output,
                    snapshot.displays.generation,
                    snapshot.panels.revision,
                );
            }
        }
        if let Err(error) = self.surfaces.sync_panel_ui_scale(runtime) {
            crate::log_limit::emit(
                "panel ui scale resync failed",
                format_args!("flamewm-shell: panel ui scale resync failed (nonfatal): {error}"),
            );
        }
        if let Err(error) = self.surfaces.move_panel_to_synced(runtime) {
            crate::log_limit::emit(
                "panel move_resize failed",
                format_args!("flamewm-shell: panel move_resize failed (nonfatal): {error}"),
            );
        }
        // The XShape mask must use the resized native panel's new dimensions.
        self.apply_taskbar_frame(runtime);
        self.apply_taskbar_backdrop(runtime);
        self.settings_projection_pending = true;
        let changed = flamewm_shell::runtime::ChangedDomains {
            panels: true,
            windows: true,
            ..Default::default()
        };
        // The geometry scope of the pass below drops each document's retained
        // task-cells key before projecting, so no stale key survives a resync.
        // The clock node, though, is only rewritten by a full-scope pass or
        // the timer tick: a pure geometry update keeps the retained document
        // (and its clock text), so clearing the cache there would force the
        // next tick to rewrite and redraw every panel even when the
        // displayed time is unchanged. Only a panel created by the context
        // sync above starts from the template with default clock text, so
        // only then must the cached value not suppress the next tick.
        // Compare (output, handle) pairs, not handles alone: a handle
        // recycled for a different output would pass a handle-only
        // `contains` check even though the new panel starts from the
        // template. A pure geometry update keeps every pair, so the tick
        // cadence optimization above is preserved.
        let panels_after = self.surfaces.panel_outputs();
        let created = panels_after
            .iter()
            .any(|pair| !panels_before.contains(pair));
        if created {
            self.clock_text_cache.clear();
            self.weather_tray_retry.forget_projection();
        }
        // The geometry scope below drops each panel's retained status-tray
        // state, but this pass has `scope.tray == false` (`changed.system`
        // is unset), so it writes no tray node. Leaving the key dropped
        // would force the next system tick to rewrite every status-tray
        // node even when the tray state is unchanged. Capture the key for
        // pair-preserved panels and restore it after the pass: their
        // documents survive a resync (reconciliation updates placement in
        // place), and a scale/items/usage change is still caught because
        // `TrayState` carries `scale_bits` and those values, so a restored
        // key only suppresses writes when the next state truly matches.
        self.project_panels_partial(runtime, snapshot, changed, "resync-partial");
        // Restore by the full (handle, output) pair captured before sync:
        // only a pair-preserved panel matches, so a recreated panel whose
        // handle was recycled onto a different output keeps the fresh
        // (dropped-by-geometry) cache the template start requires.
        // Restore into the existing entry only: the projection walk above
        // creates/reuses an entry for every current panel, and a skipped
        // walk leaves the retained entry in place, so a pair-preserved
        // panel always has one. `entry(..).or_default()` here would instead
        // fabricate a fresh cache whose `tray` key claims tray nodes were
        // painted when its icon state was never projected; with no entry,
        // the next tray pass rewrites them.
        for (handle, output) in &panels_after {
            if let Some((_, _, state)) = retained_tray
                .iter()
                .find(|(h, o, _)| h == handle && o == output)
            {
                if let Some(cache) = self.task_icon_caches.get_mut(handle) {
                    cache.tray = Some(*state);
                }
            }
        }
        // Only a panel created above starts from the template with default
        // tray slots. A pure geometry update keeps every (output, handle)
        // pair and its document, so the tray host's applied-state records
        // stay valid and an unchanged tray paints nothing; forgetting them
        // unconditionally would rewrite every slot. A scale change needs
        // no forget either: `project_panel` resets a record whose scale
        // differs. The status-tray retained key the geometry scope dropped
        // was restored above for pair-preserved panels; it is separate from
        // these SNI records, whose equality suppresses writes exactly as
        // the status-tray equality does for its own nodes.
        if created {
            if let Some(tray) = self.tray.as_ref() {
                tray.borrow().forget_panel_documents();
            }
        }
        self.project_tray_panels(runtime);
        if scale_only_start_popup {
            // Both `resync_panel_geometry` callers sit in
            // `refresh_dynamic` above its Start block, so marking the
            // icons stale makes that block run in this same refresh: it
            // recomputes the icon edge from the now-synced lease
            // placement, reprojects rail and flyout (query/scroll kept,
            // because `end_start_session` never ran) and calls
            // `refit_start_surface`, which reapplies the new scale to
            // both Start surfaces and refits them.
            //
            // Deliberately not `reprime_icons_after_source_change`: a
            // scale change is a size change, not a source change, and
            // every icon key already carries the size. The projection
            // cache is keyed `(name, (w, h))` (`icon_cache::cached_image`),
            // task slots re-request in the geometry pass below because
            // `TaskLayout` carries `scale` and per-slot `icon_px` (so
            // `applied_matches` fails), and the tray `TrayState` carries
            // `scale_bits`. Old-size rasters are therefore never reused,
            // while clearing the cache would drop rasters still valid at
            // unchanged sizes (another output's scale). `task_icon_prime_armed`
            // only serves the loader-less startup projection, which this
            // resync is not. Start alone needs this flag because its
            // documents are not projected by `project_panels_partial` and
            // the preserved session leaves no other path to reproject them.
            self.start_icons_stale = true;
        }
        flamewm_debug::emit(
            flamewm_debug::DebugEventId("shell.panel.resync"),
            Duration::from_millis(500),
            || {
                let (generation, revision) = self.surfaces.placement_generation();
                format!(
                    "F10 resync generation={generation} revision={revision} edge={:?}",
                    self.surfaces.panel_edge()
                )
            },
        );
        true
    }

    /// Publishes the desktop layer from the wallpaper settings and installs the taskbar backdrop
    /// for the current opacity and blur.
    pub(super) fn apply_taskbar_backdrop(&mut self, runtime: &mut SurfaceRuntime) {
        let Some(settings) = self.settings_cache.as_ref() else {
            return;
        };
        let (opacity, blur) =
            crate::entry::settings_projection::taskbar_backdrop_percents(settings);
        let source = flamewm_shell::surface_backdrop::desktop_source(
            settings,
            &flamewm_api::paths::workspace_packaged_root(),
        );
        runtime.set_desktop_source(Some(source.clone()));
        let separate = crate::settings_projection::taskbar_items(Some(settings)).separate;
        if let Err(error) =
            self.surfaces
                .apply_panel_backdrop(runtime, Some(&source), opacity, blur, separate)
        {
            crate::log_limit::emit(
                "taskbar backdrop failed",
                format_args!("flamewm-shell: taskbar backdrop failed (nonfatal): {error}"),
            );
        }
    }

    /// Publishes the taskbar dock frame (strut edge and corner radius); a no-op while unchanged.
    pub(super) fn apply_taskbar_frame(&self, runtime: &mut SurfaceRuntime) {
        let Some(settings) = self.settings_cache.as_ref() else {
            return;
        };
        let frame = taskbar_frame(settings);
        if let Err(error) = self.surfaces.apply_dock_frame(runtime, frame) {
            crate::log_limit::emit(
                "panel error passthrough",
                format_args!("flamewm-shell: {error}"),
            );
        }
        if let Err(error) = self
            .surfaces
            .apply_taskbar_enabled(runtime, taskbar_enabled(settings))
        {
            crate::log_limit::emit("taskbar visibility", format_args!("flamewm-shell: {error}"));
        }
        if let Err(error) = self.surfaces.apply_taskbar_gradient(runtime, settings) {
            crate::log_limit::emit("taskbar gradient", format_args!("flamewm-shell: {error}"));
        }
    }
}

/// Whether a workspace change must close the open popups.
fn workspace_change_dismisses(switched: bool, popup_open: bool) -> bool {
    switched && popup_open
}

#[cfg(test)]
mod tests {
    #[test]
    fn panel_projection_needed_true_for_system_only_change() {
        let changed = flamewm_shell::runtime::ChangedDomains {
            system: true,
            ..Default::default()
        };
        assert!(super::panel_projection_needed(changed, false));
        assert!(super::panel_projection_needed(changed, true));
    }

    #[test]
    fn panel_projection_needed_panels_only_when_not_resynced() {
        let changed = flamewm_shell::runtime::ChangedDomains {
            panels: true,
            ..Default::default()
        };
        assert!(super::panel_projection_needed(changed, false));
        assert!(!super::panel_projection_needed(changed, true));
    }

    #[test]
    fn panel_projection_needed_false_without_projection_domains() {
        let changed = flamewm_shell::runtime::ChangedDomains {
            applications: true,
            ..Default::default()
        };
        assert!(!super::panel_projection_needed(changed, false));
    }

    #[test]
    fn pager_cell_rect_follows_panel_resize_scale() {
        // Panel origin at (0, 1000) on a 1080 px output: 44 px bar at 100%,
        // 55 px bar at 125%. Cell 1 sits at window y=6 in both cases.
        let origin = (0.0, 1000.0);
        assert_eq!(
            super::pager_cell_window_rect((1166.0, 1006.0, 22.0, 16.0), origin),
            [1166, 6, 22, 16]
        );
        // 125% layout: cell y and height scale by 1.25, rounded.
        assert_eq!(
            super::pager_cell_window_rect((1457.5, 1007.5, 27.5, 20.0), origin),
            [1458, 8, 28, 20]
        );
        // Negative offset clamps to zero.
        assert_eq!(
            super::pager_cell_window_rect((5.0, 990.0, 10.0, 10.0), origin),
            [5, 0, 10, 10]
        );
    }

    #[test]
    fn workspace_switch_closes_an_open_popup() {
        assert!(super::workspace_change_dismisses(true, true));
        assert!(!super::workspace_change_dismisses(true, false));
        assert!(!super::workspace_change_dismisses(false, true));
    }
}
