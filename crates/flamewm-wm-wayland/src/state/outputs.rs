use super::*;
use flamewm_space::Scale;

/// Index into `output_handles` for connector `name`.
///
/// `layout_outputs` is the borrowed name row cached next to the handle row. The DRM producer puts
/// the primary in both rows at index zero; `debug_outputs` and `virtual_output` put it only in the
/// name row. The offset must come from the row lengths, never from `names.first() == primary`: that
/// also holds for DRM, where the first handle is the primary and the offset is zero. Rows of equal
/// length map one-to-one; a one-row surplus in names is the debug/virtual primary seed. A removed
/// or reordered output fails the bounds check and falls back to the primary.
fn cached_output_index(names: &[String], handles: usize, name: &str) -> Option<usize> {
    let offset = names.len().saturating_sub(handles);
    names
        .iter()
        .position(|candidate| candidate == name)
        .and_then(|index| index.checked_sub(offset))
        .filter(|&index| index < handles)
}

/// Retain the currently reported primary when the framebuffer anchor moves. A saved
/// preference that is still connected already supplies a stable primary.
fn primary_to_preserve<'a>(
    preferred: Option<&str>,
    anchor: &'a str,
    connected: &[String],
) -> Option<&'a str> {
    let preferred_connected = preferred.is_some_and(|name| connected.iter().any(|n| n == name));
    (!preferred_connected && connected.iter().any(|name| name == anchor)).then_some(anchor)
}

/// Pointer after a layout change. Uses the same layout-aware clamp as pointer motion, so a point on
/// any output (secondary or at a negative origin) stays put. Only a point outside the whole layout
/// moves, to the nearest pixel on it. With no stored layout the primary output is the layout.
pub(crate) fn pointer_after_reflow(
    pointer: (f64, f64),
    stored: &[Rect],
    primary: Rect,
) -> (f64, f64) {
    let primary = [primary];
    let layout = crate::output_layout::pointer_layout(stored, &primary);
    crate::output_layout::clamp_point_to_layout(pointer.0, pointer.1, layout)
}

impl State {
    /// Makes the output at the layout origin the compositor's own one, when a monitor sits there.
    /// Each output renders the layout relocated by its own origin, so a free-form layout with no
    /// monitor at (0, 0) keeps the current anchor and its layout coordinates. The user's chosen
    /// primary screen is kept separately and is not changed.
    pub(crate) fn anchor_to_origin(&mut self) {
        // The compositor's own size follows its layout row even when the anchor does not move.
        self.sync_anchor_size();
        let Some(index) = self
            .pointer_layout
            .iter()
            .position(|rect| rect.x == 0 && rect.y == 0)
        else {
            return;
        };
        // Resolve by the name row, not `output_handles[index]`: the debug and virtual producers keep
        // the primary in the name row only, so the handle row is one shorter and the index would name
        // the wrong output. The DRM rows agree, so the result is unchanged there.
        let Some(name) = self.layout_outputs.get(index) else {
            return;
        };
        let output = self.output_handle(name);
        if output == self.output {
            return;
        }
        // The framebuffer anchor may move when the layout is swapped. Preserve the
        // previously reported default primary until the user explicitly changes it.
        // Otherwise the native snapshot changes primary as a side effect of the move.
        if let Some(primary) = primary_to_preserve(
            self.preferred_primary.as_deref(),
            &self.primary_name,
            &self.layout_outputs,
        ) {
            self.preferred_primary = Some(primary.to_owned());
        }
        let rect = self.pointer_layout[index];
        self.adopt_anchor(output, (rect.w, rect.h));
    }

    /// Sets `output_size` to the anchor's row in the layout, the logical size the pointer grid uses.
    /// A row-less anchor (no mode yet) keeps the size it has.
    fn sync_anchor_size(&mut self) {
        let Some(index) = self
            .layout_outputs
            .iter()
            .position(|name| *name == self.primary_name)
        else {
            return;
        };
        let Some(&rect) = self.pointer_layout.get(index) else {
            return;
        };
        if self.output_size.w != rect.w || self.output_size.h != rect.h {
            self.output_size = (rect.w, rect.h).into();
            self.bump_stamp_generation();
        }
    }

    /// Switches the compositor's own output to `output` of logical `size`.
    pub(crate) fn adopt_anchor(&mut self, output: smithay::output::Output, size: (i32, i32)) {
        self.primary_name = output.name();
        self.output = output;
        self.output_size = size.into();
        self.model.set_primary_output(&self.primary_name);
        self.bump_stamp_generation();
    }

