//! Transactional geometry commit + presenter helpers on X11App.

use super::*;
use crate::WindowGeometry;

impl X11App {
    /// Transactional geometry commit: retained size -> backbuffer ->
    /// retarget Xft/XRender -> resize window -> shape -> repaint -> flush.
    /// Any failure aborts before partial state; the error is never swallowed.
    pub(crate) unsafe fn commit_geometry(
        &mut self,
        document: &RuntimeDocument,
        width: u32,
        height: u32,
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
        unsafe { XResizeWindow(self.display, self.window, commit.width, commit.height) };
        if let Err(error) = unsafe { self.redraw(document) } {
            return Err(presenter_error(&error));
        }
        unsafe { self.refresh_shape_mask(document) };
        unsafe { XFlush(self.display) };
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
        let (width, height) = crate::device_scale::logical_viewport(
            self.width,
            self.height,
            document.ui_scale(),
        );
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
