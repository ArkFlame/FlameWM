use super::*;

impl State {
    /// Usable area: the output minus layer-shell exclusive zones (panels).
    /// Layer-shell zones and X11 docks (`_NET_WM_STRUT*`) both shrink the usable area.
    pub fn work_area(&self) -> Rect {
        // The zone stays empty until arrange() runs; a layer event marks the map dirty and this
        // read pays for the one arrange. Repeated reads (pointer motion of a grab, maximize,
        // fullscreen) then only query the already-arranged zone instead of walking every layer
        // surface tree again.
        self.arrange_layers_if_dirty();
        let map = layer_map_for_output(&self.output);
        let zone: Rectangle<i32, Logical> = map.non_exclusive_zone();
        let size = (self.output_size.w, self.output_size.h);
        let struts = self.struts_on(&self.primary_name, size);
        let output = Rect::new(0, 0, self.output_size.w, self.output_size.h);
        let area = primary_work_area(
            output,
            Rect::new(zone.loc.x, zone.loc.y, zone.size.w, zone.size.h),
            &struts,
            self.dock_reserve,
        );
        let origin = self.output.current_location();
        Rect::new(
            area.x.saturating_add(origin.x),
            area.y.saturating_add(origin.y),
            area.w,
            area.h,
        )
    }

    /// Marks the layer maps as needing one `arrange` before the next work-area read.
    /// Layer layout changes also move pixels, so this funnels into a paint request:
    /// without it, an output retirement could rearrange layers on the next
    /// work-area read while the cached scene still served the old arrangement.
    pub(crate) fn mark_layer_layout_dirty(&self) {
        self.layer_layout_dirty.set(true);
        self.request_paint();
    }

    /// Arranges every layer map once after a layer change. `arrange` walks each layer surface tree
    /// and its popups, so it must not run per work-area read: only a layer event or an output size
    /// change makes it stale.
    pub(crate) fn arrange_layers_if_dirty(&self) {
        let size = (self.output_size.w, self.output_size.h);
        if !self.layer_layout_dirty.replace(false) && self.arranged_output_size.get() == size {
            return;
        }
        self.arranged_output_size.set(size);
        layer_map_for_output(&self.output).arrange();
        for out in &self.output_handles {
            layer_map_for_output(out).arrange();
        }
    }

    /// Sanitized unmanaged struts that reserve space on output `name`, in its local coordinates.
    pub(super) fn struts_on(&self, name: &str, size: (i32, i32)) -> Vec<[i32; 4]> {
        // Most sessions have no strut at all (or the dock publishes none): building the owned
        // list, the per-output Vec and the sanitized copy for nothing is the common-case waste.
        if self.unmanaged.iter().all(|entry| entry.strut.is_none()) {
            return Vec::new();
        }
        // `_NET_WM_STRUT*` are X pixels; XWayland runs at the client scale, so the layout (logical)
        // reservation is the pixel value divided by that scale. Identity at 100% and when not sharp.
        let scale = self.xwayland_scale();
        let owned: Vec<(Rect, [i32; 4])> = self
            .unmanaged
            .iter()
            .filter_map(|entry| {
                let strut = entry
                    .strut?
                    .map(|px| scale.from_x11(flamewm_space::Px::new(px)).value);
                let geometry = entry.placed_geometry();
                let rect = Rect::new(
                    geometry.loc.x,
                    geometry.loc.y,
                    geometry.size.w,
                    geometry.size.h,
                );
                Some((rect, strut))
            })
            .collect();
        // EWMH struts are measured from the layout's edges; the work area of `name` needs its own.
        let output = self.output_rect_on(name);
        let layout = crate::output_layout::layout_bounds(&self.pointer_layout).unwrap_or(output);
        crate::output_layout::struts_on_output(
            &self.pointer_layout,
            &self.layout_outputs,
            &self.primary_name,
            &owned,
            name,
        )
        .into_iter()
        .map(|strut| crate::output_layout::strut_to_output_edges(strut, layout, output))
        .filter_map(|strut| flamewm_window_core::strut::sanitize_strut(strut, None, size))
        .collect()
    }