    /// Makes the named connector the output the shell reports as primary. The compositor's own
    /// framebuffer stays at the layout origin; only the reported choice and its saved flag move.
    pub(crate) fn set_preferred_primary(&mut self, connector: &str) -> Result<(), &'static str> {
        if !self.drm_layout_initialized {
            return Err("the display layout is not ready yet");
        }
        if !self.layout_outputs.iter().any(|name| name == connector) {
            return Err("the chosen monitor is no longer connected");
        }
        if self.preferred_primary.as_deref() == Some(connector) {
            return Ok(());
        }
        self.preferred_primary = Some(connector.to_owned());
        self.bump_stamp_generation();
        self.request_full_redraw();
        Ok(())
    }

    /// Apply a complete logical arrangement to native outputs. Validate the entire set before
    /// changing any output so a hotplug cannot leave a partially moved layout. On refusal the
    /// reason says which check failed.
    pub(crate) fn set_output_arrangement(
        &mut self,
        placements: &[flamewm_api::display::OutputPlacement],
    ) -> Result<(), &'static str> {
        const STALE: &str = "the monitor set changed; refresh the layout and try again";
        if !self.drm_layout_initialized
            || placements.len() != self.layout_outputs.len()
            || self.output_handles.len() != self.layout_outputs.len()
            || self.pointer_layout.len() != self.layout_outputs.len()
        {
            return Err(STALE);
        }
        let mut layout = Vec::with_capacity(self.layout_outputs.len());
        for (index, name) in self.layout_outputs.iter().enumerate() {
            let id = flamewm_api::OutputId::new(crate::output_layout::connector_output_key(name));
            let Some(placement) = placements.iter().find(|placement| placement.output == id) else {
                return Err(STALE);
            };
            let old = self.pointer_layout[index];
            if placement.x < 0
                || placement.y < 0
                || placement.x.checked_add(old.w).is_none()
                || placement.y.checked_add(old.h).is_none()
            {
                return Err("a monitor position is outside the supported range");
            }
            let output = self.output_handle(name);
            if output.name() != *name {
                return Err(STALE);
            }
            let new = Rect::new(placement.x, placement.y, old.w, old.h);
            layout.push((name.clone(), output, old, new));
        }
        // The command may have waited in the queue while an output changed mode or scale.
        // Validate against the current logical sizes before changing the pointer or any output.
        let new_layout: Vec<_> = layout.iter().map(|(_, _, _, new)| *new).collect();
        // Free-form layouts are accepted: any connected, non-overlapping set whose top and left
        // edges each have a monitor. No single monitor has to sit exactly at (0, 0).
        if !crate::output_layout::valid_arrangement(&new_layout) {
            return Err(
                "the monitors must form one connected layout without overlap, starting at the top-left",
            );
        }
        let windows: Vec<_> = self
            .model
            .managed()
            .iter()
            .map(|window| {
                let name = self.window_output_name(window.id);
                let old = self.output_rect_on(name);
                (window.id, name.to_owned(), old)
            })
            .collect();
        let (px, py) = crate::output_layout::remap_pointer(
            &self.pointer_layout,
            &new_layout,
            (self.pointer.x, self.pointer.y),
        );
        self.pointer = (px, py).into();
        self.raw_pointer = self.pointer;
        self.pointer_hit = None;
        for (_, output, _, new) in &layout {
            output.change_current_state(None, None, None, Some((new.x, new.y).into()));
        }
        self.pointer_layout = new_layout;
        self.anchor_to_origin();
        self.bump_stamp_generation();
        self.resize_lock_surfaces();
        self.mark_layer_layout_dirty();
        let mut relocated = Vec::new();
        for (id, name, old) in windows {
            if let Some((_, _, _, new)) = layout.iter().find(|(output, _, _, _)| *output == name)
                && self.model.reflow_with_output(id, old, *new)
            {
                relocated.push(id);
            }
        }
        self.reflow_if_work_area_changed();
        for id in relocated {
            self.apply_geometry(id);
        }
        self.refresh_window_outputs();
        self.request_full_redraw();
        Ok(())
    }

    /// Bounds a dragged window may roam in: the whole output layout, so a move can cross onto a
    /// secondary output. With no stored layout it is the primary output.
    pub(crate) fn move_bounds(&self) -> Rect {
        crate::output_layout::layout_bounds(&self.pointer_layout)
            .unwrap_or_else(|| self.output_rect())
    }

    pub fn output_rect(&self) -> Rect {
        let origin = self.output.current_location();
        Rect::new(origin.x, origin.y, self.output_size.w, self.output_size.h)
    }

    /// Borrowed name of the output a surface sits on, or the primary output when it is not mapped.
    /// Allocates nothing; per-commit callers use this and own a `String` only when they must.
    pub fn output_name_ref(&self, surface: &WlSurface) -> &str {
        let key = smithay::reexports::wayland_server::Resource::id(surface);
        self.surface_outputs
            .output_of(&key)
            .unwrap_or(self.primary_name.as_str())
    }

    /// Owned name of the output a surface sits on, or the primary output when it is not mapped.
    pub fn output_name_of(&self, surface: &WlSurface) -> String {
        self.output_name_ref(surface).to_owned()
    }

    /// Borrowed handle for a connector name, primary included.
    ///
    /// The primary short-circuits to the compositor output. Secondary names resolve against the
    /// cached `layout_outputs` row by name with the row-length offset, so no `Output::name`
    /// allocation happens on the commit path and neither a primary seed (debug/virtual) nor a
    /// primary-in-both-rows layout (DRM) can shift the handle.
    pub(crate) fn output_handle_ref(&self, name: &str) -> &Output {
        if name == self.primary_name {
            return &self.output;
        }
        cached_output_index(&self.layout_outputs, self.output_handles.len(), name)
            .and_then(|index| self.output_handles.get(index))
            .unwrap_or(&self.output)
    }

    /// Output handle for a connector name; the primary output when the name is not driven.
    pub fn output_handle(&self, name: &str) -> Output {
        self.output_handle_ref(name).clone()
    }

    /// Output handle a surface sits on, the primary output when unmapped.
    pub fn output_handle_of(&self, surface: &WlSurface) -> Output {
        let key = smithay::reexports::wayland_server::Resource::id(surface);
        self.surface_outputs.output_of(&key).map_or_else(
            || self.output.clone(),
            |name| self.output_handle_ref(name).clone(),
        )
    }

    /// Records the output a surface sits on. Sends `wl_surface.leave` on the output it left and
    /// `wl_surface.enter` on the new one; smithay tracks each output's surfaces, so repeats are no-ops.
    pub fn set_surface_output(&mut self, surface: &WlSurface, name: String) {
        let key = smithay::reexports::wayland_server::Resource::id(surface);
        match self.surface_outputs.output_of(&key) {
            // Already homed here: smithay's enter/leave tracking is a set, so the repeated enter
            // and the unchanged assignment are no-ops.
            Some(previous) if previous == name.as_str() => return,
            Some(previous) => self.output_handle(previous).leave(surface),
            None => {}
        }
        self.output_handle(&name).enter(surface);
        self.surface_outputs.assign(key, name);
    }

    /// Drops a surface's output entry, leaving the output it was on.
    pub fn forget_surface_output(&mut self, surface: &WlSurface) {
        self.output_handle_of(surface).leave(surface);
        let key = smithay::reexports::wayland_server::Resource::id(surface);
        self.surface_outputs.remove(&key);
    }

    /// Drops output entries for surfaces whose client is gone.
    ///
    /// Precedent: `.vendor/smithay-master/src/desktop/space/mod.rs:427` prunes dead elements on
    /// `refresh`, and `.vendor/cosmic-epoch/cosmic-comp/src/shell/mod.rs:1675` and `:2763` keep
    /// only live surfaces in long-lived collections. A destroyed `wl_surface` can no longer be
    /// resolved by id, so one sweep per paint bounds this map to live surfaces.
    pub fn prune_dead_surface_outputs(&mut self) {
        use smithay::reexports::wayland_server::Resource as _;
        // Nothing to sweep: skip the display handle clone and the (empty) retain pass.
        if self.surface_outputs.is_empty() {
            return;
        }
        let display = self.display.clone();
        self.surface_outputs.retain_keys(|key| {
            WlSurface::from_id(&display, key.clone()).is_ok_and(|s| s.is_alive())
        });
    }

    /// Leaves every surface on a removed output and moves its layer surfaces to the primary output's
    /// layer map, so their panels keep their exclusive zone on the output that is still present.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))] // called only by the drm output sync
    pub(crate) fn retire_output(&mut self, out: &Output) {
        let name = out.name();
        let homes: Vec<(WlSurface, String)> = self
            .toplevels
            .iter()
            .map(|(_, top)| {
                (
                    top.wl_surface().clone(),
                    self.output_name_of(top.wl_surface()),
                )
            })
            .collect();
        for wl in crate::output_layout::homed_on(&homes, &name) {
            out.leave(&wl);
        }
        // Popups are dismissed before their roots move: a popup hangs off a window or a layer surface
        // (nested popups included, via PopupManager's tree walk), and is dismissed when either it or its
        // root is still tagged with the removed output. A popup of a window that moved earlier keeps a
        // stale tag, so checking the popup's own tag as well closes that leak. Choice: dismiss with
        // `send_popup_done`, the primitive smithay uses to close a popup (`.vendor/smithay-master/src/
        // desktop/wayland/popup/mod.rs:78`); KWin is not vendored, so no KWin precedent is cited.
        let layers: Vec<smithay::desktop::LayerSurface> =
            layer_map_for_output(out).layers().cloned().collect();
        let roots: Vec<WlSurface> = self
            .toplevels
            .iter()
            .map(|(_, top)| top.wl_surface().clone())
            .chain(
                self.x11
                    .iter()
                    .filter_map(|(_, window)| window.wl_surface()),
            )
            .chain(layers.iter().map(|layer| layer.wl_surface().clone()))
            .collect();
        let mut popups = Vec::new();
        for root in &roots {
            let root_output = self.output_name_of(root);
            for (popup, _) in PopupManager::popups_for_surface(root) {
                if let PopupKind::Xdg(xdg) = popup {
                    let popup_output = self.output_name_of(xdg.wl_surface());
                    popups.push((xdg, popup_output, root_output.clone()));
                }
            }
        }
        for xdg in crate::output_layout::popups_to_dismiss(popups, &name) {
            xdg.send_popup_done();
            out.leave(xdg.wl_surface());
            let key = smithay::reexports::wayland_server::Resource::id(xdg.wl_surface());
            self.surface_outputs.remove(&key);
        }
        // Re-home the layer surfaces first so the primary work area already reserves their
        // exclusive zones when the windows below are fitted to it.
        let primary = self.output.clone();
        let primary_name = self.primary_name.clone();
        for layer in layers {
            layer_map_for_output(out).unmap_layer(&layer);
            // A refused map leaves the layer in no map: its tag still moves to the primary, and the
            // log names the surface so the lost panel is visible rather than silent.
            if let Err(error) = layer_map_for_output(&primary).map_layer(&layer) {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: layer surface {} left unmapped after {name} was removed: {error}",
                    layer.namespace()
                );
            }
            self.set_surface_output(layer.wl_surface(), primary_name.clone());
        }
        // Windows homed on the removed output move onto the primary work area, keeping their offset
        // from the removed output.
        let removed = self.output_rect_on(&name);
        let work = self.work_area();
        // A fullscreen window on the removed output is shown over the surviving primary output, not
        // migrated: a migrated rect keeps the removed output's size and overhangs a smaller primary.
        let fallback_full = self.output_rect();
        // Toplevels are picked by where they are drawn, as `refresh_window_outputs` homes them: a stale
        // surface tag must not leave a window on the removed output with coordinates nothing shows.
        let centre_on_removed = |rect: Rect| {
            let centre_x = f64::from(rect.x) + f64::from(rect.w) / 2.0;
            let centre_y = f64::from(rect.y) + f64::from(rect.h) / 2.0;
            removed.contains(centre_x, centre_y)
        };
        let mut moved: Vec<WindowId> = self
            .toplevels
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| {
                self.model
                    .get(*id)
                    .is_some_and(|window| centre_on_removed(window.rect))
            })
            .collect();
        // X11 windows are placed by geometry and carry no output tag (`output_name_of` reads them as
        // primary), so the toplevel filter never sees them: one whose centre sits on the removed
        // output is left and moved like a toplevel.
        for (id, window) in &self.x11 {
            let Some(rect) = self.model.get(*id).map(|w| w.rect) else {
                continue;
            };
            let centre_x = f64::from(rect.x) + f64::from(rect.w) / 2.0;
            let centre_y = f64::from(rect.y) + f64::from(rect.h) / 2.0;
            if removed.contains(centre_x, centre_y) {
                if let Some(surface) = window.wl_surface() {
                    out.leave(&surface);
                }
                moved.push(*id);
            }
        }
        let mut ended_grab = false;
        for id in &moved {
            // A maximized or snapped window must take the surviving work area's size, not keep the
            // removed output's (migrate_rect preserves w and h and would overflow a smaller primary).
            let placed = self.model.get(*id).map(|w| (w.mode, w.rect));
            // A floating restore rect is held in the removed output's coordinates: leaving
            // fullscreen or maximize would land the window off every live output.
            if let Some(window) = self.model.get_mut(*id) {
                for (mode, rect) in [
                    (Mode::Normal, &mut window.restore),
                    (
                        window.fullscreen_restore_mode,
                        &mut window.fullscreen_restore_rect,
                    ),
                    (
                        window.maximize_restore_mode,
                        &mut window.maximize_restore_rect,
                    ),
                    (window.cover_restore_mode, &mut window.cover_restore_rect),
                ] {
                    let centre_x = f64::from(rect.x) + f64::from(rect.w) / 2.0;
                    let centre_y = f64::from(rect.y) + f64::from(rect.h) / 2.0;
                    if mode == Mode::Normal && removed.contains(centre_x, centre_y) {
                        *rect = crate::output_layout::migrate_rect(*rect, removed, work);
                    }
                }
            }
            match placed {
                // Its owner is leaving, so the model suspends it once this pass ends (`retain_work_areas`).
                // It is re-requested with its own output's full rect when that output returns.
                Some((Mode::Fullscreen, _)) => self.model.set_rect(*id, fallback_full),
                Some((mode @ (Mode::Maximized | Mode::Snapped(_)), home)) => {
                    self.model.refit_output(*id, work);
                    // Laid out on the survivor now; it takes its own output's work area back when that
                    // output returns.
                    if let Some(away) = self.model.get(*id).map(|window| window.rect) {
                        self.layout_displaced
                            .record(&name, mode, *id, home, removed, away);
                    }
                }
                Some((mode, rect)) => {
                    let away = crate::output_layout::migrate_rect(rect, removed, work);
                    self.model.set_rect(*id, away);
                    // Filed under the output being left, so the window goes back to `rect` once that
                    // output is in a layout again, whichever other outputs join it.
                    self.layout_displaced
                        .record(&name, mode, *id, rect, removed, away);
                }
                None => {}
            }
            self.apply_geometry(*id);
            // A grab on a window being re-homed holds the pointer position and press-time geometry
            // from the removed output, so the next motion would recompute off stale coordinates.
            // Mirror the window-destroy teardown (`toplevel_destroyed`): drop the pointer grab on
            // this window, then its keyboard grab, whose work area was captured on that output.
            if matches!(
                self.grab,
                Some(Grab::Move { id: g, .. } | Grab::Resize { id: g, .. }) if g == *id
            ) {
                self.grab = None;
                ended_grab = true;
                self.refresh_cursor_status();
                self.snap_preview.hide();
            }
            self.clear_keyboard_grab_for(*id);
        }
        // The layer maps changed owner; the next work-area read arranges them once.
        self.mark_layer_layout_dirty();
        if ended_grab {
            self.resolve_pointer_hover();
        }
    }

    /// Moves the layer surfaces of the compositor output this one replaces onto the current output.
    /// Layer maps live on the smithay `Output` object, and `rename_primary_output` builds a new object
    /// under a new connector name. `retire_output` never sees that object: the primary is excluded from
    /// the retired outputs, and when every connector went away the anchor was in no handle row at all.
    /// Call after the rename, so the surfaces are tagged with the current primary name.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))] // called only by the drm connector setup
    pub(crate) fn carry_layers_from(&mut self, previous: &Output) {
        if *previous == self.output {
            return;
        }
        let layers: Vec<smithay::desktop::LayerSurface> =
            layer_map_for_output(previous).layers().cloned().collect();
        if layers.is_empty() {
            return;
        }
        let name = self.primary_name.clone();
        for layer in layers {
            layer_map_for_output(previous).unmap_layer(&layer);
            if let Err(error) = layer_map_for_output(&self.output).map_layer(&layer) {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: layer surface {} left unmapped after the output was replaced: {error}",
                    layer.namespace()
                );
            }
            previous.leave(layer.wl_surface());
            self.output.enter(layer.wl_surface());
            let key = smithay::reexports::wayland_server::Resource::id(layer.wl_surface());
            self.surface_outputs.assign(key, name.clone());
        }
        self.mark_layer_layout_dirty();
    }

    /// Puts back the windows an unplug moved off an output that is live again, and brings any window
    /// that no live output shows into view. A window returns only while it is still in the mode and
    /// rect the unplug gave it, so one the user moved since stays put. Its own output's work area takes
    /// a maximized or snapped window back, so it is laid out for that output again.
    pub(crate) fn return_displaced_windows(&mut self) {
        let model = &self.model;
        self.layout_displaced.retain(|id| model.get(id).is_some());
        let live = self.layout_outputs.clone();
        for (id, displaced) in self.layout_displaced.take_returning(&live) {
            let Some((mode, rect)) = self.model.get(id).map(|window| (window.mode, window.rect))
            else {
                continue;
            };
            if mode != displaced.mode || rect != displaced.away {
                continue;
            }
            let work = self.work_area_on(&displaced.output);
            match mode {
                Mode::Normal => {
                    let home =
                        crate::output_layout::migrate_rect(displaced.home, displaced.removed, work);
                    self.model.set_rect(id, home);
                }
                Mode::Maximized | Mode::Snapped(_) => self.model.refit_output(id, work),
                Mode::Fullscreen => continue,
            }
            self.apply_geometry(id);
        }
        self.rescue_offscreen_windows();
    }

    /// Moves each window that no live output shows enough of back into view. A floating window is kept
    /// inside the primary work area; a maximized or snapped one is laid out again there. Needs a layout:
    /// with a single output nothing can be offscreen by a layout change.
    fn rescue_offscreen_windows(&mut self) {
        if self.pointer_layout.is_empty() {
            return;
        }
        let ids: Vec<WindowId> = self
            .toplevels
            .iter()
            .map(|(id, _)| *id)
            .chain(self.x11.iter().map(|(id, _)| *id))
            .collect();
        let primary_work = self.work_area();
        for id in ids {
            let Some((mode, rect)) = self.model.get(id).map(|window| (window.mode, window.rect))
            else {
                continue;
            };
            // A sliver that keeps under a quarter of an axis on the layout is out of reach too: the
            // X11 floating rule (`keep_on_outputs`) moves it back, so both backends agree.
            if crate::output_layout::is_reachable(&self.pointer_layout, rect) {
                continue;
            }
            match mode {
                Mode::Normal => {
                    let visible = flamewm_window_core::keep_visible(
                        flamewm_api::Rect::new(rect.x, rect.y, rect.w, rect.h),
                        flamewm_api::Rect::new(
                            primary_work.x,
                            primary_work.y,
                            primary_work.w,
                            primary_work.h,
                        ),
                    );
                    self.model.set_rect(
                        id,
                        Rect::new(visible.x, visible.y, visible.width, visible.height),
                    );
                }
                Mode::Maximized | Mode::Snapped(_) => self.model.refit_output(id, primary_work),
                Mode::Fullscreen => continue,
            }
            self.apply_geometry(id);
        }
    }

    /// Output holding most of `rect`, the primary when it overlaps none.
    pub(crate) fn output_for_rect(&self, rect: Rect) -> &str {
        crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        )
    }

    /// Homes every toplevel on the output holding most of its rect, follows its popups to the same
    /// output, reconciles an X11 surface tag that already exists but diverged from where it is
    /// drawn, then re-sends the scale to the surfaces whose output scale changed. With no placed
    /// row (nested) every window stays primary.
    pub fn refresh_window_outputs(&mut self) {
        let before = crate::presentation_scale::scale_snapshot(self);
        // Each entry is one surface and its target output. A surface appears at most once: a popup
        // belongs to exactly one root, so no tag is updated twice in a pass.
        let mut homes: Vec<(WlSurface, String)> = Vec::new();
        for (id, top) in &self.toplevels {
            let Some(rect) = self.model.get(*id).map(|w| w.rect) else {
                continue;
            };
            let name = self.output_for_rect(rect);
            // Already homed on `name`: `set_surface_output` would return at once, so skip the
            // surface clone and name allocation. Unmapped surfaces (no entry) still get homed.
            let key = smithay::reexports::wayland_server::Resource::id(top.wl_surface());
            if self.surface_outputs.output_of(&key) != Some(name) {
                homes.push((top.wl_surface().clone(), name.to_owned()));
            }
            // A popup is owned by the toplevel at the root of its parent chain, so it belongs on
            // this home. Its creation-time tag goes stale when the toplevel moves output, and the
            // presentation-scale and output-removal paths still read it. Walked even when the
            // toplevel itself did not move, so a popup opened on another output is corrected.
            for (popup, _) in PopupManager::popups_for_surface(top.wl_surface()) {
                let surface = popup.wl_surface();
                let key = smithay::reexports::wayland_server::Resource::id(surface);
                if self.surface_outputs.output_of(&key) != Some(name) {
                    homes.push((surface.clone(), name.to_owned()));
                }
            }
        }
        // X11 surfaces are drawn from geometry and are normally untagged, so only an existing entry
        // is reconciled: this never starts tagging them, and the drawn rect is the truth for it.
        for (id, window) in &self.x11 {
            let Some(surface) = window.wl_surface() else {
                continue;
            };
            let Some(rect) = self.model.get(*id).map(|w| w.rect) else {
                continue;
            };
            let name = self.output_for_rect(rect);
            let key = smithay::reexports::wayland_server::Resource::id(&surface);
            if self
                .surface_outputs
                .output_of(&key)
                .is_some_and(|tag| tag != name)
            {
                homes.push((surface, name.to_owned()));
            }
        }
        for entry in &self.unmanaged {
            let Some(surface) = entry.surface.wl_surface() else {
                continue;
            };
            let visible = entry.visible_rect();
            let rect = Rect {
                x: visible.loc.x,
                y: visible.loc.y,
                w: visible.size.w,
                h: visible.size.h,
            };
            let name = self.output_for_rect(rect);
            let key = smithay::reexports::wayland_server::Resource::id(&surface);
            if self
                .surface_outputs
                .output_of(&key)
                .is_some_and(|tag| tag != name)
            {
                homes.push((surface, name.to_owned()));
            }
        }
        for (surface, name) in homes {
            self.set_surface_output(&surface, name);
        }
        crate::presentation_scale::notify_scale_change(self, &before);
        // The output row or its scales may have changed; re-anchor layer surfaces once.
        self.mark_layer_layout_dirty();
    }

    /// Scale of the output a surface sits on, or the primary output's scale when unmapped. The primary
    /// is read live: its `output_scales` row is only rebuilt on the next paint, so a scale set since
    /// then would hand a new fractional-scale object the old value.
    pub fn surface_scale(&self, surface: &WlSurface) -> f64 {
        let key = smithay::reexports::wayland_server::Resource::id(surface);
        match self.surface_outputs.output_of(&key) {
            Some(name) if name != self.primary_name.as_str() => {
                crate::output_layout::scale_for_output(
                    &self.output_scales,
                    Some(name),
                    self.output_scale(),
                )
            }
            _ => self.output_scale(),
        }
    }

    /// Name of the output under the pointer, or the primary output when the row is unknown.
    pub fn output_name_under_pointer(&self) -> String {
        crate::output_layout::output_at(&self.pointer_layout, self.pointer.x, self.pointer.y)
            .and_then(|index| self.layout_outputs.get(index).cloned())
            .unwrap_or_else(|| self.primary_name.clone())
    }

    /// Name of the output the focused window sits on, or `None` when no xdg toplevel has focus (an
    /// X11 window or a layer surface counts as none, and the caller falls back to the pointer).
    pub fn focused_output_name(&self) -> Option<String> {
        let id = self.focused?;
        let (_, top) = self.toplevels.iter().find(|(known, _)| *known == id)?;
        Some(self.output_name_of(top.wl_surface()))
    }

    /// Output scale factor (1.0 by default). Layout is logical; rendering multiplies by this.
    pub fn output_scale(&self) -> f64 {
        self.output.current_scale().fractional_scale()
    }

    /// Applies an output scale in percent and re-sends the output. Shared by the settings poll and
    /// the `XWayland` startup path (issue #501), which must apply the saved scale before any client
    /// spawns. Returns false, changing nothing, while the output has no mode yet.
    pub fn apply_output_percent(&mut self, percent: u16) -> bool {
        let Some(mode) = self.output.current_mode() else {
            return false;
        };
        let before = crate::presentation_scale::scale_snapshot(self);
        self.output.change_current_state(
            None,
            None,
            Some(crate::presentation_scale::output_scale(percent)),
            None,
        );
        self.sync_xwayland_client_scale();
        let (w, h) =
            crate::presentation_scale::logical_output_size((mode.size.w, mode.size.h), percent);
        self.output_size = (w, h).into();
        self.bump_stamp_generation();
        flamewm_api::diag_eprintln!("flamewm-wayland: output scale {percent}% (logical {w}x{h})");
        crate::presentation_scale::notify_scale_change(self, &before);
        self.request_redraw();
        true
    }

    /// Scale the `XWayland` clients render at (issue #501). Sharp mode runs `XWayland` at one scale for
    /// the whole X screen, so each X pixel is a device pixel and X geometry is `logical * scale`;
    /// otherwise `XWayland` stays at 1.0 and its buffers are upscaled. Every X/logical conversion uses
    /// this through `flamewm_space`, so panels and struts follow it.
    ///
    /// Shared by every live output (see `xwayland_client_scale_for`). Mixed scales run at 1.0 and the
    /// compositor scales each output itself: the largest scale left the other output's X clients
    /// upscaled and its pointer offset.
    pub fn xwayland_scale(&self) -> Scale {
        if !xwayland_sharp_enabled() {
            return Scale::UNIT;
        }
        xwayland_client_scale_for(
            std::iter::once(self.output_scale())
                .chain(
                    self.output_handles
                        .iter()
                        .map(|handle| handle.current_scale().fractional_scale()),
                )
                .map(Scale::new_or_unit),
        )
    }

    /// `f64` view of [`State::xwayland_scale`], for callers that compare or print the raw factor.
    pub fn xwayland_client_scale(&self) -> f64 {
        self.xwayland_scale().get()
    }

    /// Scale of the output a rect sits on, the same output a window is homed on
    /// ([`State::output_for_rect`]). Damage and any per-window device conversion use this, not the
    /// primary's scale.
    pub(crate) fn output_scale_for_rect(&self, rect: Rect) -> Scale {
        self.scale_of_output(self.output_for_rect(rect))
    }

    /// Scale of the output under the pointer, for pointer-anchored visuals (cursor, launch badge).
    pub(crate) fn output_scale_under_pointer(&self) -> Scale {
        self.scale_of_output(&self.output_name_under_pointer())
    }

    /// Scale of the named output; the primary reads live, others come from the `output_scales` row.
    fn scale_of_output(&self, name: &str) -> Scale {
        let factor = if name == self.primary_name.as_str() {
            self.output_scale()
        } else {
            crate::output_layout::scale_for_output(
                &self.output_scales,
                Some(name),
                self.output_scale(),
            )
        };
        Scale::new_or_unit(factor)
    }

    /// Physical pixels of the scanned-out mode, the size desktop captures and offscreen targets use.
    pub fn physical_output_size(&self) -> Size<i32, Physical> {
        self.output.current_mode().map_or_else(
            || (self.output_size.w, self.output_size.h).into(),
            |mode| mode.size,
        )
    }
}

