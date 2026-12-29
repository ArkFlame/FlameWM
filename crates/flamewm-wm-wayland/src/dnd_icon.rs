//! Drag-and-drop icon: the surface a client attaches to its drag (`wl_data_device.start_drag`).
//!
//! The surface is kept while a client-initiated drag runs and drawn at the pointer, the way the
//! client cursor surface is drawn (see `cursor.rs`). It is dropped when the drag ends, and pruned
//! once its surface dies. Nothing is drawn while the session is locked.

use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::surface::render_elements_from_surface_tree;
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Physical, Point};

use crate::render::Elem;

/// The icon surface of the running drag and its offset from the pointer, in logical pixels.
#[derive(Debug, Clone)]
pub struct DndIcon {
    pub surface: WlSurface,
    /// Pointer-relative offset: the sum of the buffer offsets the icon surface committed so far.
    /// Starts at zero.
    pub offset: Point<i32, Logical>,
}

/// The icon a new drag brings, if the client attached one.
pub fn start(icon: Option<WlSurface>) -> Option<DndIcon> {
    icon.map(|surface| DndIcon {
        surface,
        offset: Point::from((0, 0)),
    })
}

/// Drops the icon once its surface is gone, so a dead surface is never drawn or frame-called.
pub fn prune(slot: &mut Option<DndIcon>) {
    if slot
        .as_ref()
        .is_some_and(|icon| !icon_kept(icon.surface.alive()))
    {
        *slot = None;
    }
}

/// The icon surface to frame-call, if a live icon is held.
pub fn surface(slot: Option<&DndIcon>) -> Option<&WlSurface> {
    slot.filter(|icon| icon.surface.alive())
        .map(|icon| &icon.surface)
}

/// Render elements for the live icon at the pointer. Empty while the session is locked.
pub fn elements(
    slot: &mut Option<DndIcon>,
    renderer: &mut GlowRenderer,
    pointer: Point<f64, Logical>,
    scale: f64,
    session_locked: bool,
) -> Vec<Elem> {
    prune(slot);
    let Some(icon) = slot.as_ref() else {
        return Vec::new();
    };
    if !icon_drawable(icon.surface.alive(), session_locked) {
        return Vec::new();
    }
    let at = icon_origin(pointer, icon.offset, scale);
    // An XWayland icon commits device pixels (see `cursor::cursor_client_scale`): draw it at the output
    // scale over that client scale, as the cursor surface is drawn, or it is 1.25x too large.
    let draw_scale = scale / crate::cursor::cursor_client_scale(&icon.surface);
    render_elements_from_surface_tree(
        renderer,
        &icon.surface,
        at,
        draw_scale,
        1.0,
        Kind::Unspecified,
    )
        .into_iter()
        .map(Elem::Surface)
        .collect()
}

/// Applies one commit of the icon surface to the slot. `delta` is the buffer offset that commit
/// carries. Only the icon's own surface moves the icon; other surfaces in its tree do not.
pub fn commit(slot: &mut Option<DndIcon>, surface: &WlSurface, delta: Option<Point<i32, Logical>>) {
    if let Some(icon) = slot.as_mut().filter(|icon| icon.surface == *surface) {
        icon.offset = accumulate_offset(icon.offset, delta);
    }
}

/// The icon offset after one commit: each commit moves the icon by its buffer offset, which is
/// absent (no move) for most commits. Matches anvil and KWin `DragAndDropIcon::commit`.
pub fn accumulate_offset(
    offset: Point<i32, Logical>,
    delta: Option<Point<i32, Logical>>,
) -> Point<i32, Logical> {
    match delta {
        Some(delta) => offset + delta,
        None => offset,
    }
}

/// Physical top-left of the icon: the pointer plus the icon offset, scaled once. Rounding the pointer to
/// whole logical pixels first moved the icon by up to half a logical pixel at fractional scales, the
/// same defect `cursor::cursor_origin` fixed for the cursor.
pub fn icon_origin(
    pointer: Point<f64, Logical>,
    offset: Point<i32, Logical>,
    scale: f64,
) -> Point<i32, Physical> {
    let x = ((pointer.x + f64::from(offset.x)) * scale).round() as i32;
    let y = ((pointer.y + f64::from(offset.y)) * scale).round() as i32;
    (x, y).into()
}

/// An icon is drawn only while its surface is alive and the session is not locked.
pub fn icon_drawable(alive: bool, session_locked: bool) -> bool {
    alive && !session_locked
}

/// An icon is kept only while its surface is alive.
pub fn icon_kept(alive: bool) -> bool {
    alive
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_rounds_pointer_and_adds_offset() {
        let pointer: Point<f64, Logical> = Point::from((10.6, 20.4));
        assert_eq!(
            icon_origin(pointer, Point::from((0, 0)), 1.0),
            Point::from((11, 20))
        );
        assert_eq!(
            icon_origin(pointer, Point::from((-4, 3)), 1.0),
            Point::from((7, 23))
        );
    }

    #[test]
    fn origin_is_scaled_once_at_fractional_scale() {
        // Rounding the pointer first gave 11 * 1.5 = 16.5 -> 17; scaling once gives 10.6 * 1.5 = 15.9 -> 16.
        let pointer: Point<f64, Logical> = Point::from((10.6, 0.0));
        assert_eq!(
            icon_origin(pointer, Point::from((0, 0)), 1.5),
            Point::from((16, 0))
        );
    }

    #[test]
    fn offset_accumulates_over_commits() {
        let mut offset: Point<i32, Logical> = Point::from((0, 0));
        offset = accumulate_offset(offset, Some(Point::from((3, -2))));
        offset = accumulate_offset(offset, None);
        offset = accumulate_offset(offset, Some(Point::from((1, 4))));
        assert_eq!(offset, Point::from((4, 2)));
        let pointer: Point<f64, Logical> = Point::from((10.6, 20.4));
        assert_eq!(icon_origin(pointer, offset, 1.0), Point::from((15, 22)));
    }

    #[test]
    fn drawable_only_alive_and_unlocked() {
        assert!(icon_drawable(true, false));
        assert!(!icon_drawable(true, true));
        assert!(!icon_drawable(false, false));
        assert!(!icon_drawable(false, true));
    }

    #[test]
    fn kept_only_while_alive() {
        assert!(icon_kept(true));
        assert!(!icon_kept(false));
    }
}