    /// Output-local layout rect of `name`: its row in the placed layout, or the primary output.
    pub fn output_rect_on(&self, name: &str) -> Rect {
        self.layout_outputs
            .iter()
            .position(|n| n == name)
            .and_then(|index| self.pointer_layout.get(index).copied())
            .unwrap_or_else(|| self.output_rect())
    }

    /// Output-local layout rect of a live output handle: the same row lookup as
    /// [`Self::output_rect_on`], without allocating the output's name.
    pub fn output_rect_of_handle(&self, output: &Output) -> Rect {
        if output == &self.output {
            return self.output_rect_on(&self.primary_name);
        }
        self.layout_outputs
            .iter()
            .position(|name| self.output_handle_ref(name) == output)
            .and_then(|index| self.pointer_layout.get(index).copied())
            .unwrap_or_else(|| self.output_rect())
    }

    /// Work area of output `name`: its layer zone and the unmanaged struts whose window sits on it,
    /// lifted to layout coordinates. The Dock stays on the primary output.
    pub fn work_area_on(&self, name: &str) -> Rect {
        if name == self.primary_name {
            return self.work_area();
        }
        let out = self.output_handle(name);
        self.arrange_layers_if_dirty();
        let map = layer_map_for_output(&out);
        let zone = map.non_exclusive_zone();
        let zone = Rect::new(zone.loc.x, zone.loc.y, zone.size.w, zone.size.h);
        let output = self.output_rect_on(name);
        let struts = self.struts_on(name, (output.w, output.h));
        let zone = reserve_struts(zone, struts.into_iter());
        crate::output_layout::zone_in_layout(output, zone)
    }

    /// Full geometry of the output the window's rect sits on, the primary output when none does.
    ///
    /// Fullscreen uses this rect, not the work area: `KWin`'s `FullScreenArea` is `output->geometryF()`
    /// and ignores panels and struts, so a game gets the whole screen and a panel cannot sit over it.
    pub fn output_rect_of(&self, id: crate::model::WindowId) -> Rect {
        let Some(rect) = self.model.get(id).map(|w| w.rect) else {
            return self.output_rect();
        };
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.output_rect_on(name)
    }

    /// Output rect (global logical) that holds `rect`, the primary output when none does.
    /// Used for override-redirect windows, which have no model entry.
    pub fn output_rect_for_rect(&self, rect: Rect) -> Rect {
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.output_rect_on(name)
    }