/// `XWayland` runs at the output scale (issue #501), so X clients are sharp by default. The escape
/// hatch `FLAMEWM_XWAYLAND_SHARP=0` restores the old upscaled 1.0 buffers. Read once.
/// `XWayland`'s client scale for the given live output scales. Every output at one scale gives that
/// scale (sharp: the X root is device pixels on all of them). Mixed scales give [`Scale::UNIT`]: X
/// clients then render at 1.0 and each output scales its own. Unscaled with no outputs. Order does
/// not matter, so a hotplug that adds or drops an output re-derives the same answer.
pub(crate) fn xwayland_client_scale_for<I: IntoIterator<Item = Scale>>(scales: I) -> Scale {
    let mut scales = scales.into_iter();
    let Some(first) = scales.next() else {
        return Scale::UNIT;
    };
    if scales.all(|scale| scale == first) {
        first
    } else {
        Scale::UNIT
    }
}

pub fn xwayland_sharp_enabled() -> bool {
    static SHARP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SHARP.get_or_init(|| {
        let sharp = std::env::var("FLAMEWM_XWAYLAND_SHARP").map_or(true, |value| value != "0");
        if !sharp {
            // Visible in the session log: at a fractional output scale the X root is then logical
            // and the compositor upscales every X client (the blur reported at 125%).
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: XWayland sharp scaling disabled by FLAMEWM_XWAYLAND_SHARP=0; X clients are upscaled at fractional scales"
            );
        }
        sharp
    })
}

