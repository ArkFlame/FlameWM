//! Icon loader wake and drain, dependent-surface icon geometry.

use super::*;

impl ShellLoop {
    pub(crate) fn ensure_loader(&mut self) {
        if self.icon_loader.is_some() {
            return;
        }
        // A failed spawn is retried at most once per 2 s; the first attempt is immediate.
        let now = Instant::now();
        if self.icon_loader_retry_at.is_some_and(|at| now < at) {
            return;
        }
        let theme =
            crate::entry::settings_projection::icon_theme_name(self.settings_cache.as_ref());
        self.icon_loader = IconLoader::spawn(self.loader_root.clone(), theme);
        self.icon_loader_retry_at = match self.icon_loader {
            Some(_) => None,
            None => Some(now + Duration::from_secs(2)),
        };
    }

    /// Canonical `IconService` wake FD for the reactor loop. Ensures the
    /// loader exists (single owner) and returns the service descriptor;
    /// the reactor only wakes on it, `drain_icons` drains on the tick.
    /// `None` when the loader worker could not be created.
    pub(crate) fn icon_wake_fd(&mut self) -> Option<std::os::unix::io::RawFd> {
        self.ensure_loader();
        self.icon_loader.as_ref().map(IconLoader::wake_fd)
    }

    /// FD wake path: drain the wake pipe only. Result payloads stay queued
    /// for the tick (`drain_icons`), which owns document mutation. Returns
    /// `false` once the worker's write end is gone (EOF), so the reactor can
    /// unregister the fd instead of spinning on a permanently readable pipe.
    pub(crate) fn drain_icons_pending(&mut self) -> bool {
        self.ensure_loader();
        self.icon_loader
            .as_ref()
            .is_some_and(crate::icon_loader::IconLoader::wake_drain)
    }

