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
//! window's origin. It draws through the same [`RingPaint`] as the snap preview: corner tiles
//! rasterised once per style, solid edges resized in place. A move or a resize therefore changes
//! only element geometry, and damage is the old and new outline. An unchanged rect reports nothing.

use smithay::backend::renderer::glow::GlowRenderer;

use crate::model::Rect;
use crate::render::Elem;
use crate::snap_preview::{Piece, RingPaint, ring_style, stroke_damage_into};
use crate::xwayland::Kind as WindowKind;

/// Accent of the rubber band: the same colour the snap preview uses.
const ACCENT: u32 = flamewm_api::settings::DEFAULT_ACCENT_RGB;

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

#[derive(Default)]
pub struct MarqueeLayer {
    /// The shown rect. The ring is the only thing drawn; there is no fill.
    shown: Option<Rect>,
    ring: RingPaint,
}

impl MarqueeLayer {
    /// Shows the ring at `rect`. RING ONLY: there is no fill and no fill parameter, so the interior
    /// is never painted, damaged or updated. Do not add a fill back (user order). Returns whether
    /// the visible ring changed; a no-op repeat returns false.
    pub fn show(&mut self, rect: Rect) -> bool {
        if self.shown == Some(rect) {
            return false;
        }
        self.ring.set(ring_style(ACCENT), rect.w, rect.h);
        self.shown = Some(rect);
        true
    }

    /// Hides the ring and drops its tiles. Returns whether it was visible. No scrub is owed, and
    /// the hide damage is explicit: the caller takes [`Self::stroke_damage_since`] with the outline
    /// captured before this call, which is exactly the old ring (`new = []`). Smithay's damage
    /// tracker also damages a removed element's last geometry (`elements_gone` in
    /// `damage/mod.rs`), so the cursor-slice removal is covered by both routes.
    pub fn hide(&mut self) -> bool {
        if self.shown.take().is_none() {
            return false;
        }
        self.ring.clear();
        true
    }

    /// Whether a ring is shown. A visible ring wakes the paint and blocks the fast path.
    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    /// The shown rect, or `None` while hidden. A cached scene keeps the key it was built with, so it
    /// can tell whether its ring slice still shows the band.
    pub(crate) fn shown_rect(&self) -> Option<Rect> {
        self.shown
    }

