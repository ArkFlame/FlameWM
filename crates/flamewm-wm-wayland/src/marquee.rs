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
use crate::snap_preview::{Piece, RingPaint, ring_style, stroke_damage, stroke_damage_into};
use crate::xwayland::Kind as WindowKind;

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

/// Hop trace for one band change, printed when `FLAMEWM_MARQUEE_TRACE=1`. Wall-clock micros, so the
/// compositor line and the desktop line of one drag compare directly (both read the same system clock).
pub(crate) fn trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FLAMEWM_MARQUEE_TRACE").is_ok_and(|value| value == "1"))
}

/// Wall-clock micros since the Unix epoch, for [`trace_on`] lines.
pub(crate) fn wall_us() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros())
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

/// Bounding rect of the whole output layout, or the primary output when nothing is placed. A band
/// change can only show inside it, so it is the clip for the live damage pieces.
pub(crate) fn layout_rect(state: &crate::state::State) -> OutputRect {
    let primary = state.output_rect();
    let Some(first) = state.pointer_layout.first() else {
        return (primary.x, primary.y, primary.w, primary.h);
    };
    let mut out = (first.x, first.y, first.w, first.h);
    for r in &state.pointer_layout[1..] {
        out = union(&[out, (r.x, r.y, r.w, r.h)]).unwrap_or(out);
    }
    out
}

/// Output rectangle `(x, y, w, h)` in the same root-local logical space as [`MarqueeLayer::ring_rects`].
pub(crate) type OutputRect = (i32, i32, i32, i32);

/// What a band change owes the live damage path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum MarqueeDamage {
    /// Nothing visible changed.
    #[default]
    None,
    /// Exact stroke damage, already clipped to the output: only these outline edges changed.
    Edges(Vec<Piece>),
    /// The old outline is unknown (first frame, output or desktop-origin change), so the caller
    /// must keep the current whole-ring repaint.
    Whole,
}