    pub(crate) fn drain_icons(&mut self, runtime: &mut SurfaceRuntime) {
        self.ensure_loader();
        let results = self
            .icon_loader
            .as_mut()
            .map(IconLoader::drain_ready)
            .unwrap_or_default();
        let loader = self.icon_loader.as_ref();
        if loader.map_or(0, |l| l.queue_full_drops) > 0 || loader.map_or(0, |l| l.stale_drops) > 0 {
            if let Some(loader) = self.icon_loader.as_ref() {
                async_projection::note_loader_stats(loader);
            }
        }
        if results.is_empty() {
            self.pump_icon_prefetch();
            return;
        }
        let mut dirty_panels = Vec::new();
        let mut need_submenu = false;
        // Each panel projects its own task-icon edges; only panels at this result's edge may
        // take it (no cross-scale paint). Tray slots use the tray edge.
        // Per-slot edges come from the retained post-layout device rects of
        // the slot icon nodes (the same source `sync_icon_geometry` reads):
        // snapped width `round(far) - round(origin)` in device px. Height is
        // deliberately not gated: the icon box is square in both orientations
        // (CSS `.task-slot-icon` 25x25, vertical rules only resize the slot,
        // and metrics size it `(icon, icon)` from one even edge), so snapped
        // height can differ from snapped width by at most the 1 px origin
        // rounding when `edge * scale` is fractional. No square request can
        // match both dims in that cell, and `apply_task_icon_result` only
        // accepts `(px, px)` requests, so a height gate would blank the icon
        // permanently instead of forcing a corrective re-request. A slot
        // with no retained rect keeps its previously published edge, else
        // the single output-scale fallback. Published edges are stored on
        // the panel's task-icon cache so the next projection requests at
        // the exact per-slot size.
        //
        // Audit of the other icon targets sharing this drain (V25-06u): the
        // 25-based fallback above never sizes them. `dependent_surface`
        // routes only `TaskSlot`/`TraySlot` to `DependentSurface::Panel`
        // (the only branch gated on `panel_edges`); tray slots gate on
        // `tray_host::icon_device_px()` (17 CSS px × taskbar factor, matching
        // `.tray-button img`), not this fallback. `LauncherSlot`,
        // `StartSlot`, `DockSlot` and `SwitcherRow` take their own branches
        // below with no edge gate and apply at `res.width` as requested:
        // launcher requests 20 (its `ICON_SIZE`, matching `.launcher-row
        // img` 20x20), start requests 20 (matching `.start-app img` 20x20),
        // dock requests `settings.icon_size * scale`, and switcher requests
        // `SWITCHER_ICON_PX` (20). Gating any of them on the task-slot edge
        // here would blank them permanently, since no re-request at another
        // size originates in this drain.
        let panel_edges: Vec<(
            flamewm_ui_x11::SurfaceHandle,
            u32,
            [u32; crate::projection::PanelView::TASK_SLOT_IDS.len()],
            u32,
        )> = {
            let snapshot = self.shell.snapshot();
            self.surfaces
                .panel_outputs()
                .into_iter()
                .map(|(handle, output_id)| {
                    let output = snapshot
                        .displays
                        .outputs
                        .iter()
                        .find(|output| output.id == output_id);
                    let fallback = projection::task_icon_device_px(output);
                    let tray_edge = flamewm_shell::tray_host::icon_device_px(
                        flamewm_shell::runtime::panel_ui_scale(
                            output.map_or(100, |output| output.shell_scale_percent),
                        ),
                    );
                    let mut edges = self.task_icon_caches.get(&handle).map_or(
                        [0; crate::projection::PanelView::TASK_SLOT_IDS.len()],
                        |cache| cache.icon_edges,
                    );
                    for (slot, root) in crate::projection::PanelView::TASK_SLOT_IDS
                        .iter()
                        .enumerate()
                    {
                        if let Some(rect) =
                            runtime.node_device_rect_by_id(handle, &format!("{root}-icon"))
                        {
                            let snapped = (rect.x + rect.width).round() - rect.x.round();
                            if snapped.is_finite() && snapped > 0.0 {
                                edges[slot] = snapped as u32;
                            }
                        }
                        if edges[slot] == 0 {
                            edges[slot] = fallback;
                        }
                    }
                    if let Some(cache) = self.task_icon_caches.get_mut(&handle) {
                        cache.icon_edges = edges;
                    }
                    (handle, fallback, edges, tray_edge)
                })
                .collect()
        };
        for res in results {
            let Some(raster) = res.raster else { continue };
            let image = async_projection::IconRaster::from(raster);
            // Cache at the drawn request edge, never the source raster's own
            // (possibly larger) dimensions; the node paints at res.width x res.height.
            async_projection::note_icon_result(&res.name, res.width, res.height, image.clone());
            // Background prefetch fills the cache only; no node or surface is bound to it.
            if res.target == crate::icon_loader::START_PREFETCH_TARGET {
                continue;
            }
            let surface = match res.target {
                IconTarget::StartSlot(_) if !self.start_open => {
                    // Not painted: the node keeps its placeholder, so the binding must not claim it.
                    async_projection::forget_binding(res.target, res.width, res.height);
                    continue;
                }
                target => IconLoader::dependent_surface(target),
            };
            let apply = |document: &mut flamewm_ui_x11::UiDocumentView<'_>| {
                async_projection::apply_icon_result(
                    document,
                    res.target,
                    &res.name,
                    res.width,
                    res.height,
                    res.generation,
                    image.clone(),
                )
            };
            match surface {
                DependentSurface::Panel => {
                    for (handle, task_edge, slot_edges, tray_edge) in &panel_edges {
                        // Tray slots project at the tray edge, not the task-slot edge.
                        // Task slots gate on their own snapped per-slot edge.
                        // The `_` arm is unreachable: `dependent_surface` routes only
                        // task/tray slots to `Panel`, and every other target is handled
                        // by its own branch below at its separately requested size.
                        // It keeps the task edge only as a safe fallback if a new
                        // panel target is ever added without its own edge.
                        let edge = match res.target {
                            IconTarget::TraySlot(_) => *tray_edge,
                            IconTarget::TaskSlot(slot) => slot_edges
                                .get(usize::from(slot))
                                .copied()
                                .unwrap_or(*task_edge),
                            _ => *task_edge,
                        };
                        if edge != res.width {
                            continue;
                        }
                        let applied = runtime.with_document(*handle, |document| {
                            if let IconTarget::TaskSlot(slot) = res.target {
                                return match self.task_icon_caches.get(handle) {
                                    Some(cache) => cache.apply_task_icon_result(
                                        document,
                                        slot,
                                        &res.name,
                                        (res.width, res.height),
                                        res.generation,
                                        image.clone(),
                                    ),
                                    None => Ok(false),
                                };
                            }
                            if apply(document)? {
                                Ok(true)
                            } else {
                                // Tray slots request and bind square at the tray edge.
                                async_projection::apply_cached_binding(
                                    document, res.target, edge, edge,
                                )
                            }
                        });
                        if matches!(applied, Ok(true)) {
                            // This panel's tray node now shows the completed raster, so its
                            // cached-raster record for the slot no longer describes the node.
                            if let (IconTarget::TraySlot(slot), Some(tray)) =
                                (res.target, self.tray.as_ref())
                            {
                                tray.borrow()
                                    .forget_named_slot_record(*handle, usize::from(slot));
                            }
                        }
                        if matches!(applied, Ok(true)) && !dirty_panels.contains(handle) {
                            dirty_panels.push(*handle);
                        }
                    }
                }
                DependentSurface::Dock => {
                    if let Some(surface) = self.dock_surface {
                        if matches!(runtime.with_document(surface, apply), Ok(true)) {
                            let _ = runtime.redraw(surface);
                        }
                    }
                }
                DependentSurface::DockPreview => {
                    if let Some(surface) = self.dock_preview {
                        if matches!(runtime.with_document(surface, apply), Ok(true)) {
                            let _ = runtime.redraw(surface);
                        }
                    }
                }
                DependentSurface::Switcher => {
                    for surface in self.switcher.surfaces() {
                        if matches!(runtime.with_document(surface, apply), Ok(true)) {
                            let _ = runtime.redraw(surface);
                        }
                    }
                }
                DependentSurface::Start => {
                    let applied = runtime.with_document(self.surfaces.start_flyout, |document| {
                        if apply(document)? {
                            Ok(true)
                        } else {
                            // A reply stale by epoch (category/rebuild) is dropped, but its raster is
                            // cached: repaint the bound row now rather than leave the placeholder.
                            async_projection::apply_cached_binding(
                                document, res.target, res.width, res.height,
                            )
                        }
                    });
                    if matches!(applied, Ok(true)) {
                        need_submenu = true;
                    }
                }
                DependentSurface::Launcher => {
                    let applied = runtime.with_document(self.surfaces.launcher, |document| {
                        if async_projection::apply_icon_result(
                            document,
                            res.target,
                            &res.name,
                            res.width,
                            res.height,
                            res.generation,
                            image.clone(),
                        )? {
                            Ok(true)
                        } else {
                            // Typing bumps the launcher epoch, so a reply for a row that is
                            // still visible lands stale. The raster is cached; repaint the
                            // bound row now instead of leaving its placeholder until the next
                            // projection.
                            async_projection::apply_cached_binding(
                                document, res.target, res.width, res.height,
                            )
                        }
                    });
                    if matches!(applied, Ok(true)) {
                        let _ = runtime.redraw(self.surfaces.launcher);
                    }
                }
            }
        }
        // Runs after this tick's results so the cache clear below also drops rasters applied
        // above from the old index. A tick with no swap costs one atomic load.
        if self
            .icon_loader
            .as_mut()
            .is_some_and(IconLoader::observe_index_change)
        {
            // An index swap changes what a name resolves to, so tray records cached
            // under the old resolution must be demoted too.
            self.reprime_icons_after_source_change(true);
        }
        for handle in dirty_panels {
            let _ = runtime.redraw(handle);
        }
        if need_submenu {
            let _ = runtime.redraw(self.surfaces.start_flyout);
        }
        self.pump_icon_prefetch();
    }

    /// Sends the next background Start icon once the prefetch slot is free. Runs after this tick's
    /// results are cached, so a name shared by two rows is never requested twice.
    fn pump_icon_prefetch(&mut self) {
        if let Some(loader) = self.icon_loader.as_mut() {
            async_projection::pump_start_prefetch(loader);
        }
    }

    /// Single owner of the icon re-request sequence after the icon source changes
    /// (theme switch or index swap): drop caller-side rasters, arm task re-priming,
    /// and mark Start stale. `forget_tray` additionally demotes tray `NamedCached`
    /// records when an index swap changes what a name resolves to; a theme switch
    /// leaves them because the named path re-resolves by name under a new key.
    /// The three mutations are sequential on this thread with no callback between
    /// them, so their relative order is not observable; the canonical order below
    /// matches the original index-swap site.
    /// A scale change is not a source change and does not come here: size is part
    /// of every icon key, so `resync_panel_geometry` only marks Start stale.
    pub(crate) fn reprime_icons_after_source_change(&mut self, forget_tray: bool) {
        if forget_tray {
            if let Some(tray) = self.tray.as_ref() {
                tray.borrow().forget_named_cached_records();
            }
        }
        async_projection::invalidate_icon_cache();
        self.task_icon_prime_armed = true;
        self.start_icons_stale = true;
    }

    /// Publishes `_NET_WM_ICON_GEOMETRY` on each task slot's client window
    /// from the slot's retained root-space rect. Called only after a layout
    /// or task change; the tracker writes and clears just the deltas.
    pub(crate) fn sync_icon_geometry(
        &mut self,
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
    ) {
        let panels = self.surfaces.panel_outputs();
        let workspace = snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index);
        // Set-like membership tracker: one panel surface per output, resolved
        // before the slot walk instead of a linear find for every slot.
        let mut panel_membership: std::collections::HashMap<
            flamewm_api::OutputId,
            flamewm_ui_x11::SurfaceHandle,
        > = std::collections::HashMap::with_capacity(panels.len());
        for (panel, output) in &panels {
            // `panel_outputs` is primary first: keep the first surface, as the
            // previous per-slot `find` did when an output had more than one.
            panel_membership.entry(output.clone()).or_insert(*panel);
        }
        // Slot windows only: the publisher reads no visual state, so this skips the
        // per-entry id/icon clones and the application lookup.
        let output_slots: Vec<_> = panels
            .iter()
            .map(|(_, output)| {
                let slots = flamewm_shell_core::task_slot_windows_on_output_and_workspace(
                    &snapshot.panels,
                    &snapshot.windows,
                    crate::settings_projection::task_listing_output(Some(output)),
                    workspace,
                );
                (output.clone(), slots)
            })
            .collect();
        let slot_ids = crate::projection::PanelView::TASK_SLOT_IDS;
        let desired =
            icon_geometry::desired_output_slot_geometry(&output_slots, |output, index| {
                let node = *slot_ids.get(index)?;
                let panel = *panel_membership.get(output)?;
                runtime
                    .node_device_rect_by_id(panel, node)
                    .map(|rect| (rect.x, rect.y, rect.width, rect.height))
            });
        let mut sink = RuntimeIconGeometrySink { runtime };
        self.icon_geometry.sync(&desired, &mut sink);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stale_start_icons_project_once_while_open() {
        // A theme change projects the open Start once; later unrelated refreshes do not.
        let mut stale = true;
        let mut projections = 0;
        for applications_changed in [false, false, true, false] {
            if super::start_icon_refresh_due(&mut stale, applications_changed, true) {
                projections += 1;
            }
        }
        assert_eq!(
            projections, 2,
            "one theme projection plus one app-set projection"
        );
        assert!(!stale, "the theme refresh consumes the stale flag");

        // A hidden Start keeps the flag until it is next projected on open.
        let mut hidden_stale = true;
        assert!(!super::start_icon_refresh_due(
            &mut hidden_stale,
            true,
            false
        ));
        assert!(hidden_stale);
    }

    #[test]
    fn icon_geometry_slot_ids_match_the_shared_slot_table() {
        let ids = crate::projection::PanelView::TASK_SLOT_IDS;
        assert_eq!(ids.len(), crate::async_projection::TASK_SLOT_COUNT);
        for (index, id) in ids.iter().enumerate() {
            assert_eq!(*id, format!("task-slot-{}", index + 1));
        }
    }
}
