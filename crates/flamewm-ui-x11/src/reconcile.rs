use flamewm_render_core::RuntimeDocument;

use crate::{SurfaceHandle, SurfaceRuntime, UiBackendError};

pub fn reconcile<F>(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    mutation: F,
) -> Result<(), UiBackendError>
where
    F: FnOnce(&mut RuntimeDocument) -> Result<(), String>,
{
    let document = runtime.document_mut(surface)?;
    mutation(document).map_err(UiBackendError::Document)?;
    // A no-op mutation leaves no damage: repainting the surface would be a wasted frame.
    if document.peek_damage().is_empty() {
        return Ok(());
    }
    runtime.redraw(surface)
}

pub fn update<F>(
    runtime: &mut SurfaceRuntime,
    surface: SurfaceHandle,
    mutation: F,
) -> Result<(), UiBackendError>
where
    F: FnOnce(&mut RuntimeDocument),
{
    let document = runtime.document_mut(surface)?;
    mutation(document);
    if document.peek_damage().is_empty() {
        return Ok(());
    }
    runtime.redraw(surface)
}
