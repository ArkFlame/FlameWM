//! Desktop selection rubber band drawn by the compositor.
//!
//! # The selection rectangle is a RING ONLY
//!
//! The rectangle is a ring only, identical to the resize/snap preview (`snap_preview.rs`): a 2px
//! accent border on an 8px radius with a transparent interior. It must never have a fill. The
//! interior is never painted, damaged or updated. The fill was removed on purpose (user order);
//! do not re-add it, and do not add a fill knob to the wire, the control path or the desktop.
//!
//! The desktop sends its rect in window coordinates; this layer places it over the desktop
//! window's origin. The ring is built from the `ring_pieces` strips, which cover only the outline,
//! and each buffer is rasterised once per size. A pure move keeps the buffers and only moves the
//! elements, so damage is the old and new outline. A resize rebuilds, so damage is the old and new
//! outline too. An unchanged rect reports nothing.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::utils::{Point, Size, Transform};

use crate::model::Rect;
use crate::render::{Elem, premultiplied_argb_bytes};
use crate::snap_preview::{PREVIEW_RADIUS, PREVIEW_THICKNESS};
use crate::xwayland::Kind as WindowKind;
use flamewm_render_core::outline;

/// Accent of the rubber band: the same colour the snap preview uses.
const ACCENT: u32 = flamewm_api::settings::DEFAULT_ACCENT_RGB;
/// Upper bound on a side, matching the snap preview's guard.
const MAX_SIDE: i32 = 32_767;

/// Parses `FLAMEWM_MARQUEE_OVERLAY`. Only an explicit `0` or `false` turns the overlay off.
pub(crate) fn enabled_from_env(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false")
    )
}

/// Process-wide kill switch, read from the environment once at first use.
pub(crate) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| enabled_from_env(std::env::var("FLAMEWM_MARQUEE_OVERLAY").ok().as_deref()))
}

/// Logical root origin of the desktop window; the origin when no desktop is mapped.
pub(crate) fn desktop_origin(state: &crate::state::State) -> (i32, i32) {
    state
        .unmanaged
        .iter()
        .find(|entry| entry.kind == WindowKind::Desktop)
        .map_or((0, 0), |entry| {
            let loc = entry.surface.geometry().loc;
            (loc.x, loc.y)
        })
}

/// Root-space top-left of a marquee given in desktop window coordinates.
pub(crate) fn root_origin(desktop: (i32, i32), rect: Rect) -> (i32, i32) {
    (
        desktop.0.saturating_add(rect.x),
        desktop.1.saturating_add(rect.y),
    )
}

/// Straight-alpha RGBA buffer piece positioned from its owner's origin.
struct Piece {
    offset: (i32, i32),
    size: (i32, i32),
    buffer: MemoryRenderBuffer,
}

#[derive(Default)]
pub struct MarqueeLayer {
    /// The shown rect. The ring is the only thing drawn; there is no fill.
    shown: Option<Rect>,
    /// What the ring was rasterised for (width, height); a pure move keeps it.
    key: Option<(i32, i32)>,
    ring: Vec<Piece>,
}

impl MarqueeLayer {
    /// Shows the ring at `rect`. RING ONLY: there is no fill and no fill parameter, so the interior
    /// is never painted, damaged or updated. Do not add a fill back (user order). Returns whether
    /// the visible ring changed; a no-op repeat returns false.
    pub fn show(&mut self, rect: Rect) -> bool {
        if self.shown == Some(rect) {
            return false;
        }
        let key = (rect.w, rect.h);
        if self.key != Some(key) {
            self.rebuild(rect.w, rect.h);
            self.key = Some(key);
        }
        self.shown = Some(rect);
        true
    }

    /// Hides the ring and drops its buffers. Returns whether it was visible.
    pub fn hide(&mut self) -> bool {
        if self.shown.take().is_none() {
            return false;
        }
        self.key = None;
        self.ring.clear();
        true
    }

    /// Whether a ring is shown. A visible ring wakes the paint and blocks the fast path.
    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    fn rebuild(&mut self, w: i32, h: i32) {
        self.ring.clear();
        if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
            return;
        }
        self.ring = outline::ring_pieces(
            w as u32,
            h as u32,
            PREVIEW_RADIUS,
            PREVIEW_THICKNESS,
            ACCENT,
            flamewm_ui_core::style::PREVIEW_OUTLINE_ALPHA,
        )
        .into_iter()
        .map(|(x, y, pw, ph, rgba)| piece((x as i32, y as i32), (pw as i32, ph as i32), &rgba))
        .collect();
    }

    /// Root-space rectangles `(x, y, w, h)` of the ring pieces when the band sits over `desktop`.
    /// These are the only areas the overlay occupies, so they are the only areas it can damage.
    /// Empty while hidden. Test-only geometry: the damage a frame can see is exactly these rects.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn ring_rects(&self, desktop: (i32, i32)) -> Vec<(i32, i32, i32, i32)> {
        let Some(shown) = self.shown else {
            return Vec::new();
        };
        let origin = root_origin(desktop, shown);
        self.ring
            .iter()
            .map(|p| {
                (
                    origin.0 + p.offset.0,
                    origin.1 + p.offset.1,
                    p.size.0,
                    p.size.1,
                )
            })
            .collect()
    }

    /// The ring as overlay elements, placed over `desktop` (the desktop window origin). Empty
    /// while hidden.
    pub fn elements(
        &self,
        renderer: &mut GlowRenderer,
        scale: f64,
        desktop: (i32, i32),
    ) -> Vec<Elem> {
        let Some(shown) = self.shown else {
            return Vec::new();
        };
        let origin = root_origin(desktop, shown);
        self.ring
            .iter()
            .filter_map(|piece| memory_elem(renderer, piece, origin, scale))
            .collect()
    }
}