/// Positive-area intersection of `piece` with `output`; `None` when they do not overlap.
#[must_use]
pub(crate) fn clip_piece(piece: Piece, output: OutputRect) -> Option<Piece> {
    let x0 = piece.0.max(output.0);
    let y0 = piece.1.max(output.1);
    let x1 = piece
        .0
        .saturating_add(piece.2)
        .min(output.0.saturating_add(output.2));
    let y1 = piece
        .1
        .saturating_add(piece.3)
        .min(output.1.saturating_add(output.3));
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

/// Bounding union of `pieces`, ignoring empty ones. `None` when nothing has area.
#[must_use]
pub(crate) fn union(pieces: &[Piece]) -> Option<Piece> {
    let mut rects = pieces.iter().copied().filter(|p| p.2 > 0 && p.3 > 0);
    let first = rects.next()?;
    Some(rects.fold(first, |a, b| {
        let x0 = a.0.min(b.0);
        let y0 = a.1.min(b.1);
        let x1 = a.0.saturating_add(a.2).max(b.0.saturating_add(b.2));
        let y1 = a.1.saturating_add(a.3).max(b.1.saturating_add(b.3));
        (x0, y0, x1 - x0, y1 - y0)
    }))
}

pub struct MarqueeLayer {
    /// The shown rect. The ring is the only thing drawn; there is no fill.
    shown: Option<Rect>,
    /// Desktop origin and output the current outline was last reported against. `None` until the
    /// first change and after a hide, so the next change takes the safe whole-ring fallback.
    drawn_at: Option<((i32, i32), OutputRect)>,
    ring: RingPaint,
    accent: u32,
}

impl Default for MarqueeLayer {
    fn default() -> Self {
        Self {
            shown: None,
            drawn_at: None,
            ring: RingPaint::default(),
            accent: flamewm_api::settings::DEFAULT_ACCENT_RGB,
        }
    }
}

impl MarqueeLayer {
    /// Rebuild a visible ring when the shared accent changes.
    pub(crate) fn set_accent(&mut self, rgb: u32) -> bool {
        if self.accent == rgb {
            return false;
        }
        self.accent = rgb;
        if let Some(rect) = self.shown {
            self.ring.set(ring_style(rgb), rect.w, rect.h);
        }
        true
    }

    /// Shows the ring at `rect`. RING ONLY: there is no fill and no fill parameter, so the interior
    /// is never painted, damaged or updated. Do not add a fill back (user order). Returns whether
    /// the visible ring changed; a no-op repeat returns false.
    pub fn show(&mut self, rect: Rect) -> bool {
        if self.shown == Some(rect) {
            return false;
        }
        self.ring.set(ring_style(self.accent), rect.w, rect.h);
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
        self.drawn_at = None;
        true
    }

    /// Shows the ring and reports the exact stroke damage of the change, clipped to `output`.
    /// `Whole` is the safe fallback when the old outline is unknown: the first frame, a desktop
    /// origin change, or a different output. A no-op repeat reports nothing.
    pub(crate) fn show_in(
        &mut self,
        rect: Rect,
        desktop: (i32, i32),
        output: OutputRect,
    ) -> MarqueeDamage {
        if self.shown == Some(rect) {
            return MarqueeDamage::None;
        }
        let known = self.drawn_at == Some((desktop, output));
        let before = self.ring_rects(desktop);
        self.show(rect);
        let damage = self.damage_from(&before, desktop, output, known);
        self.drawn_at = Some((desktop, output));
        damage
    }

    /// Hides the ring and reports the removed outline, clipped to `output`. Gesture end keeps the
    /// exact old edges; an unknown old outline keeps the current whole-ring repaint.
    pub(crate) fn hide_in(&mut self, desktop: (i32, i32), output: OutputRect) -> MarqueeDamage {
        if self.shown.is_none() {
            return MarqueeDamage::None;
        }
        let known = self.drawn_at == Some((desktop, output));
        let before = self.ring_rects(desktop);
        self.hide();
        self.damage_from(&before, desktop, output, known)
    }

    /// Stroke damage from `before` to the ring now shown, clipped to `output`. `known` is false
    /// when `before` does not describe this output's last drawn outline.
    fn damage_from(
        &self,
        before: &[Piece],
        desktop: (i32, i32),
        output: OutputRect,
        known: bool,
    ) -> MarqueeDamage {
        if !known {
            return MarqueeDamage::Whole;
        }
        let mut damage = stroke_damage(before, &self.ring_rects(desktop));
        damage.retain_mut(|piece| match clip_piece(*piece, output) {
            Some(clipped) => {
                *piece = clipped;
                true
            }
            None => false,
        });
        if damage.is_empty() {
            MarqueeDamage::None
        } else {
            MarqueeDamage::Edges(damage)
        }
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

    /// A band dragged on the second output (layout origin x=1536, logical 1280x800) at scale 1.25 is
    /// drawn in that output's own pixels: its clipped pieces map to local physical px, the band's
    /// top-left lands at `(x - origin) * 1.25`, and the primary output (0..1536) receives none of it.
    #[test]
    fn the_band_lands_in_the_output_it_is_dragged_on_at_scale_125() {
        const SCALE: f64 = 1.25;
        let primary: OutputRect = (0, 0, 1536, 864);
        let virt: OutputRect = (1536, 0, 1280, 800);
        let band = Rect {
            x: 1685,
            y: 149,
            w: 300,
            h: 200,
        };
        let mut layer = MarqueeLayer::default();
        assert!(layer.show(band));
        let ring = layer.ring_rects((0, 0));
        assert!(!ring.is_empty(), "the band is drawn");

        let local = |piece: Piece, out: OutputRect| {
            let clipped = clip_piece(piece, out)?;
            let x0 = ((f64::from(clipped.0 - out.0)) * SCALE).round() as i32;
            let y0 = ((f64::from(clipped.1 - out.1)) * SCALE).round() as i32;
            let x1 = ((f64::from(clipped.0 + clipped.2 - out.0)) * SCALE).round() as i32;
            let y1 = ((f64::from(clipped.1 + clipped.3 - out.1)) * SCALE).round() as i32;
            Some((x0, y0, x1, y1))
        };
        let on_primary: Vec<_> = ring.iter().filter_map(|&p| local(p, primary)).collect();
        let on_virt: Vec<_> = ring.iter().filter_map(|&p| local(p, virt)).collect();
        assert!(on_primary.is_empty(), "nothing lands on the primary output");
        assert!(!on_virt.is_empty(), "the band lands on the second output");

        let top_left = (
            on_virt.iter().map(|r| r.0).min().unwrap(),
            on_virt.iter().map(|r| r.1).min().unwrap(),
        );
        assert_eq!(
            top_left,
            (186, 186),
            "(1685-1536, 149) at 1.25 is (186, 186)"
        );
        let far = (
            on_virt.iter().map(|r| r.2).max().unwrap(),
            on_virt.iter().map(|r| r.3).max().unwrap(),
        );
        assert!(
            far.0 <= (1280.0 * SCALE) as i32 && far.1 <= (800.0 * SCALE) as i32,
            "the band stays inside the output's 1600x1000 physical px, got {far:?}"
        );
        assert_eq!(far.0, (f64::from(1685 + 300 - 1536) * SCALE).round() as i32);
    }

    #[test]
    fn live_accent_rebuilds_the_visible_ring_once() {
        let mut layer = MarqueeLayer::default();
        let pink = 0x00f4_8fba;
        assert!(layer.set_accent(pink));
        assert_eq!(layer.ring.rasters, 0);
        layer.show(RECT);
        assert_eq!(layer.accent, pink);
        let rasters = layer.ring.rasters;
        let blue = 0x003d_aee9;
        assert!(layer.set_accent(blue));
        assert_eq!(layer.ring.rasters, rasters + 1);
        assert_eq!(layer.accent, blue);
        assert!(!layer.set_accent(blue));
        assert!(!layer.show(RECT));
        assert_eq!(layer.ring.rasters, rasters + 1);
    }

    #[test]
    fn hide_drops_the_ring_once() {
        let mut layer = MarqueeLayer::default();
        assert!(!layer.hide(), "hiding a hidden ring changes nothing");
        layer.show(RECT);
        assert!(layer.hide());
        assert!(!layer.is_visible());
        assert_eq!(layer.ring_rects((0, 0)).len(), 0);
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
        assert_eq!(none.len(), 0);
    }

    const OUTPUT: OutputRect = (0, 0, 1000, 800);

    #[test]
    fn a_piece_is_clipped_to_the_output_and_dropped_when_disjoint() {
        assert_eq!(
            clip_piece((10, 10, 20, 20), (0, 0, 15, 100)),
            Some((10, 10, 5, 20)),
            "the right side is cut at the output edge"
        );
        assert_eq!(
            clip_piece((10, 10, 20, 20), (15, 5, 100, 100)),
            Some((15, 10, 15, 20)),
            "the left side is cut at the output edge"
        );
        assert_eq!(clip_piece((10, 10, 20, 20), (0, 0, 5, 5)), None);
        assert_eq!(clip_piece((10, 10, 0, 20), OUTPUT), None, "empty piece");
    }

    #[test]
    fn the_union_covers_every_piece_and_ignores_empty_ones() {
        assert_eq!(union(&[]), None);
        assert_eq!(union(&[(0, 0, 0, 5)]), None);
        assert_eq!(
            union(&[(0, 0, 10, 10), (5, 5, 10, 10), (100, 100, 1, 1)]),
            Some((0, 0, 101, 101))
        );
        let pieces = [(3, 4, 5, 6), (10, 20, 1, 2)];
        let all = union(&pieces).expect("non-empty");
        for &(x, y, w, h) in &pieces {
            assert!(x >= all.0 && y >= all.1);
            assert!(x + w <= all.0 + all.2 && y + h <= all.1 + all.3);
        }
    }

    #[test]
    fn a_first_frame_or_output_change_falls_back_to_the_whole_ring() {
        let mut layer = MarqueeLayer::default();
        assert_eq!(
            layer.show_in(RECT, (0, 0), OUTPUT),
            MarqueeDamage::Whole,
            "no old outline yet"
        );
        assert_eq!(
            layer.show_in(Rect { x: 15, ..RECT }, (0, 0), (0, 0, 500, 500)),
            MarqueeDamage::Whole,
            "the old outline belongs to another output"
        );
        assert_eq!(
            layer.show_in(Rect { x: 20, ..RECT }, (100, 50), (0, 0, 500, 500)),
            MarqueeDamage::Whole,
            "the old outline belongs to another desktop origin"
        );
    }

    #[test]
    fn a_move_on_one_output_reports_only_clipped_edges() {
        let mut layer = MarqueeLayer::default();
        let small = (0, 0, 100, 60);
        layer.show_in(RECT, (0, 0), small);
        let damage = layer.show_in(Rect { x: 15, ..RECT }, (0, 0), small);
        let MarqueeDamage::Edges(pieces) = damage else {
            panic!("a known old outline reports exact edges");
        };
        assert!(!pieces.is_empty(), "a real move damages something");
        for &(x, y, w, h) in &pieces {
            assert!(x >= 0 && y >= 0 && x + w <= small.2 && y + h <= small.3);
        }
    }

    #[test]
    fn gesture_end_removes_the_old_outline_once() {
        let mut layer = MarqueeLayer::default();
        layer.show_in(RECT, (0, 0), OUTPUT);
        let before = layer.ring_rects((0, 0));
        let damage = layer.hide_in((0, 0), OUTPUT);
        let MarqueeDamage::Edges(pieces) = damage else {
            panic!("a known old outline reports exact edges");
        };
        for y in 0..140 {
            for x in 0..230 {
                if inside(&before, x, y) {
                    assert!(inside(&pieces, x, y), "pixel {x},{y} of the removed ring");
                }
            }
        }
        assert_eq!(
            layer.hide_in((0, 0), OUTPUT),
            MarqueeDamage::None,
            "a hidden band has nothing left to remove"
        );
    }

    #[test]
    fn the_kill_switch_reads_only_an_explicit_off() {
        assert!(enabled_from_env(None));
        assert!(enabled_from_env(Some("1")));
        assert!(!enabled_from_env(Some("0")));
        assert!(!enabled_from_env(Some(" FALSE ")));
    }
}
