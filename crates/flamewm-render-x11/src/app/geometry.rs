//! Transactional geometry commit + presenter helpers on X11App.

use super::*;
use crate::WindowGeometry;

impl X11App {
    /// Transactional geometry commit: retained size -> backbuffer -> paint off screen ->
    /// one window geometry request -> shape -> present -> flush.
    /// Any failure aborts before partial state; the error is never swallowed.
    ///
    /// The window changes only after the new frame is bound as its background, so the server
    /// fills the resized window with it: no empty or stale frame. `origin` (device px) makes the
    /// move part of the same request; a separate move would show the new size at the old position
    /// (a growing bottom-anchored popup would cover the taskbar).
    pub(crate) unsafe fn commit_geometry(
        &mut self,
        document: &RuntimeDocument,
        width: u32,
        height: u32,
        origin: Option<(i32, i32)>,
    ) -> Result<(), String> {
        let commit = GeometryCommit::new(width, height).map_err(|e| presenter_error(&e))?;
        if commit.width == self.width && commit.height == self.height {
            return Ok(());
        }
        let (prev_w, prev_h) = (self.width, self.height);
        self.width = commit.width;
        self.height = commit.height;
        if let Err(error) = unsafe { self.recreate_backbuffer() } {
            self.width = prev_w;
            self.height = prev_h;
            return Err(presenter_error(&error));
        }
        // Only a window on screen can flash. A hidden one keeps the plain order (resize, then paint):
        // deferring its paint left the next show without a frame.
        if origin.is_none() {
            unsafe { XResizeWindow(self.display, self.window, commit.width, commit.height) };
        }
        // A region paint copies straight to the window; only a full paint can be deferred.
        self.region_force_full = true;
        self.defer_window_output = origin.is_some();
        let painted = unsafe { self.redraw(document) };
        self.defer_window_output = false;
        // Move even after a failed paint: the retained size is already the new one.
        if let Some((x, y)) = origin {
            unsafe {
                XMoveResizeWindow(self.display, self.window, x, y, commit.width, commit.height)
            };
        }
        if let Err(error) = painted {
            return Err(presenter_error(&error));
        }
        unsafe { self.refresh_shape_mask(document) };
        if let Err(error) = unsafe { self.present_scene() } {
            return Err(presenter_error(&error));
        }
        // Geometry commit is only legal from Projected; later states keep
        // their stage (commit is idempotent, not a backward transition).
        if self.presentation == PresentationState::Projected {
            self.presentation = self
                .presentation
                .advance_to(PresentationState::GeometryCommitted)?;
        }
        Ok(())
    }

    /// Apply a requested move+size to the app window, then run the same
    /// transactional commit as any other geometry change. `None` is a no-op.
    pub(crate) unsafe fn apply_window_geometry(
        &mut self,
        document: &RuntimeDocument,
        request: Option<WindowGeometry>,
    ) -> Result<(), String> {
        let Some(request) = request else {
            return Ok(());
        };
        if request.width == 0 || request.height == 0 {
            return Err(presenter_error("window geometry request must be non-empty"));
        }
        unsafe {
            crate::surface_controller::SurfaceController::move_app_window_geometry(
                self, document, request,
            )
        }
    }

    /// Re-reads `_FLAMEWM_DEVICE_SCALE` after the compositor republished it (or removed it, which reads
    /// as 1.0) and re-lays out at the new scale. The X window keeps its device-pixel size, so the
    /// logical viewport and the document scale both change; pointer events convert with the new scale
    /// from their next delivery on.
    pub(crate) unsafe fn apply_device_scale_change(
        &mut self,
        document: &mut RuntimeDocument,
    ) -> Result<(), String> {
        // SAFETY: the display is live and owned by this app.
        unsafe { crate::device_scale::refresh(self.display) };
        let before = document.ui_scale();
        document.set_ui_scale(crate::device_scale::device_scale() as f32)?;
        if document.ui_scale() == before {
            return Ok(());
        }
        let (width, height) =
            crate::device_scale::logical_viewport(self.width, self.height, document.ui_scale());
        document.set_live_viewport((width, height));
        self.mark_full();
        // SAFETY: window and display are live; the shape follows the logical layout.
        unsafe { self.refresh_shape_mask(document) };
        Ok(())
    }

    /// Record MapNotify arrival: Painted -> Mapped; error otherwise.
    pub(crate) fn note_mapped(&mut self) -> Result<(), String> {
        self.presentation = self.presentation.note_mapped()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_resize_paints_off_screen_then_changes_geometry_once_then_presents() {
        let source = include_str!("geometry.rs");
        let body = source.split_once("fn commit_geometry(").unwrap().1;
        let at = |needle: &str| body.find(needle).unwrap();
        let paint = at("self.redraw(document)");
        let geometry = at("XMoveResizeWindow(");
        assert!(at("self.defer_window_output = origin.is_some()") < paint);
        assert!(paint < at("self.defer_window_output = false"));
        assert!(paint < geometry);
        assert!(geometry < at("self.present_scene()"));
    }
}