fn piece(offset: (i32, i32), size: (i32, i32), rgba: &[u8]) -> Piece {
    Piece {
        offset,
        size,
        buffer: MemoryRenderBuffer::from_slice(
            &premultiplied_argb_bytes(rgba),
            Fourcc::Argb8888,
            size,
            1,
            Transform::Normal,
            None,
        ),
    }
}

fn memory_elem(
    renderer: &mut GlowRenderer,
    piece: &Piece,
    origin: (i32, i32),
    scale: f64,
) -> Option<Elem> {
    let at = (origin.0 + piece.offset.0, origin.1 + piece.offset.1);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::from((f64::from(at.0) * scale, f64::from(at.1) * scale)),
        &piece.buffer,
        None,
        None,
        Some(Size::from(piece.size)),
        Kind::Unspecified,
    )
    .ok()
    .map(Elem::Memory)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: 10,
        y: 20,
        w: 200,
        h: 100,
    };
    const BIG: Rect = Rect {
        x: 0,
        y: 0,
        w: 1000,
        h: 800,
    };

    fn covered_area(rects: &[(i32, i32, i32, i32)]) -> i64 {
        rects
            .iter()
            .map(|&(_, _, w, h)| i64::from(w) * i64::from(h))
            .sum()
    }

    #[test]
    fn the_rect_lands_over_the_desktop_origin() {
        assert_eq!(root_origin((100, 50), RECT), (110, 70));
        assert_eq!(root_origin((0, 0), RECT), (10, 20));
    }

    #[test]
    fn a_move_keeps_buffers_and_a_resize_rebuilds() {
        let mut layer = MarqueeLayer::default();
        assert!(layer.show(RECT));
        assert!(!layer.ring.is_empty(), "the ring is rasterised");
        assert!(!layer.show(RECT), "same rect is a no-op");
        assert!(layer.show(Rect { x: 15, ..RECT }), "a move is a change");
        assert_eq!(layer.key, Some((200, 100)), "a move keeps the buffers");
        assert!(layer.show(Rect { w: 300, ..RECT }));
        assert_eq!(layer.key, Some((300, 100)), "a resize rebuilds");
    }

    #[test]
    fn hide_drops_the_buffers_once() {
        let mut layer = MarqueeLayer::default();
        assert!(!layer.hide(), "hiding a hidden ring changes nothing");
        layer.show(RECT);
        assert!(layer.hide());
        assert!(!layer.is_visible());
        assert!(layer.ring.is_empty());
        assert!(!layer.hide());
    }

    #[test]
    fn a_large_rect_is_a_ring_with_no_piece_over_the_interior() {
        let mut layer = MarqueeLayer::default();
        layer.show(BIG);
        let rects = layer.ring_rects((0, 0));
        assert!(!rects.is_empty(), "the outline is drawn");
        // The interior is the rect inset by the corner radius on every side. No piece may touch it.
        let r = PREVIEW_RADIUS as i32;
        let (ix, iy, iw, ih) = (r, r, BIG.w - 2 * r, BIG.h - 2 * r);
        for &(x, y, w, h) in &rects {
            let touches = x < ix + iw && x + w > ix && y < iy + ih && y + h > iy;
            assert!(!touches, "piece {x},{y} {w}x{h} covers the interior");
        }
        let total = covered_area(&rects);
        assert!(
            total * 100 < i64::from(BIG.w) * i64::from(BIG.h) * 2,
            "ring damage {total} must stay under 2% of the rect"
        );
    }

    #[test]
    fn an_unchanged_rect_reports_no_damage_and_a_move_keeps_the_outline_size() {
        let mut layer = MarqueeLayer::default();
        layer.show(BIG);
        let before = layer.ring_rects((0, 0));
        assert!(!layer.show(BIG), "same rect is a no-op");
        assert_eq!(
            layer.ring_rects((0, 0)),
            before,
            "no geometry changed, so no damage"
        );

        layer.show(Rect { x: 5, ..BIG });
        let moved = layer.ring_rects((0, 0));
        assert_eq!(moved.len(), before.len(), "a move keeps the same pieces");
        assert_eq!(covered_area(&moved), covered_area(&before));
    }

    #[test]
    fn the_kill_switch_reads_only_an_explicit_off() {
        assert!(enabled_from_env(None));
        assert!(enabled_from_env(Some("1")));
        assert!(!enabled_from_env(Some("0")));
        assert!(!enabled_from_env(Some(" FALSE ")));
    }
}
