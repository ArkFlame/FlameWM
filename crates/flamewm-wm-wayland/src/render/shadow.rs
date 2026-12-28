//! Floating-window shadows: the shared cast from `flamewm_render_core::window_shadow`, rasterised
//! into nine-slice pieces (corners and edges; the centre lies under the frame and is never drawn)
//! and placed beneath the frame. Off by default (`windowShadows`).
//!
//! The pieces do not depend on the frame size. A corner is `radius + spread` square, and an edge is
//! constant along its length, so each edge is rasterised two pixels long and stretched to the frame's
//! length when it is placed. A resize therefore moves and stretches the cached buffers; only a change
//! of the effective corner radius rasterises again.
//!
//! This module decides which frames cast ([`casts`]) and draws what they cast. The caller passes the
//! frame and its radius, and places the cast beneath the window's own elements.

use super::*;
use flamewm_render_core::window_shadow::{
    SPREAD_LOGICAL, casts_shadow, nine_slice, outside_alpha, rounded_distance,
};

/// The `nine_slice` index of the centre piece, which lies under the frame and is never drawn.
const CENTRE: usize = 4;

/// One drawn piece: its index in `nine_slice` order and its premultiplied raster.
struct ShadowPiece {
    index: usize,
    buffer: MemoryRenderBuffer,
}

/// The pieces of one window for one effective corner radius.
struct ShadowSet {
    radius: u32,
    pieces: Vec<ShadowPiece>,
}

#[derive(Default)]
pub(super) struct ShadowCache {
    enabled: bool,
    sets: HashMap<WindowId, ShadowSet>,
}

/// Whether `managed` casts a shadow: visible, floating (a `Normal` placement, so not snapped,
/// maximized or fullscreen) and not an inferred borderless cover. Managed items are toplevels; docks,
/// desktop windows and popups are scene items of other kinds, so the shell-window rule always holds.
pub(super) fn casts(managed: &Managed) -> bool {
    casts_shadow(!managed.minimized, managed.mode.rounded_frame(), true)
        && !managed.borderless_cover()
}

/// Premultiplied black pieces for the non-centre nine-slice pieces of a frame with corner `radius`.
///
/// They are rasterised on a canonical frame `2 * radius + 2` pixels square. Its corners equal the
/// corners of any frame with this radius, and its edges are two pixels long, where the straight part
/// of the outline is constant, so a stretched edge is exact.
fn rasterise(radius: u32) -> Vec<ShadowPiece> {
    let spread = SPREAD_LOGICAL;
    let side = 2 * radius + 2;
    // The canonical frame sits at (spread, spread) inside its shadow box.
    let frame = (spread as f32, spread as f32, side as f32, side as f32);
    nine_slice(side, side, radius, spread)
        .into_iter()
        .enumerate()
        .filter(|(index, (_, _, w, h))| *index != CENTRE && *w > 0 && *h > 0)
        .map(|(index, (sx, sy, sw, sh))| {
            let mut bytes = Vec::with_capacity(sw as usize * sh as usize * 4);
            for y in sy..sy + sh {
                for x in sx..sx + sw {
                    let distance = rounded_distance(
                        x as f32 + 0.5,
                        y as f32 + 0.5,
                        frame,
                        radius as f32,
                    );
                    // Premultiplied black: colour bytes are zero, so only alpha carries the cast.
                    let alpha = (outside_alpha(distance, spread) * 255.0).round() as u8;
                    bytes.extend_from_slice(&[0, 0, 0, alpha]);
                }
            }
            ShadowPiece {
                index,
                buffer: MemoryRenderBuffer::from_slice(
                    &bytes,
                    Fourcc::Argb8888,
                    (sw as i32, sh as i32),
                    1,
                    Transform::Normal,
                    None,
                ),
            }
        })
        .collect()
}

impl ShadowCache {
    /// Records the resolved `windowShadows` setting. Returns whether it changed, so the caller only
    /// requests a full redraw for a real change. Turning shadows off frees every cached piece.
    pub fn set_enabled(&mut self, on: bool) -> bool {
        if self.enabled == on {
            return false;
        }
        self.enabled = on;
        self.sets.clear();
        true
    }

    /// Whether shadows are on. When off, no cast is built or drawn.
    pub(super) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Drops the pieces of windows that no longer exist.
    pub(super) fn retain(&mut self, live: impl Fn(WindowId) -> bool) {
        self.sets.retain(|window, _| live(*window));
    }

    /// Appends the cast of `window`'s frame to `out`. Callers push it after the window's own
    /// elements, so it sits beneath the frame and above the windows behind it. The pieces are
    /// rasterised only when the effective corner radius changes; a resize just stretches them.
    pub(super) fn elements_into(
        &mut self,
        renderer: &mut GlowRenderer,
        window: WindowId,
        frame: Rect,
        radius: u8,
        scale: f64,
        out: &mut Vec<Elem>,
    ) {
        if !self.enabled || frame.w <= 0 || frame.h <= 0 || frame.w > 32_767 || frame.h > 32_767 {
            return;
        }
        let size = (frame.w as u32, frame.h as u32);
        // The radius clamps to half the smaller side, as `nine_slice` and every backend clamp it.
        let radius = u32::from(radius).min(size.0 / 2).min(size.1 / 2);
        if self.sets.get(&window).is_none_or(|set| set.radius != radius) {
            let pieces = rasterise(radius);
            self.sets.insert(window, ShadowSet { radius, pieces });
        }
        let Some(set) = self.sets.get(&window) else {
            return;
        };
        let slices = nine_slice(size.0, size.1, radius, SPREAD_LOGICAL);
        let spread = SPREAD_LOGICAL as i32;
        out.extend(set.pieces.iter().filter_map(|piece| {
            let (sx, sy, sw, sh) = slices[piece.index];
            // The straight middle of a frame exactly two corner radii wide is empty.
            if sw == 0 || sh == 0 {
                return None;
            }
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                {
                    // Same physical rounding as the frame and the outline (`physical_point`), so a
                    // shadow piece never lands 1px off its window at fractional scales.
                    let at = super::physical_point(
                        frame.x.saturating_add(sx as i32).saturating_sub(spread),
                        frame.y.saturating_add(sy as i32).saturating_sub(spread),
                        scale,
                    );
                    Point::from((f64::from(at.x), f64::from(at.y)))
                },
                &piece.buffer,
                None,
                None,
                Some(Size::from((sw as i32, sh as i32))),
                Kind::Unspecified,
            )
            .ok()
            .map(Elem::Memory)
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterises_eight_pieces_and_never_the_centre() {
        for radius in [0, 1, 12, 40] {
            let pieces = rasterise(radius);
            assert_eq!(pieces.len(), 8, "radius {radius}");
            assert!(pieces.iter().all(|piece| piece.index != CENTRE));
        }
    }
}