#[cfg(test)]
mod tests {
    use super::{
        cached_output_index, pointer_after_reflow, primary_to_preserve, xwayland_client_scale_for,
    };
    use flamewm_space::Scale;
    use smithay::output::{Output, PhysicalProperties, Subpixel};

    fn scale(factor: f64) -> Scale {
        Scale::new(factor).expect("test scale is positive")
    }

    /// Mixed output scales run XWayland at 1.0; uniform ones share their scale; a single output is its
    /// own scale; hotplug order never changes the answer.
    #[test]
    fn xwayland_client_scale_is_shared_only_when_every_output_agrees() {
        // Mixed: laptop 125% + HDMI 100%, in both orders.
        assert_eq!(
            xwayland_client_scale_for([scale(1.25), scale(1.0)]),
            Scale::UNIT
        );
        assert_eq!(
            xwayland_client_scale_for([scale(1.0), scale(1.25)]),
            Scale::UNIT
        );
        assert_eq!(
            xwayland_client_scale_for([scale(1.0), scale(1.5), scale(1.25)]),
            Scale::UNIT
        );
        // Uniform: every output at 125% keeps sharp XWayland.
        assert_eq!(
            xwayland_client_scale_for([scale(1.25), scale(1.25)]),
            scale(1.25)
        );
        // Single output and no output.
        assert_eq!(xwayland_client_scale_for([scale(1.5)]), scale(1.5));
        assert_eq!(
            xwayland_client_scale_for(std::iter::empty()),
            Scale::UNIT
        );
        // Hotplug: 125% alone, then a 100% HDMI joins (mixed), then a 125% HDMI joins (uniform again).
        assert_eq!(xwayland_client_scale_for([scale(1.25)]), scale(1.25));
        assert_eq!(
            xwayland_client_scale_for([scale(1.25), scale(1.0)]),
            Scale::UNIT
        );
        assert_eq!(
            xwayland_client_scale_for([scale(1.25), scale(1.0), scale(1.25)]),
            Scale::UNIT
        );
        assert_eq!(
            xwayland_client_scale_for([scale(1.0), scale(1.0)]),
            Scale::UNIT
        );
        assert_eq!(
            xwayland_client_scale_for([scale(1.25), scale(1.25)]),
            scale(1.25)
        );
    }

