use super::*;

impl State {
    /// Asks for a complete repaint of the tty backend: sets the coalescing dirty flag and pings the
    /// wake pipe, so the frame happens on the next loop turn instead of waiting for an unrelated
    /// event. Any number of calls before one paint cost a single frame.
    pub fn request_full_redraw(&self) {
        self.mirror_dirty.set(true);
        self.request_paint();
    }

    /// Repaint only: the frame has to show new pixels (pointer motion moves the cursor), but nothing
    /// the shell mirror reports has changed.
    pub fn request_paint(&self) {
        self.scene_dirty.set(true);
        self.request_cursor_paint();
    }

    /// Repaint for pointer motion only: the scene is unchanged, so the paint may reuse it and move the
    /// cursor element. The caller guarantees nothing else it draws changed (hover included).
    pub fn request_cursor_paint(&self) {
        // Pointer resize motion arrives at input rate and every paint is a full scene rebuild with
        // backdrop capture and blur. Gate those requests to 60/s with a trailing edge (port of
        // `flamewm-wm-x11/src/wm/resize_raster.rs`): the newest geometry still lands after motion
        // stops, so visuals and final geometry are unchanged.
        // The same gate is the hard ceiling for every scene rebuild (hover, popups, animations): a
        // pending scene repaint is never issued more than 60 times a second, and the newest state
        // still lands on the trailing edge. Cursor-only motion with a clean scene stays unpaced.
        if matches!(self.grab, Some(Grab::Resize { .. })) || self.scene_dirty.get() {
            let now = std::time::Instant::now();
            let mut gate = self.resize_pacing.get();
            gate.set_interval(self.paint_interval());
            let decision = gate.note(now, ());
            self.resize_pacing.set(gate);
            if let super::resize_pacing::PaintDecision::Wait(due) = decision {
                self.arm_resize_paint_timer(due.saturating_duration_since(now));
                return;
            }
        }
        self.redraw_dirty.set(true);
        self.request_winit_frame();
        self.ping_drm();
    }

    /// Minimum spacing of scene repaints: one output refresh, never faster than 60/s. A 144 Hz panel
    /// gains nothing from rebuilding the scene faster than a person can see it change, and a slow
    /// CPU pays for every rebuild; cursor-only motion is not gated and still tracks at input rate.
    fn paint_interval(&self) -> Duration {
        let refresh_mhz = self
            .output
            .current_mode()
            .map_or(60_000, |mode| mode.refresh)
            .clamp(30_000, 60_000);
        Duration::from_micros(1_000_000_000 / u64::try_from(refresh_mhz).unwrap_or(60_000))
    }

    /// Pings the tty backend; a closed source only reports an error, which is nothing the
    /// compositor can act on. The ping coalesces in the kernel.
    fn ping_drm(&self) {
        if let Some(waker) = self.drm_waker.as_ref() {
            let () = waker.borrow_mut().ping();
        }
    }

    /// Arms one bounded timer so a paced resize request still gets its trailing paint even when no
    /// other event wakes the loop. Idle time never arms a timer (`remaining` is `None` then).
    pub(super) fn arm_resize_paint_timer(&self, wait: Duration) {
        if self.resize_paint_timer_armed.replace(true) {
            return;
        }
        let armed = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(wait),
            |_, (), state| {
                let _span = crate::profile::timer();
                state.resize_paint_timer_armed.set(false);
                let mut gate = state.resize_pacing.get();
                let now = std::time::Instant::now();
                if gate.remaining(now).is_some_and(|left| left.is_zero()) {
                    let _ = gate.take_due(now);
                }
                state.resize_pacing.set(gate);
                state.redraw_dirty.set(true);
                state.request_winit_frame();
                state.ping_drm();
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if armed.is_err() {
            self.resize_paint_timer_armed.set(false);
            // Without a timer, fall back to the unpaced paint rather than lose the last frame.
            self.redraw_dirty.set(true);
            self.request_winit_frame();
            self.ping_drm();
        }
    }

    /// Defers a full-scene build that the tty build budget refused. The scene change stays owed
    /// (`scene_dirty` is set again, so nothing is dropped) and the paced timer wakes the loop after
    /// `wait` to try the build again.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn defer_scene_build(&self, wait: Duration) {
        self.scene_dirty.set(true);
        self.arm_resize_paint_timer(wait);
    }

    /// True when the host window draws the pointer itself: a named theme cursor (or none). Client
    /// cursor surfaces stay software-drawn. Pointer motion then needs no frame at all.
    pub fn host_draws_pointer_status(status: &CursorImageStatus) -> bool {
        matches!(
            status,
            CursorImageStatus::Named(_) | CursorImageStatus::Hidden
        )
    }

    /// Recomputes [`Self::cursor_status`]: a decoration resize cursor under the pointer wins over
    /// the client's request, which is kept so leaving the handle restores it.
    pub fn refresh_cursor_status(&mut self) {
        let wanted = match self.decor_cursor {
            Some(icon) => CursorImageStatus::Named(icon),
            None => self.client_cursor_status.clone(),
        };
        if wanted != self.cursor_status {
            self.cursor_status = wanted;
            self.sync_host_cursor();
            // A pointer image change moves no window: the cursor elements are rebuilt on every paint, so
            // the cursor-only repaint shows the new image without rebuilding the scene.
            self.request_cursor_paint();
        }
    }