    /// Name of the output the window's rect sits on, the primary output when none does.
    pub fn window_output_name(&self, id: crate::model::WindowId) -> &str {
        let rect = self.model.get(id).map_or(Rect::new(0, 0, 0, 0), |w| w.rect);
        crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        )
    }

    /// Work area of the output the window's rect sits on, the primary output when none does.
    pub fn work_area_of(&self, id: crate::model::WindowId) -> Rect {
        let Some(rect) = self.model.get(id).map(|w| w.rect) else {
            return self.work_area();
        };
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.work_area_on(name)
    }

    /// Work area of the output under the pointer, where snapping and move-snap apply.
    ///
    /// Runs on every pointer motion of a move/resize grab, so it stays allocation-free: the
    /// output's name is borrowed from the layout instead of being cloned into a `String`.
    pub fn pointer_work_area(&self) -> Rect {
        match crate::output_layout::output_at(&self.pointer_layout, self.pointer.x, self.pointer.y)
            .and_then(|index| self.layout_outputs.get(index))
        {
            Some(name) => self.work_area_on(name),
            None => self.work_area(),
        }
    }

    /// Refits placements on each output whose work area changed, once per change. Outputs whose
    /// work area is untouched keep their placements, so a strut on one output never moves another.
    pub(crate) fn reflow_if_work_area_changed(&mut self) {
        let primary = self.primary_name.clone();
        let mut names = self.layout_outputs.clone();
        if !names.contains(&primary) {
            names.push(primary);
        }
        let current: Vec<(String, Rect)> = names
            .iter()
            .map(|name| {
                let work = self.work_area_on(name);
                (name.clone(), work)
            })
            .collect();
        self.model.set_primary_output(&self.primary_name);
        for (name, work) in &current {
            self.model.record_work_area(name, *work);
            // Resize grips read the output's scale; the rect locates the output a window sits on.
            let scale_pct = (self.scale_of_output(name).get() * 100.0).round() as u32;
            let area = self.output_rect_on(name);
            self.model.record_output(name, area, scale_pct);
        }
        self.model.retain_work_areas(&names);
        // An output that returned gets its suspended fullscreen windows back, re-requested with its
        // full rect (G05). Only the windows suspended on that output are touched.
        for name in &names {
            for id in self.model.suspended_fullscreen_on(name) {
                // Compositor re-request, not a client ask: must not set `fullscreen_requested`.
                self.reapply_fullscreen_on(id, Some(name.as_str()), true);
            }
        }
        let changed = changed_work_areas(&self.cached_work_areas, &current);
        self.cached_work_areas = current;
        // A shrunk or unplugged output can leave the pointer past its edge; keep it on screen. Clamp
        // against the whole layout, as pointer motion does, so a point on a secondary output stays.
        let (px, py) = outputs::pointer_after_reflow(
            (self.pointer.x, self.pointer.y),
            &self.pointer_layout,
            self.output_rect(),
        );
        self.pointer = Point::from((px, py));
        self.pointer_hit = None;
        let mut fitted = Vec::new();
        for (name, previous, work) in &changed {
            let rect = self.output_rect_on(name);
            // One pass classifies the managed stack for this output. The previous code walked the
            // whole stack three times and tested membership with `Vec::contains`, which made each
            // output's reflow O(windows²).
            let mut ids: Vec<WindowId> = Vec::new();
            let mut floating: Vec<WindowId> = Vec::new();
            let mut fullscreen: Vec<WindowId> = Vec::new();
            for window in self.model.managed() {
                if !self.rect_on_output(window.rect, name) {
                    continue;
                }
                ids.push(window.id);
                match window.mode {
                    Mode::Normal => floating.push(window.id),
                    Mode::Fullscreen => fullscreen.push(window.id),
                    Mode::Snapped(_) | Mode::Maximized => {}
                }
            }
            ids.sort_unstable();
            fitted.extend(refit_model_placements(
                &mut self.model,
                *previous,
                *work,
                |window| ids.binary_search(&window.id).is_ok(),
            ));
            // Fullscreen follows the whole output, not the work area the refit just laid out.
            for id in fullscreen {
                self.model.set_rect(id, rect);
                if !fitted.contains(&id) {
                    fitted.push(id);
                }
            }
            fitted.extend(
                floating
                    .into_iter()
                    .filter(|id| self.model.clamp_floating_window_into(*id, rect)),
            );
        }
        for id in fitted {
            self.apply_geometry(id);
        }
        if !changed.is_empty() {
            self.request_redraw();
        }
    }

    /// Whether `rect` sits on output `name`, by the same rule `work_area_of` applies.
    pub(super) fn rect_on_output(&self, rect: Rect, name: &str) -> bool {
        crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        ) == name
    }

    /// Sends the configure a resize grab deferred. Called once per paint, so a burst of pointer
    /// motion between frames costs one configure.
    pub fn flush_pending_configure(&mut self) {
        // A client that acked off the commit path still gets exactly one final paint; an
        // unresponsive one is recovered by the bounded timer below.
        self.settle_geometry_transaction(Instant::now());
        if self.grab.is_none() {
            // A finished (or cancelled) drag must not leave a trailing slot for the next one;
            // release already committed the final geometry and asked for its paint.
            let mut gate = self.resize_pacing.get();
            gate.clear();
            self.resize_pacing.set(gate);
        }
        let Some(id) = self.pending_configure else {
            return;
        };
        if self.resize_configure_held(id) {
            // The client still owes the ack for its last size: keep the newest geometry queued. No
            // poll timer: the next flush comes from the ack's paint or the geometry deadline timer.
            return;
        }
        self.pending_configure = None;
        self.apply_geometry(id);
    }

    /// True while an interactive resize of `id` must hold its next configure: the client has not yet
    /// acknowledged a configure we already sent, and a newer size would only queue behind it. A
    /// release clears `grab` first, so the final size is never held.
    pub(super) fn resize_configure_held(&self, id: WindowId) -> bool {
        if !matches!(self.grab, Some(Grab::Resize { id: grabbed, .. }) if grabbed == id) {
            return false;
        }
        // The hold lasts only while the tracked configure is outstanding. Its ack or the geometry
        // deadline (`GEOMETRY_ACK_TIMEOUT`, settled before this check) releases it, so an
        // unresponsive client can never hold the final size past that bound.
        if self.geometry_txn.waiting_id() != Some(id) {
            return false;
        }
        let Some(surface) = self.toplevel(id) else {
            return false;
        };
        with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .is_some_and(|data| {
                    data.lock()
                        .is_ok_and(|role| !role.pending_configures().is_empty())
                })
        })
    }

    /// True when `surface` belongs to the window whose geometry configure is still awaited. Other
    /// surfaces (layers, popups, other windows) must not settle that transaction.
    ///
    /// Compares against the awaited window's live surface from `window_wl_surface`, the same
    /// toplevel-or-X11 source that `window_for_surface` scans, but by id instead of a full scan.
    /// A surface stored at `begin` would go stale: an X11 window may gain its `wl_surface` later.
    pub(crate) fn geometry_awaits_surface(&self, surface: &WlSurface) -> bool {
        let Some(waiting) = self.geometry_txn.waiting_id() else {
            return false;
        };
        self.window_wl_surface(waiting)
            .is_some_and(|own| own == *surface)
    }

    /// Records the one configure that is now outstanding and arms its bounded recovery timer.
    pub(super) fn note_geometry_configure(
        &mut self,
        id: WindowId,
        key: GeometryKey,
        serial: Serial,
    ) {
        self.geometry_txn
            .begin(id, key, u32::from(serial), Instant::now());
        self.arm_geometry_timeout(GEOMETRY_ACK_TIMEOUT);
    }

    pub(super) fn arm_geometry_timeout(&mut self, wait: Duration) {
        if self.geometry_timer_armed.replace(true) {
            return;
        }
        let inserted = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(wait),
            |_, (), state| {
                state.geometry_timer_armed.set(false);
                let now = Instant::now();
                state.settle_geometry_transaction(now);
                // Settle only requests a repaint. When the deadline settled the transaction and a
                // newer size is queued, send it now: flush re-enters settle as a no-op (nothing is
                // waiting any more), and it cannot re-arm a hold that is not outstanding.
                if needs_flush_after_deadline(
                    state.pending_configure.is_some(),
                    !state.geometry_txn.is_waiting(),
                ) {
                    state.flush_pending_configure();
                }
                // An older timer can fire inside a newer configure's window (it was armed before that
                // configure began). Re-arm for the rest of this configure's own deadline, so the bound
                // holds for every configure and no hold waits on a poll.
                if let Some(left) = state.geometry_txn.remaining(now) {
                    state.arm_geometry_timeout(left);
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if inserted.is_err() {
            self.geometry_timer_armed.set(false);
            // A timer that cannot be installed must not become an unbounded wait.
            self.geometry_txn.finish();
            self.request_redraw();
        }
    }

    /// Keeps the drawn frame of `id` until the client answers with the new size.
    pub(super) fn hold_geometry(&mut self, id: WindowId) {
        let Some(target) = self.model.get(id).map(crate::geometry_hold::Geom::of) else {
            return;
        };
        let buffer = self.window_buffer_size(id);
        // A repeat of the held target keeps its armed timer and deadline: no second timer.
        let repeat = self.holds.is_sent(id, target);
        if !self.holds.request(id, target, buffer, Instant::now()) || repeat {
            return;
        }
        // Each new target gets its own bound. A timer that cannot be installed means no hold.
        let timer = smithay::reexports::calloop::timer::Timer::from_duration(
            crate::geometry_hold::HOLD_TIMEOUT,
        );
        let inserted = self.loop_handle.insert_source(timer, |_, (), state| {
            if state.holds.expire(Instant::now()) {
                state.request_redraw();
            }
            smithay::reexports::calloop::timer::TimeoutAction::Drop
        });
        if inserted.is_err() {
            self.holds.forget(id);
        }
    }

    pub(super) fn window_buffer_size(&self, id: WindowId) -> Option<(i32, i32)> {
        let surface = self.window_wl_surface(id)?;
        smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |state| {
            state.surface_size().map(|size| (size.w, size.h))
        })
        .flatten()
    }

    /// Shows a held window at its new geometry once its commit answers the request.
    pub(crate) fn release_geometry_hold(&mut self, surface: &WlSurface) {
        let Some(id) = self.window_for_surface(surface) else {
            return;
        };
        if !self.holds.is_held(id) {
            return;
        }
        let Some(current) = self.model.get(id).map(crate::geometry_hold::Geom::of) else {
            return;
        };
        let acked = self.toplevel(id).map(|toplevel| {
            with_states(toplevel.wl_surface(), |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|data| data.lock().ok())
                    .is_some_and(|data| data.pending_configures().is_empty())
            })
        });
        let buffer = self.window_buffer_size(id);
        if self.holds.committed(id, acked, buffer, current) {
            self.request_redraw();
        }
    }

    /// True when Smithay no longer lists the tracked serial as unacknowledged.
    pub(super) fn geometry_configure_acked(&self, id: WindowId, serial: Option<u32>) -> bool {
        let Some(serial) = serial else {
            return true;
        };
        let Some(surface) = self.toplevel(id) else {
            return true;
        };
        with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().ok())
                .is_some_and(|data| {
                    !data
                        .pending_configures()
                        .iter()
                        .any(|configure| u32::from(configure.serial) == serial)
                })
        })
    }

    /// Completes a geometry transaction on ack, surface destruction or the bounded deadline.
    /// Final model state is already installed; only the deferred repaint happens here.
    pub(crate) fn settle_geometry_transaction(&mut self, now: Instant) {
        let Some(id) = self.geometry_txn.waiting_id() else {
            return;
        };
        let serial = self.geometry_txn.waiting_serial();
        let done = self.geometry_txn.expired(now)
            || self.toplevel(id).is_none()
            || self.geometry_configure_acked(id, serial);
        if !done {
            return;
        }
        self.geometry_txn.finish();
        // Ack or deadline: the fullscreen request settles either way, keeping the last valid rect.
        self.model.settle_fullscreen(id);
        self.request_redraw();
    }

    /// Pushes the model rectangle, state flags and server-side decoration mode to the client.
    ///
    /// Returns `true` when a configure was sent and its repaint was deferred until ack/timeout.
    pub fn apply_geometry(&mut self, id: WindowId) -> bool {
        self.apply_geometry_with(id, false)
    }

    /// Answers a client's own state request (fullscreen or unfullscreen) with a configure for the
    /// current model, even when the model did not change (no-op or refused request). A client that
    /// asked for a state waits for the configure, so it is never skipped.
    pub fn answer_geometry_request(&mut self, id: WindowId) -> bool {
        self.apply_geometry_with(id, true)
    }

    pub(super) fn apply_geometry_with(&mut self, id: WindowId, force: bool) -> bool {
        let Some(managed) = self.model.get(id) else {
            self.geometry_txn.forget(id);
            return false;
        };
        // Copy the few fields used below instead of cloning the whole `Managed` (which owns its
        // output name): the borrow also has to end before `settle_fullscreen` takes `&mut self`.
        let mode = managed.mode;
        let rect = managed.rect;
        let client_side = managed.client_side;
        let fullscreen_pending = managed.fullscreen_phase == crate::model::FullscreenPhase::Pending;
        let advertised = managed.fullscreen_advertised();
        let activated = self.focused == Some(id);
        if let Some(window) = self.x11_window(id).cloned() {
            let _ = window.set_activated(activated);
            let maximized = mode == Mode::Maximized;
            if window.is_maximized() != maximized {
                let _ = window.set_maximized(maximized);
            }
            let fullscreen = mode == Mode::Fullscreen;
            if window.is_fullscreen() != fullscreen {
                let _ = window.set_fullscreen(fullscreen);
            }
            let current = window.geometry();
            // Entering fullscreen sizes the window to the whole output: a window that was maximized
            // keeps its work-area size otherwise and leaves the taskbar strip and a right edge gap
            // uncovered. After entry a client that picks its own mode keeps that size, and the
            // stretch fills the output. Every other X11 window takes the managed rect.
            // The model and `geometry()` are both logical; `configure` sends the rect to XWayland at
            // the client scale, so the model rect goes in unchanged.
            let model =
                Rectangle::<i32, Logical>::new((rect.x, rect.y).into(), (rect.w, rect.h).into());
            let size = x11_target_size(
                fullscreen,
                fullscreen_pending,
                (current.size.w, current.size.h),
                (model.size.w, model.size.h),
            );
            let target = Rectangle::<i32, Logical>::new(model.loc, Size::from(size));
            // ConfigureWindow is an X round trip: a focus-only update (activated) leaves the
            // geometry untouched and must not send it again.
            if current != target {
                self.hold_geometry(id);
                // Record the send, as `configure_x11` does: a later repeat of this rect must not be
                // judged against a stale cached rect.
                if window.configure(target).is_ok()
                    && let Some(props) = self.props.as_ref()
                {
                    props.note_configure(window.window_id(), target);
                }
            }
            // X11 has no configure ack; its final state is applied on this call.
            self.model.settle_fullscreen(id);
            return false;
        }
        let Some(surface) = self.toplevel(id).cloned() else {
            self.geometry_txn.forget(id);
            return false;
        };
        // Only an explicit request is advertised as xdg `fullscreen`; a borderless placement fills
        // the output without that state.
        let key = GeometryKey::new(
            (rect.w, rect.h),
            activated,
            mode == Mode::Maximized,
            advertised,
            client_side,
        );
        // Smithay still sends the mandatory initial configure; afterwards an identical key is a
        // duplicate round trip, even when several callers apply the same model change in one turn.
        if geometry_configure_skipped(
            force,
            surface.has_pending_changes(),
            self.geometry_txn.is_duplicate(id, key),
        ) {
            return false;
        }
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((rect.w, rect.h)));
            state.decoration_mode = Some(decoration_mode_for(client_side));
            set_state(&mut state.states, xdg_toplevel::State::Activated, activated);
            set_state(
                &mut state.states,
                xdg_toplevel::State::Maximized,
                mode == Mode::Maximized,
            );
            set_state(
                &mut state.states,
                xdg_toplevel::State::Fullscreen,
                advertised,
            );
        });
        // A forced answer sends its configure even when Smithay has nothing pending, so the client
        // always gets the reply to its newest request.
        let sent = if force {
            Some(surface.send_configure())
        } else {
            surface.send_pending_configure()
        };
        if let Some(serial) = sent {
            self.hold_geometry(id);
            self.note_geometry_configure(id, key, serial);
            true
        } else {
            // Smithay coalesced this into a state the client already owes or has acked.
            self.geometry_txn.note_current(id, key);
            self.model.settle_fullscreen(id);
            false
        }
    }

    pub fn layer_initial_configure_sent(surface: &WlSurface) -> bool {
        with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .is_none_or(|data| data.lock().map_or(true, |d| d.initial_configure_sent))
        })
    }

    /// Compositor state for a client: our own clients carry `ClientState`, `XWayland` carries its own.
    pub fn client_compositor_state(client: &Client) -> &CompositorClientState {
        if let Some(data) = client.get_data::<ClientState>() {
            return &data.compositor;
        }
        if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        missing_client_compositor_state()
    }

    /// Advertise `wp_linux_drm_syncobj_v1` against the live scanout card. Called from the DRM paint
    /// path, so renderer rebuild/resume automatically retargets imported timelines to the new fd.
    #[cfg(feature = "drm")]
    pub(crate) fn ensure_drm_syncobj(&mut self, device: &smithay::backend::drm::DrmDeviceFd) {
        use smithay::wayland::drm_syncobj::DrmSyncobjState;
        if self.drm_syncobj.is_none() {
            let state = DrmSyncobjState::new::<State>(&self.display, device.clone());
            self.drm_syncobj = Some(state);
            self.drm_syncobj_device = Some(device.clone());
        } else if self.drm_syncobj_device.as_ref() != Some(device) {
            if let Some(state) = self.drm_syncobj.as_mut() {
                state.update_device(device.clone());
            }
            self.drm_syncobj_device = Some(device.clone());
        }
    }

    /// Withdraw the global when the scanout card is gone; clients must fall back to implicit sync.
    #[cfg(feature = "drm")]
    pub(crate) fn disable_drm_syncobj(&mut self) {
        if let Some(state) = self.drm_syncobj.take() {
            let global = state.into_global();
            self.display.remove_global::<State>(global);
        }
        self.drm_syncobj_device = None;
    }
}