    /// `carry_layers_from` treats "same output" as `previous == self.output`, and a renamed anchor
    /// is a new object even under a name it had before. Equality must stay object identity, or the
    /// carry would skip a replaced anchor (the orphaned-panel case) or move a live one.
    #[test]
    fn a_replacement_output_is_a_new_object_even_under_the_same_name() {
        let props = || PhysicalProperties {
            size: (0_i32, 0_i32).into(),
            subpixel: Subpixel::Unknown,
            make: "FlameWM".to_owned(),
            model: "DRM".to_owned(),
        };
        let anchor = Output::new("DP-1".to_owned(), props());
        let replacement = Output::new("DP-1".to_owned(), props());
        assert_eq!(anchor, anchor.clone());
        assert_ne!(anchor, replacement);
    }

    #[test]
    fn reanchoring_keeps_the_reported_primary() {
        let connected = ["eDP-1".to_owned(), "DP-1".to_owned()];
        // No saved primary, or a saved monitor that is unplugged, uses the old anchor.
        assert_eq!(
            primary_to_preserve(None, "eDP-1", &connected),
            Some("eDP-1")
        );
        assert_eq!(
            primary_to_preserve(Some("HDMI-1"), "eDP-1", &connected),
            Some("eDP-1")
        );
        // An explicitly selected connected primary remains authoritative.
        assert_eq!(primary_to_preserve(Some("DP-1"), "eDP-1", &connected), None);
        assert_eq!(primary_to_preserve(None, "HDMI-1", &connected), None);
    }
    use crate::model::Rect;

