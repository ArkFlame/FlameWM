use super::*;

/// Whether the root payload identity changed. An in-place repaint of the same pixmap at the same
/// origin and size is not a new desktop framebuffer, even though its pixels changed.
fn desktop_frame_identity_changed(
    previous: Option<(Pixmap, i32, i32, u32, u32)>,
    current: (Pixmap, i32, i32, u32, u32),
) -> bool {
    previous != Some(current)
}

/// Pure Expose-restore decision. The bound pixmap only restores a complete frame: a region paint
/// rewrites part of the backbuffer and leaves the rest at the previous frame, so an Expose of an
/// area a moving window uncovered would otherwise restore stale pixels (the maroon band after a
/// held-button titlebar move) until an unrelated resize forced a full repaint. `full_base_valid`
/// is the backbuffer's region-paint base latch: false immediately after any region paint, true
/// after a full paint.
fn background_restores_exposure(
    role: X11WindowRole,
    backbuffer: Pixmap,
    background_bound: Pixmap,
    presented_size: Option<(u32, u32)>,
    scene_size: (u32, u32),
    full_base_valid: bool,
) -> bool {
    role == X11WindowRole::Desktop
        && backbuffer != 0
        && background_bound == backbuffer
        && presented_size == Some(scene_size)
        && full_base_valid
}

/// Read side of the Expose fast path, split out so a test can drive the production latch write
/// through the same decision the live `exposure_restored_by_background` method uses.
pub(crate) fn exposure_restored_from_state(
    role: X11WindowRole,
    backbuffer: Pixmap,
    background_bound: Pixmap,
    presented_size: Option<(u32, u32)>,
    scene_size: (u32, u32),
    latch: bool,
) -> bool {
    background_restores_exposure(
        role,
        backbuffer,
        background_bound,
        presented_size,
        scene_size,
        latch,
    )
}

impl X11App {
    /// Present per SurfaceAlphaMode: composited/shape via backbuffer copy,
    /// opaque fallback paints flattened pixels (already flattened in pixel()).
    ///
    /// Owner of the retained background pixmap: binds the presented
    /// backbuffer via XSetWindowBackgroundPixmap so expose repaints reuse
    /// the last painted frame without recompute. Never binds an unpainted
    /// pixmap: callers paint first, then call this, then present. The
    /// previously retired pixmap (kept alive across resize) is released
    /// only after the replacement is bound.
    pub(crate) unsafe fn bind_presented_backbuffer_as_window_background(
        &mut self,
    ) -> Result<(), String> {
        if self.backbuffer == 0 {
            return Err("no backbuffer to bind as window background".to_string());
        }
        // Painted by contract: redraw paints before binding; expose returns
        // only via present_retained (retained scene) or redraw.
        let (should_bind, _) = background_bind_plan(
            self.backbuffer,
            self.background_bound,
            self.retired_backbuffer,
            true,
        );
        if should_bind {
            unsafe { XSetWindowBackgroundPixmap(self.display, self.window, self.backbuffer) };
            self.background_bound = self.backbuffer;
        }
        self.release_retired_after_bind();
        Ok(())
    }

