use super::*;

/// Borrowed X connection fd wrapper for reactor registration.
/// The display outlives the registration; calloop never owns the fd.
pub(super) struct ReactorPebble(pub(super) RawFd);

impl AsFd for ReactorPebble {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        unsafe { std::os::fd::BorrowedFd::borrow_raw(self.0) }
    }
}

impl AsRawFd for ReactorPebble {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

impl Drop for SurfaceController {
    fn drop(&mut self) {
        // Null guard mirrors ExternalDecorationRenderer::drop. On a broken
        // X connection (IO-error latch set) skip per-surface X teardown and
        // XCloseDisplay entirely: the fd may stay open so fd probes see
        // "alive", yet any X call touches dead state (SIGSEGV). Forgetting
        // leaks client-side state the dead server can no longer free; the
        // normal path is unchanged (surfaces -> windows -> close).
        if self.display.is_null()
            || x_io_broken()
            || x_error_seen()
            || !display_fd_alive(self.display)
        {
            let surfaces = std::mem::take(&mut self.surfaces);
            std::mem::forget(surfaces);
            self.windows.clear();
            let deferred = std::mem::take(&mut self.deferred_native_libraries);
            std::mem::forget(deferred);
            return;
        }
        if let Some(Some(scene)) = self.live_scene.as_mut() {
            // SAFETY: the display owner has verified a live connection; the scene's pictures and
            // damage objects are freed on this display before it closes.
            unsafe { scene.release(self.display) };
        }
        for popup in self.popup_live.values_mut() {
            // SAFETY: the display has been checked above and is still owned here.
            unsafe { popup.scene.release(self.display) };
        }
        // Restore the focus that open handoffs displaced while their windows still exist.
        // SAFETY: the display was verified live at the top of this drop and is still open here.
        unsafe { self.focus_handoffs.release_all(self.display) };
        let mut deferred_native = std::mem::take(&mut self.deferred_native_libraries);
        for instance in self.surfaces.values_mut() {
            // SAFETY: the display owner has verified a live connection, and
            // this owner retains every dynamic handle beyond XCloseDisplay.
            deferred_native.push(unsafe { instance.app.take_deferred_native_libraries() });
        }
        self.surfaces.clear();
        self.windows.clear();
        // SAFETY: the display was verified live at the top of this drop, and is still open here.
        unsafe { crate::device_scale::unwatch(self.display) };
        // Purge this display's atom and XI opcode caches before the close, as `X11App::drop` does: a
        // Display address reused by a later connection must not inherit stale entries.
        crate::app::forget_atoms_for_display(self.display);
        crate::surface_controller::forget_raw_press_opcode_for_display(self.display);
        unsafe {
            XCloseDisplay(self.display);
        }
        drop(deferred_native);
    }
}

/// Records a failed native call in the X error latch, then passes the error through.
pub(super) fn mark_x_error(error: String) -> String {
    mark_x_error_seen();
    error
}

/// Releases a popup's held pointer grab and its input-focus handoff, if it holds either. Focus is
/// restored by the handoff stack, so a surface closed under another handoff keeps the outer one.
pub(super) fn drop_popup_grab(
    display: *mut Display,
    root: Window,
    selection: &mut RawPressSelection,
    handoffs: &mut FocusHandoffs,
    id: SurfaceId,
    app: &mut crate::app::X11App,
) {
    if app.pointer_grabbed {
        unsafe { release_popup_presses(display, root, selection, id) };
        app.pointer_grabbed = false;
    }
    // SAFETY: the controller owns the live display; release is a no-op without a frame.
    unsafe { handoffs.release(display, id) };
    // The focus frame is gone, so a later primary press must not re-take focus for this surface.
    app.keyboard_focus_held = false;
}

/// Keeps a dock's strut, rounded mask, and root-space origin in step with its window rect.
pub(super) fn sync_dock_geometry(
    display: *mut Display,
    instance: &mut SurfaceInstance,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) {
    // Live root size: Xlib's cached screen size is not refreshed by a RandR mode change, so the
    // strut edge would be computed against the pre-resize root (1280x800 vs 1024x768).
    let (root_w, root_h) = crate::app::display_extent(display, instance.app.screen);
    crate::app::apply_dock_strut(
        instance.app.display,
        instance.app.window,
        root_w,
        root_h,
        instance.dock_edge,
        instance.dock_bar,
        x,
        y,
        w,
        h,
    );
    apply_dock_mask(instance, w, h, dock_resize_mask_plan(instance.dock_radius));
}

/// True while the X connection fd still exists. After an X IO error the
/// fd is gone; probing via /proc needs std only (no new deps).
pub(super) fn display_fd_alive(display: *mut Display) -> bool {
    let fd = unsafe { XConnectionNumber(display) };
    if fd < 0 {
        return false;
    }
    std::path::Path::new(&format!("/proc/self/fd/{fd}")).exists()
}