    /// True when `surface` is the client's current pointer image. Its commits change only the cursor,
    /// so they take the cursor-only repaint instead of a full scene rebuild.
    pub fn is_client_cursor_surface(&self, surface: &WlSurface) -> bool {
        matches!(&self.client_cursor_status, CursorImageStatus::Surface(current) if current == surface)
    }

    /// Nested winit only: mirrors the pointer image onto the host window. A surface or hidden
    /// cursor hides the host pointer; the software cursor then draws the surface, if any.
    pub fn sync_host_cursor(&self) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let window = backend.window();
        match &self.cursor_status {
            CursorImageStatus::Named(icon) => {
                window.set_cursor_visible(true);
                window.set_cursor(*icon);
            }
            CursorImageStatus::Hidden | CursorImageStatus::Surface(_) => {
                window.set_cursor_visible(false);
            }
        }
    }

    /// Installs the tty wake pipe. Called once by `drm::init`; the nested backend never sets it.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn set_drm_waker(&mut self, waker: Ping) {
        self.drm_waker = Some(RefCell::new(waker));
    }

    /// True while a repaint is outstanding. The tty backend uses it to know that a client frame
    /// callback wants a frame even before the scene is rebuilt.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn redraw_pending(&self) -> bool {
        self.redraw_dirty.get()
    }

    /// Consumes the pending request: the paint that takes it is the one that answers it.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn take_redraw(&self) -> bool {
        self.redraw_dirty.replace(false)
    }

    /// Consumes the scene-change flag: true when the next paint must rebuild every element.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn take_scene_dirty(&self) -> bool {
        self.scene_dirty.replace(false)
    }

    /// Consumes the mirror-change flag set by `request_full_redraw`.
    pub fn take_mirror_dirty(&self) -> bool {
        self.mirror_dirty.replace(false)
    }

    /// Records that the loop has to end as a startup failure (the tty backend's first-frame
    /// deadline calls this before stopping the loop). `main` reads it afterwards and exits non-zero,
    /// so the backend is torn down and the console comes back instead of a dead black VT.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub fn report_startup_failure(&self, reason: &'static str) {
        self.startup_failure.set(Some(reason));
    }

    /// The startup failure recorded during the run, if any.
    pub fn startup_failure(&self) -> Option<&'static str> {
        self.startup_failure.get()
    }

    /// True while the session still owes a desktop: autostart clients are configured but `XWayland`
    /// never became ready, so nothing can ever map a window.
    ///
    /// The first frame is presented before `XWayland` is even spawned, and it only ever contains the
    /// clear colour plus the cursor, so a completed flip is no evidence that a desktop will appear.
    /// This is the condition the post-present content deadline watches.
    pub fn desktop_pending(&self) -> bool {
        self.xwm.is_none() && !self.autostart.is_empty()
    }

    pub fn request_redraw(&self) {
        self.request_full_redraw();
    }

    /// Repaint for a pointer move that changed no scene pixels. Nested with a host-drawn pointer the
    /// host window moves its own cursor, so the move needs no frame at all; everything else takes
    /// the cursor repaint (`request_cursor_paint`).
    pub fn request_pointer_motion_paint(&self) {
        let host_draws =
            self.backend.is_some() && Self::host_draws_pointer_status(&self.cursor_status);
        if pointer_motion_needs_frame(host_draws, matches!(self.grab, Some(Grab::Resize { .. }))) {
            self.request_cursor_paint();
        }
    }

    /// Asks the nested window for a frame, at most one per [`WINIT_FRAME_INTERVAL`]. Pointer
    /// motion arrives at input rate and every frame is a full software repaint, so a burst of
    /// requests inside one interval collapses into a single timer-driven redraw.
    fn request_winit_frame(&self) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let now = std::time::Instant::now();
        let Some(last) = self.winit_frame_at.get() else {
            return backend.window().request_redraw();
        };
        let elapsed = now.duration_since(last);
        if elapsed >= WINIT_FRAME_INTERVAL {
            return backend.window().request_redraw();
        }
        if self.winit_frame_armed.replace(true) {
            return;
        }
        let armed = self.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(
                WINIT_FRAME_INTERVAL.saturating_sub(elapsed),
            ),
            |_, (), state| {
                let _span = crate::profile::timer();
                state.winit_frame_armed.set(false);
                if let Some(backend) = state.backend.as_ref() {
                    backend.window().request_redraw();
                }
                smithay::reexports::calloop::timer::TimeoutAction::Drop
            },
        );
        if armed.is_err() {
            self.winit_frame_armed.set(false);
            backend.window().request_redraw();
        }
    }

    /// Records that the nested window has just painted, starting the next pacing interval.
    pub fn note_winit_frame(&self) {
        self.winit_frame_at.set(Some(std::time::Instant::now()));
    }
}

/// Whether a pointer move that changes no scene pixels still owes the window a frame. A host-drawn
/// pointer in the nested window needs none (the host moves its own cursor); a resize grab keeps
/// its paced repaint.
pub(crate) const fn pointer_motion_needs_frame(host_draws: bool, resizing: bool) -> bool {
    resizing || !host_draws
}

#[cfg(test)]
mod pointer_motion_frame_tests {
    use super::pointer_motion_needs_frame;

    #[test]
    fn host_drawn_pointer_motion_needs_no_frame() {
        assert!(!pointer_motion_needs_frame(true, false));
    }

    #[test]
    fn software_cursor_motion_still_needs_a_frame() {
        assert!(pointer_motion_needs_frame(false, false));
    }

    #[test]
    fn resize_motion_keeps_its_paced_frame_even_with_host_pointer() {
        assert!(pointer_motion_needs_frame(true, true));
    }
}