    /// Publishes the presented desktop frame on the root ([`crate::backdrop::DESKTOP_FRAME_PROPERTY`])
    /// with the next present serial only when the payload identity (backbuffer, origin, size)
    /// changed: a first publish, a new pixmap, a move or a resize. A cursor, hover, marquee or
    /// selection-only repaint uses the same backbuffer, origin and size, so readers already hold
    /// that framebuffer: no property is written and no serial is burned, whether the repaint was
    /// incremental or full.
    pub(super) unsafe fn publish_desktop_frame(&mut self) {
        // The root origin is queried on every publish: the desktop can move (XMoveResizeWindow)
        // without its backbuffer or size changing, and readers would then sample the wrong rect.
        let root = unsafe { XRootWindow(self.display, self.screen) };
        // A synchronous round trip per desktop frame. Skip it while the cached origin is current:
        // every move arrives as a ConfigureNotify (which clears the cache), and queued events are
        // drained first so a pending move is never missed.
        let pending = unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } > 0;
        let (x, y) = match root_origin_reuse(self.root_origin, pending) {
            Some(origin) => origin,
            None => {
                let (mut x, mut y, mut child) = (0, 0, 0);
                unsafe {
                    crate::xlib_ext::XTranslateCoordinates(
                        self.display,
                        self.window,
                        root,
                        0,
                        0,
                        &mut x,
                        &mut y,
                        &mut child,
                    )
                };
                self.root_origin = Some((x, y));
                (x, y)
            }
        };
        let identity = (self.backbuffer, x, y, self.width, self.height);
        if !desktop_frame_identity_changed(self.published_desktop_frame_identity, identity) {
            return;
        }
        let serial = self
            .published_desktop_frame
            .map_or(0, |last| last.wrapping_add(1));
        let atom = unsafe { self.desktop_frame_atom() };
        let data: [std::os::raw::c_long; 6] = [
            std::os::raw::c_long::try_from(self.backbuffer).unwrap_or(std::os::raw::c_long::MAX),
            std::os::raw::c_long::from(x),
            std::os::raw::c_long::from(y),
            std::os::raw::c_long::try_from(self.width).unwrap_or(std::os::raw::c_long::MAX),
            std::os::raw::c_long::try_from(self.height).unwrap_or(std::os::raw::c_long::MAX),
            std::os::raw::c_long::try_from(serial).unwrap_or(std::os::raw::c_long::MAX),
        ];
        // SAFETY: six 32-bit property units, matching format 32 (c_long items).
        unsafe {
            XChangeProperty(
                self.display,
                root,
                atom,
                XA_CARDINAL,
                32,
                PROP_MODE_REPLACE,
                data.as_ptr().cast(),
                6,
            );
        }
        self.published_desktop_frame = Some(serial);
        self.published_desktop_frame_identity = Some(identity);
    }

    /// Deletes the published desktop frame: its pixmap is about to be freed.
    pub(crate) unsafe fn withdraw_desktop_frame(&mut self) {
        let root = unsafe { XRootWindow(self.display, self.screen) };
        let atom = unsafe { self.desktop_frame_atom() };
        unsafe { XDeleteProperty(self.display, root, atom) };
        self.published_desktop_frame = None;
        self.published_desktop_frame_identity = None;
    }

    pub(super) unsafe fn desktop_frame_atom(&mut self) -> Atom {
        if self.desktop_frame_atom == 0 {
            self.desktop_frame_atom = crate::app::intern_cached(
                self.display,
                crate::backdrop::DESKTOP_FRAME_PROPERTY,
                false,
            );
        }
        self.desktop_frame_atom
    }

    /// Whether the server already restored an exposed area of the desktop surface: its window
    /// background is the backbuffer holding the last presented frame at the current size, so
    /// repainting would only rewrite identical pixels. Limited to the desktop, the root-sized
    /// surface every moving window and outline exposes; other surfaces keep repainting, since a
    /// resize can leave their window edges different from the retained backbuffer.
    pub(crate) fn exposure_restored_by_background(&self) -> bool {
        exposure_restored_from_state(
            self.role,
            self.backbuffer,
            self.background_bound,
            self.presented_size,
            (self.width, self.height),
            self.region_base_valid,
        )
    }

    pub(super) fn release_retired_after_bind(&mut self) {
        let Some((pixmap, bytes)) = self.retired_backbuffer.take() else {
            return;
        };
        if pixmap == 0 || pixmap == self.background_bound {
            if pixmap != 0 {
                self.retired_backbuffer = Some((pixmap, bytes));
            }
            return;
        }
        unsafe {
            self.allocator.free_pixmap(self.display, pixmap, bytes);
        }
        refresh_backbuffer_gauge(self.backbuffer_bytes as u64);
    }
}

/// Pure background-pixmap lifecycle decision.
// Returns (should_bind, releasable_retired): never bind 0 or an unpainted
// replacement (painted=false); bind only when the painted backbuffer
// differs from bound; release retired only after the new pixmap is bound.
pub(crate) fn background_bind_plan(
    backbuffer: Pixmap,
    background_bound: Pixmap,
    retired: Option<(Pixmap, usize)>,
    painted: bool,
) -> (bool, bool) {
    if backbuffer == 0 || !painted {
        return (false, false);
    }
    let should_bind = background_bound != backbuffer;
    let releasable = match retired {
        Some((pixmap, _)) => pixmap != 0 && pixmap != backbuffer && should_bind,
        None => false,
    };
    (should_bind, releasable)
}

impl X11App {
    /// Clears the GC clip only when the tracked state is unknown or still set, instead of
    /// re-issuing the two requests before every copy. `Some(None)` is exactly the state where
    /// the clip mask is empty and the clip origin is `(0, 0)`.
    pub(crate) fn reset_gc_clip(&mut self) {
        if self.gc_clip == Some(None) {
            return;
        }
        unsafe { XSetClipMask(self.display, self.gc, 0) };
        unsafe { XSetClipOrigin(self.display, self.gc, 0, 0) };
        self.gc_clip = Some(None);
    }

    pub(crate) unsafe fn present_scene(&mut self) -> Result<(), String> {
        // A geometry commit presents after the window has its new geometry.
        if self.defer_window_output {
            return Ok(());
        }
        // The first presentation maps the window, so its span is the window's first paint.
        let _first_paint = self
            .initial_map_pending
            .then(|| flamewm_profiler::start("x11.first_paint"));
        self.reset_gc_clip();
        {
            let _copy_guard = flamewm_profiler::start("render.copy");
            unsafe {
                XCopyArea(
                    self.display,
                    self.backbuffer,
                    self.window,
                    self.gc,
                    0,
                    0,
                    self.width,
                    self.height,
                    0,
                    0,
                )
            };
        }
        {
            let _flush_guard = flamewm_profiler::start("render.flush");
            // XCopyArea precedes XMapWindow on first presentation, so first
            // observable frame is the finished document rather than black.
            if self.initial_map_pending {
                unsafe { XMapWindow(self.display, self.window) };
                if self.role == X11WindowRole::PopupMenu {
                    // Override-redirect popups are never focused by the WM; typing needs focus.
                    // SAFETY: live display and the window just mapped above.
                    unsafe {
                        crate::surface_controller::raw_press::XSetInputFocus(
                            self.display,
                            self.window,
                            crate::surface_controller::raw_press::REVERT_TO_POINTER_ROOT,
                            0,
                        );
                    }
                }
                self.initial_map_pending = false;
            }
            unsafe { XFlush(self.display) };
        }
        Ok(())
    }
}