    const PRIMARY: &str = "primary";

    /// Primary 1920x1080 at the origin, secondary 1280x1024 to its right.
    fn row_right() -> [Rect; 2] {
        [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1280, 1024)]
    }

    /// Pointer on a secondary output must not snap to the primary when a panel resizes.
    #[test]
    fn pointer_on_secondary_output_stays_put() {
        let row = row_right();
        let primary = row[0];
        assert_eq!(
            pointer_after_reflow((2000.0, 500.0), &row, primary),
            (2000.0, 500.0)
        );
        assert_eq!(
            pointer_after_reflow((3199.0, 1023.0), &row, primary),
            (3199.0, 1023.0)
        );
    }

    /// A point outside every output moves to the nearest pixel of the layout.
    #[test]
    fn pointer_outside_all_outputs_is_clamped_to_layout() {
        let row = row_right();
        let primary = row[0];
        assert_eq!(
            pointer_after_reflow((3300.0, 500.0), &row, primary),
            (3199.0, 500.0)
        );
        assert_eq!(
            pointer_after_reflow((2500.0, -40.0), &row, primary),
            (2500.0, 0.0)
        );
    }

    /// A secondary placed left of the primary has a negative origin and must keep its points.
    #[test]
    fn negative_origin_output_is_part_of_the_layout() {
        let row = [Rect::new(0, 0, 1920, 1080), Rect::new(-1280, 0, 1280, 1024)];
        let primary = row[0];
        assert_eq!(
            pointer_after_reflow((-50.0, 20.0), &row, primary),
            (-50.0, 20.0)
        );
        assert_eq!(
            pointer_after_reflow((-2000.0, 20.0), &row, primary),
            (-1280.0, 20.0)
        );
    }

    /// With no stored layout the primary is the layout, as before the row existed.
    #[test]
    fn empty_stored_layout_falls_back_to_primary() {
        let primary = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            pointer_after_reflow((2500.0, 20.0), &[], primary),
            (1919.0, 20.0)
        );
        assert_eq!(
            pointer_after_reflow((10.5, 20.0), &[], primary),
            (10.5, 20.0)
        );
    }

    /// Real DRM row: `d.surfaces` puts the primary at index zero in BOTH rows, so the offset is zero
    /// even though `names.first()` is primary. The 0.2.21 first-name offset mapped the second
    /// connector back onto the primary handle.
    #[test]
    fn drm_row_includes_primary_in_both_rows() {
        let names = ["eDP-1".to_owned(), "HDMI-A-1".to_owned()];
        assert_eq!(cached_output_index(&names, 2, "eDP-1"), Some(0));
        assert_eq!(cached_output_index(&names, 2, "HDMI-A-1"), Some(1));
        // One fewer handle means the first row is the primary seed: it has no handle to resolve.
        assert_eq!(cached_output_index(&names, 1, "eDP-1"), None);
        assert_eq!(cached_output_index(&names, 2, "none"), None);
    }

    /// Debug mode prepends the primary name while `output_handles` holds only live secondaries.
    #[test]
    fn primary_prepended_debug_row_offsets_handles_by_one() {
        let names = [
            PRIMARY.to_owned(),
            "virtual-1".to_owned(),
            "virtual-2".to_owned(),
        ];
        assert_eq!(cached_output_index(&names, 2, "virtual-1"), Some(0));
        assert_eq!(cached_output_index(&names, 2, "virtual-2"), Some(1));
        assert_eq!(cached_output_index(&names, 2, PRIMARY), None);
    }

    /// Virtual output seeded from an empty row: one added handle, no primary handle.
    #[test]
    fn virtual_output_without_primary_handle_resolves_last_added() {
        let names = [PRIMARY.to_owned(), "virtual-1".to_owned()];
        assert_eq!(cached_output_index(&names, 1, "virtual-1"), Some(0));
    }

    /// Two secondaries resolve to distinct handles; names in the seeded prefix have no handle.
    #[test]
    fn two_secondaries_resolve_distinctly_and_stale_rows_do_not() {
        let names = [
            PRIMARY.to_owned(),
            "virtual-1".to_owned(),
            "virtual-2".to_owned(),
        ];
        assert_eq!(cached_output_index(&names, 2, "virtual-1"), Some(0));
        assert_eq!(cached_output_index(&names, 2, "virtual-2"), Some(1));
        // With one handle and a three-name row, both leading names are seeds, not handles.
        assert_eq!(cached_output_index(&names, 1, PRIMARY), None);
        assert_eq!(cached_output_index(&names, 1, "virtual-1"), None);
    }
}