    /// Root-space rectangles `(x, y, w, h)` of the ring pieces when the band sits over `desktop`.
    /// These are the only areas the overlay occupies, so they are the only areas it can damage.
    /// Empty while hidden. Test-only geometry: the damage a frame can see is exactly these rects.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn ring_rects(&self, desktop: (i32, i32)) -> Vec<(i32, i32, i32, i32)> {
        let Some(shown) = self.shown else {
            return Vec::new();
        };
        self.ring.rects(root_origin(desktop, shown))
    }

    /// Stroke damage from the outline `before` (captured with [`Self::ring_rects`] earlier) to the
    /// ring now shown, written into the caller's reused `out` (see [`stroke_damage_into`]). A move,
    /// resize, show or hide all use the shared stroke damage, so the regions are computed in one place.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn stroke_damage_since(&self, before: &[Piece], desktop: (i32, i32), out: &mut Vec<Piece>) {
        stroke_damage_into(before, &self.ring_rects(desktop), out);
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
        self.ring
            .elements(renderer, scale, root_origin(desktop, shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snap_preview::PREVIEW_RADIUS;
    use crate::snap_preview::PREVIEW_THICKNESS;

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

    /// Corner tiles and edges reach at most this far in from the outer edge.
    fn tile() -> i32 {
        (PREVIEW_RADIUS + PREVIEW_THICKNESS) as i32
    }

    #[test]
    fn the_rect_lands_over_the_desktop_origin() {
        assert_eq!(root_origin((100, 50), RECT), (110, 70));
        assert_eq!(root_origin((0, 0), RECT), (10, 20));
    }

    #[test]
    fn a_move_and_a_resize_keep_the_tiles() {
        let mut layer = MarqueeLayer::default();
        assert!(layer.show(RECT));
        assert!(!layer.ring_rects((0, 0)).is_empty(), "the ring is drawn");
        assert!(!layer.show(RECT), "same rect is a no-op");
        assert!(layer.show(Rect { x: 15, ..RECT }), "a move is a change");
        assert!(layer.show(Rect { w: 300, ..RECT }), "a resize is a change");
        assert_eq!(
            layer.ring.rasters, 1,
            "one tile set serves every move and resize"
        );
    }

    #[test]
    fn hide_drops_the_ring_once() {
        let mut layer = MarqueeLayer::default();
        assert!(!layer.hide(), "hiding a hidden ring changes nothing");
        layer.show(RECT);
        assert!(layer.hide());
        assert!(!layer.is_visible());
        assert!(layer.ring_rects((0, 0)).is_empty());
        assert!(!layer.hide());
    }

    #[test]
    fn a_large_rect_is_a_ring_with_no_piece_over_the_interior() {
        let mut layer = MarqueeLayer::default();
        layer.show(BIG);
        let rects = layer.ring_rects((0, 0));
        assert!(!rects.is_empty(), "the outline is drawn");
        // The interior is the rect inset by the tile on every side. No piece may touch it.
        let t = tile();
        let (ix, iy, iw, ih) = (t, t, BIG.w - 2 * t, BIG.h - 2 * t);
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
    fn a_resize_moves_only_the_edges_and_the_corners_keep_their_size() {
        let mut layer = MarqueeLayer::default();
        layer.show(BIG);
        let before = layer.ring_rects((0, 0));
        layer.show(Rect { w: 1200, ..BIG });
        let after = layer.ring_rects((0, 0));
        assert_eq!(after.len(), before.len(), "the same pieces");
        let t = tile();
        let top_right = after
            .iter()
            .find(|&&(x, y, _, _)| x == 1200 - t && y == 0)
            .expect("the top-right corner tile follows the new width");
        assert_eq!((top_right.2, top_right.3), (t, t));
        assert_eq!(layer.ring.rasters, 1, "a resize builds no tile");
    }

    #[test]
    fn a_rect_too_small_for_tiles_draws_its_outline_inside_the_rect() {
        let mut layer = MarqueeLayer::default();
        let small = Rect {
            x: 0,
            y: 0,
            w: 12,
            h: 12,
        };
        layer.show(small);
        let rects = layer.ring_rects((0, 0));
        assert!(!rects.is_empty(), "the exact path still draws the ring");
        for &(x, y, w, h) in &rects {
            assert!(
                x >= 0 && y >= 0 && x + w <= 12 && y + h <= 12,
                "{x},{y} {w}x{h}"
            );
        }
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

    fn inside(pieces: &[(i32, i32, i32, i32)], x: i32, y: i32) -> bool {
        pieces
            .iter()
            .any(|&(px, py, w, h)| x >= px && x < px + w && y >= py && y < py + h)
    }

    #[test]
    fn a_move_reports_exactly_the_old_minus_new_and_new_minus_old() {
        let mut layer = MarqueeLayer::default();
        let rect = Rect {
            x: 0,
            y: 0,
            w: 120,
            h: 80,
        };
        layer.show(rect);
        let before = layer.ring_rects((0, 0));
        layer.show(Rect { x: 7, y: 3, ..rect });
        let mut damage = Vec::new();
        layer.stroke_damage_since(&before, (0, 0), &mut damage);
        let after = layer.ring_rects((0, 0));
        for y in -2..100 {
            for x in -2..140 {
                let want = inside(&before, x, y) != inside(&after, x, y);
                assert_eq!(inside(&damage, x, y), want, "pixel {x},{y}");
            }
        }
        assert!(!damage.is_empty(), "a real move damages something");
    }

    #[test]
    fn a_hide_reports_the_whole_old_outline_as_damage() {
        let mut layer = MarqueeLayer::default();
        layer.show(RECT);
        let before = layer.ring_rects((0, 0));
        assert!(layer.hide());
        let mut damage = Vec::new();
        layer.stroke_damage_since(&before, (0, 0), &mut damage);
        let area: i64 = before
            .iter()
            .map(|&(_, _, w, h)| i64::from(w) * i64::from(h))
            .sum();
        let damage_area: i64 = damage
            .iter()
            .map(|&(_, _, w, h)| i64::from(w) * i64::from(h))
            .sum();
        assert_eq!(damage_area, area, "hide damages the old ring, no more");
        let mut none = Vec::new();
        layer.stroke_damage_since(&[], (0, 0), &mut none);
        assert!(none.is_empty());
    }

    #[test]
    fn the_kill_switch_reads_only_an_explicit_off() {
        assert!(enabled_from_env(None));
        assert!(enabled_from_env(Some("1")));
        assert!(!enabled_from_env(Some("0")));
        assert!(!enabled_from_env(Some(" FALSE ")));
    }
}