#[cfg(test)]
mod desktop_frame_publication_tests {
    use super::desktop_frame_identity_changed;

    #[test]
    fn marquee_repaint_into_same_framebuffer_does_not_publish() {
        let identity = (7, 0, 0, 1920, 1080);
        assert!(!desktop_frame_identity_changed(Some(identity), identity));
    }

    #[test]
    fn first_publish_new_pixmap_move_and_resize_do_publish() {
        let identity = (7, 0, 0, 1920, 1080);
        assert!(desktop_frame_identity_changed(None, identity));
        assert!(desktop_frame_identity_changed(
            Some(identity),
            (8, 0, 0, 1920, 1080)
        ));
        assert!(desktop_frame_identity_changed(
            Some(identity),
            (7, 10, 0, 1920, 1080)
        ));
        assert!(desktop_frame_identity_changed(
            Some(identity),
            (7, 0, 0, 3840, 1080)
        ));
    }
}

#[cfg(test)]
mod exposure_restore_tests {
    use super::super::{PixelRegion, RedrawPlan, redraw_finish_plan, write_redraw_finish};
    use super::{X11WindowRole, background_restores_exposure, exposure_restored_from_state};

    /// A held-button titlebar move uncovers desktop pixels. Only a fully presented backbuffer may
    /// restore them: a region paint leaves part of the pixmap at the previous frame, which was the
    /// stale maroon band that survived until a resize forced a full repaint.
    #[test]
    fn a_region_painted_backbuffer_cannot_restore_a_move_exposure() {
        let size = (1600, 900);
        let restored = |base_valid| {
            background_restores_exposure(X11WindowRole::Desktop, 7, 7, Some(size), size, base_valid)
        };
        assert!(
            restored(true),
            "a full frame is still restored by the server"
        );
        assert!(!restored(false), "a mixed region-paint frame must repaint");
    }

    /// Regression for the stale-repaint loop: render.rs clears the latch when a Region paint
    /// starts and must keep it false when that paint completes. The Expose after it must repaint,
    /// not restore the mixed old/new backbuffer. A later Full redraw restores the fast path.
    #[test]
    fn expose_after_a_completed_region_redraw_repaints() {
        let size = (1600, 900);
        let region = PixelRegion {
            x: 10,
            y: 20,
            width: 120,
            height: 8,
        };
        // Drive the exact latch write redraw performs, then feed that latch through the same
        // read path the Expose handler uses.
        let mut latch = true;
        write_redraw_finish(&mut latch, RedrawPlan::Region(region));
        assert!(
            !latch,
            "a completed Region redraw must not restore a full base"
        );
        assert!(
            !exposure_restored_from_state(X11WindowRole::Desktop, 7, 7, Some(size), size, latch),
            "Expose after a region redraw must repaint instead of restoring stale pixels"
        );
        write_redraw_finish(&mut latch, RedrawPlan::Full);
        assert!(latch);
        assert!(
            exposure_restored_from_state(X11WindowRole::Desktop, 7, 7, Some(size), size, latch),
            "Full-frame fast path is preserved"
        );
        // Pure plan checks stay, but are no longer the whole regression test.
        assert!(!redraw_finish_plan(RedrawPlan::Region(region)).base_valid);
        assert!(redraw_finish_plan(RedrawPlan::Full).base_valid);
    }

    /// The other guards stay intact: only the bound desktop pixmap at the current size counts.
    #[test]
    fn exposure_restore_is_scoped_to_the_current_bound_desktop_frame() {
        let size = (1600, 900);
        assert!(!background_restores_exposure(
            X11WindowRole::Normal,
            7,
            7,
            Some(size),
            size,
            true,
        ));
        assert!(!background_restores_exposure(
            X11WindowRole::Desktop,
            7,
            8,
            Some(size),
            size,
            true,
        ));
        assert!(!background_restores_exposure(
            X11WindowRole::Desktop,
            7,
            7,
            None,
            size,
            true,
        ));
        assert!(!background_restores_exposure(
            X11WindowRole::Desktop,
            7,
            7,
            Some((1280, 800)),
            size,
            true,
        ));
        assert!(!background_restores_exposure(
            X11WindowRole::Desktop,
            0,
            0,
            Some(size),
            size,
            true,
        ));
    }
}
