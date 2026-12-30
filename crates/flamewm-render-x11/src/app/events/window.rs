use super::*;

/// Most consecutive reactor turns that may defer the reactor callback while X input is queued.
/// A pointer burst coalesces inside the owner until the queue drains; the bound keeps timers and
/// reactor ticks from starving behind a sustained stream of input.
const REACTOR_DEFERRAL_LIMIT: u32 = 64;

/// Most consecutive trailing hover passes delivered before waiting for new input. A paint
/// re-tests hover under a still pointer and queues the owners' leave/enter; nothing else wakes
/// the reactor for that final state, so it is delivered here. The bound keeps an owner that
/// keeps moving the item under the pointer from spinning the loop.
const HOVER_TRAILING_LIMIT: u32 = 8;

impl X11App {
    /// Runs one document callback with this window's own Xft backend as the layout measure, so text
    /// a callback lays out matches paint. `ensure_xft` opens the backend first, so a callback that
    /// runs before the first paint also uses it and never opens the thread-wide default measure.
    /// `f` must not reach `self`: the backend is borrowed for its whole run.
    pub(crate) fn with_callback_text<R>(&mut self, scale: f32, f: impl FnOnce() -> R) -> R {
        self.ensure_xft();
        crate::xft::scoped_text_measure(self.xft.as_mut(), scale, f)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn event_loop_with_reactor<F, R, P>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
        reactor: &mut Reactor,
        on_reactor: &mut R,
        geometry: &WindowGeometrySlot,
        press_watch: &RawPressWatch,
        on_press: &mut P,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
        R: FnMut(&mut RuntimeDocument) -> Result<(), String>,
        P: FnMut(&RawPress, &mut RuntimeDocument) -> Result<(), String>,
    {
        // No unconditional redraw on entry; reactor ticks/damage drive paints.
        // Consecutive turns that deferred the reactor callback behind queued input.
        let mut deferred_reactor_turns: u32 = 0;
        // Reusable action-name buffers for hover notifications delivered outside the event loop.
        let mut buffers = ActionBuffers::default();
        // Consecutive trailing hover passes since the queue was last empty.
        let mut trailing_hover_passes: u32 = 0;
        loop {
            // SAFETY: the press watch is only read here; sync touches this app's live display.
            unsafe { self.sync_raw_press_observer(press_watch) };
            // A paint can queue a hover change for the owners while the pointer stops moving.
            // Deliver it and paint the response before the reactor may block: the change is the
            // trailing state of the last present, not a frame to drop.
            if self.pending_hover.is_empty() {
                trailing_hover_passes = 0;
            } else if self.pending_window_resize.is_none()
                && trailing_hover_passes < HOVER_TRAILING_LIMIT
            {
                trailing_hover_passes += 1;
                if self.flush_pending_hover(document, on_action, &mut buffers)? {
                    unsafe { self.redraw_if_dirty(document)? };
                }
                self.close_requested |= document.take_close_request();
                if self.close_requested {
                    return Ok(());
                }
            }
            // XNextEvent can leave already-read events in Xlib's queue after
            // single_event returns. Avoid blocking on the fd reactor in that case.
            // A throttled live backdrop refresh wakes the loop when it is due. While the window is
            // fully covered or hidden nothing it paints is visible, so that visual deadline is not
            // waited on; the uncover (update_obscured) repaints once and re-derives the due time.
            let visually_suspended = self.visually_suspended();
            let backdrop_wait = if visually_suspended {
                None
            } else {
                self.backdrop_deadline
                    .map(|deadline| deadline.saturating_duration_since(std::time::Instant::now()))
            };
            // A drop waiting on a silent source wakes at its stage timeout, so it cannot stay open.
            let stall_wait = self.xdnd_stall_wait();
            let gpu_idle_wait = crate::accel::gpu_idle_deadline()
                .map(|due| due.saturating_duration_since(std::time::Instant::now()));
            // A reactor callback held back behind input is owed: wait zero so it runs once the queue
            // has drained, instead of blocking for a wake that may never come.
            let timeout = reactor_wait_timeout(
                unsafe { XEventsQueued(self.display, 0) } > 0 || deferred_reactor_turns > 0,
                (!self.pending_damage.is_empty() && !self.paint_gated_by_visibility())
                    || self.pending_window_resize.is_some(),
                [backdrop_wait, stall_wait, gpu_idle_wait]
                    .into_iter()
                    .flatten()
                    .min(),
            );
            reactor
                .dispatch(timeout)
                .map_err(|error| error.to_string())?;
            crate::accel::release_idle_gpu(std::time::Instant::now());
            // A deadline that came due while suspended stays pending: the uncover marks Full and
            // refresh_window_backdrop consumes the stale snapshot exactly once.
            if !self.visually_suspended()
                && self
                    .backdrop_deadline
                    .is_some_and(|deadline| std::time::Instant::now() >= deadline)
            {
                self.backdrop_deadline = None;
                // Run the deferred recapture now instead of latching a Full repaint blindly: the
                // live composition may prove the sampled pixels unchanged. Only a real backdrop
                // change bumps the generation, and only that owes a paint; otherwise this wake
                // returns to blocking with no frame.
                let generation = self.window_backdrop.as_ref().map(|state| state.generation);
                // SAFETY: the display is live and owned by this app, on this thread.
                unsafe { self.refresh_window_backdrop() };
                if self.window_backdrop.as_ref().map(|state| state.generation) != generation {
                    self.mark_full();
                }
            }
            // SAFETY: the display is live and owned by this app.
            unsafe { self.expire_stalled_drop(document, on_action)? };
            // Queued X input defers the reactor callback. Its owner flushes held pointer motion
            // before the callback, so running it per event would stop the burst from coalescing.
            // Each deferred turn consumes one event; the bound forces a callback at least every
            // REACTOR_DEFERRAL_LIMIT + 1 turns. An empty queue always runs it; event_loop emits the
            // batch end when the queue drains, which delivers the motion held since the burst began.
            if self.input_backlog() && deferred_reactor_turns < REACTOR_DEFERRAL_LIMIT {
                deferred_reactor_turns += 1;
            } else {
                deferred_reactor_turns = 0;
                let scale = document.ui_scale();
                self.with_callback_text(scale, || on_reactor(document))?;
            }
            // A backdrop requested in this reactor turn is installed before the paint gate below.
            self.apply_window_backdrop_request(document);
            self.apply_window_title_request(document);
            // Pending geometry request (if any) is applied before the damage
            // gate so the resized window repaints in this same wake.
            let requested = geometry.take();
            unsafe { self.apply_window_geometry(document, requested)? };
            // Reactor callbacks may mutate the document without producing
            // an X event. The retained damage/revision gate presents that
            // mutation once and skips no-op wakes. Queued X events paint first.
            // SAFETY: self.display is the live display owned by this app.
            if unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } <= 0 {
                unsafe { self.flush_pending_window_resize(document, on_action)? };
                unsafe { self.redraw_if_dirty(document)? };
                self.close_requested |= document.take_close_request();
                if self.close_requested {
                    return Ok(());
                }
                // A drag requested by a callback that ran on an empty queue starts here; no X
                // event turn will follow to start it.
                unsafe { self.start_pending_file_drag() };
                continue;
            }
            self.single_event = true;
            // SAFETY: The caller owns the live X11 display and app resources.
            let handled = unsafe { self.event_loop(document, on_action) };
            // Cleared on the error path too: a callback error must not leave the next turn in
            // single-event mode, where the loop would return after one event.
            self.single_event = false;
            handled?;
            // An X event can change the title (a click on a tab, a key that changes folder); the loop may block
            // before the next turn, so the request is applied here as well.
            self.apply_window_title_request(document);
            // A UI request made while handling that event starts its modal XDND drag here.
            unsafe { self.start_pending_file_drag() };
            // The event may have opened a menu: arm before the next wake.
            unsafe { self.sync_raw_press_observer(press_watch) };
            unsafe { self.deliver_raw_presses(document, on_press)? };
            self.close_requested |= document.take_close_request();
            if self.close_requested {
                return Ok(());
            }
        }
    }

    /// True while more X input is already queued, so a paint can wait for the burst to drain.
    pub(super) fn input_backlog(&self) -> bool {
        // SAFETY: the display is live; the probe does not consume events.
        unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) > 0 }
    }

    pub(crate) fn hit_test(&self, document: &RuntimeDocument, x: f32, y: f32) -> Option<u32> {
        // A floating taskbar window: the strip between its bar and the screen edge routes to the
        // entry under it. Window pixels are the device pixels the pointer reports.
        if let Some((edge, thickness)) = self.dock_band {
            let layout = self.layout.as_ref()?;
            let scale = document.ui_scale();
            let band = crate::panel_band::band_rect(edge, self.width, self.height, thickness);
            let hit = |px: i32, py: i32| {
                let (sx, sy) = pointer_sample_point(px as f32, py as f32, scale);
                layout.hit_test_action(document, sx, sy)
            };
            return crate::panel_band::hit_in_panel(
                edge,
                band,
                x.floor() as i32,
                y.floor() as i32,
                hit,
            );
        }
        // A pointer pixel is painted when its center is covered, so sample the
        // center: a fractional layout edge (e.g. y=451.3) must not hide the
        // top pixel row that the retained paint already shows as the control.
        let (x, y) = pointer_sample_point(x, y, document.ui_scale());
        self.layout
            .as_ref()
            .and_then(|layout| layout.hit_test_action(document, x, y))
    }

    pub(crate) unsafe fn refresh_shape_mask(&self, document: &RuntimeDocument) {
        // A floating taskbar's input shape follows its entries, which move with every relayout.
        self.refresh_panel_input(document);
        // Retained path: derive VisualCoverage from the cached paint vector.
        // No layout clone, no command rebuild, no second coverage per frame.
        let Some(cached) = self.cached_paint.as_ref() else {
            return;
        };
        let backdrop_radius =
            super::render::backdrop_corner_radius_px(document, self.width, self.height);
        unsafe {
            self.refresh_shape_mask_from_coverage_scaled(
                &cached.commands,
                document.ui_scale(),
                backdrop_radius,
            )
        };
    }

    /// Makes the backbuffer hold the current window size. Grow-only pool: a window that
    /// still fits the existing capacity reuses the pixmap and its XRender picture, so a
    /// resize step costs no allocation. Shrinking happens only on settle (see below).
    pub(crate) unsafe fn recreate_backbuffer(&mut self) -> Result<(), String> {
        // The window already fits the retained capacity: no pixmap can change, so skip the
        // XGetGeometry round trip `root_extent` costs on every resize step.
        if self.width <= self.backbuffer_cap.0 && self.height <= self.backbuffer_cap.1 {
            return Ok(());
        }
        let root = self.root_extent();
        let target = super::backbuffer_pool::grown_capacity(
            self.backbuffer_cap,
            (self.width, self.height),
            root,
        );
        if target == self.backbuffer_cap {
            return Ok(());
        }
        // SAFETY: forwarded caller contract; the swap owns the display-live handles.
        unsafe { self.swap_backbuffer(target, root) }
    }

    /// Settle-time shrink: releases an oversized backbuffer once the resize has stopped.
    pub(crate) unsafe fn shrink_backbuffer_if_settled(&mut self) -> Result<(), String> {
        let root = self.root_extent();
        match super::backbuffer_pool::settled_capacity(
            self.backbuffer_cap,
            (self.width, self.height),
            root,
        ) {
            // SAFETY: forwarded caller contract; the swap owns the display-live handles.
            Some(target) => unsafe { self.swap_backbuffer(target, root) },
            None => Ok(()),
        }
    }

    /// Close-time release: once the popup is unmapped, shrink an oversized backbuffer to the
    /// window's own size. The window is not destroyed; reopen re-grows through the same path and
    /// marks the whole surface dirty so the first map repaints every pixel.
    pub(crate) unsafe fn release_backbuffer_on_unmap(&mut self) -> Result<(), String> {
        let need = (self.width, self.height);
        if need.0 == 0 || need.1 == 0 || self.backbuffer_cap == need {
            return Ok(());
        }
        // SAFETY: forwarded caller contract; the swap owns the display-live handles.
        let root = self.root_extent();
        unsafe { self.swap_backbuffer(need, root) }?;
        self.mark_full();
        Ok(())
    }

    /// Replaces the backbuffer pixmap with one of `capacity` pixels. `root` is the root extent the
    /// caller already queried, so a swap costs no second XGetGeometry round trip.
    pub(super) unsafe fn swap_backbuffer(
        &mut self,
        capacity: (u32, u32),
        root: (u32, u32),
    ) -> Result<(), String> {
        // Resize retarget lifecycle: checked replacement first, retarget
        // Xft/XRender (Pictures freed before Pixmaps on failure paths),
        // then swap + free the stale pixmap through the allocator ledger.
        // SAFETY: self.display and self.window are live handles owned by this app.
        let (root_w, root_h) = root;
        let (replacement, replacement_bytes) = unsafe {
            self.allocator.create_pixmap(
                self.display,
                self.window,
                capacity.0,
                capacity.1,
                self.depth as u32,
                root_w,
                root_h,
            )
        }
        .map_err(|error| format!("retained backbuffer resize: {error}"))?;
        // Free the old XRender destination Picture before the old Pixmap:
        // retarget creates the replacement picture first, then the backend
        // drops the stale picture; the stale pixmap is freed only after swap.
        if let Some(xft) = self.xft.as_mut() {
            // SAFETY: `replacement` is a fresh pixmap on the live display.
            unsafe { xft.set_drawable(replacement) };
        }
        if let Some(xrender) = self.xrender.as_mut() {
            // SAFETY: `replacement` is a fresh pixmap on the live display.
            if let Err(error) = unsafe { xrender.set_drawable(replacement) } {
                if let Some(xft) = self.xft.as_mut() {
                    // SAFETY: restore the previous live backbuffer on the same display.
                    unsafe { xft.set_drawable(self.backbuffer) };
                }
                // SAFETY: replacement is allocator-owned on self.display.
                unsafe {
                    self.allocator
                        .free_pixmap(self.display, replacement, replacement_bytes)
                };
                return Err(error);
            }
        }
        let previous = self.backbuffer;
        let previous_bytes = self.backbuffer_bytes;
        self.backbuffer = replacement;
        self.backbuffer_bytes = replacement_bytes;
        self.backbuffer_cap = capacity;
        refresh_backbuffer_gauge(replacement_bytes as u64);
        if let Some(surface) = self.surface.as_mut() {
            surface.pixmap = u64::from(replacement);
        }
        if previous != 0 {
            // Keep the old backbuffer alive until the replacement is
            // painted and bound via
            // bind_presented_backbuffer_as_window_background (first full
            // redraw after this swap). The server may still reference the
            // old pixmap as the window background; freeing it now would
            // leave a dangling background reference. Never bind the
            // unpainted replacement here.
            if let Some((stale, stale_bytes)) =
                self.retired_backbuffer.replace((previous, previous_bytes))
            {
                // Defensive: only one retired generation is expected; free
                // any superseded stale id that is not the bound background.
                if stale != 0 && stale != self.background_bound && stale != replacement {
                    unsafe {
                        self.allocator.free_pixmap(self.display, stale, stale_bytes);
                    }
                }
            }
        }
        Ok(())
    }
}
