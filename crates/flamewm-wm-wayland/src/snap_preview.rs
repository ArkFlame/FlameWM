//! Rounded snap-target preview for a move grab, and the one ring render path the desktop marquee
//! shares. Same style as the desktop selection: a 2px solid accent border on an 8px radius with a
//! transparent fill. The ring is a RING ONLY: nothing inside it is ever painted or damaged.
//!
//! [`RingPaint`] draws a [`RingOverlay`] in one of two ways. A rectangle that fits the tiled layout
//! keeps four corner tile textures, rasterised once per style, and four solid edges that are resized
//! in place. A resize or a move then changes only element geometry: no texture upload, no
//! allocation, and damage tracking diffs the old and new outline. A rectangle too small for tiles
//! takes the exact perimeter strips, rebuilt per size.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::solid::{SolidColorBuffer, SolidColorRenderElement};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::utils::{Physical, Point, Size, Transform};

use crate::model::Rect;
use crate::render::{Elem, premultiplied_argb_bytes};
use flamewm_render_core::outline::{OutlineStrip, RingCorner, RingLayout, RingOverlay};

/// Corner radius of `.desktop-selection` (`border-radius: 8px`).
pub(crate) const PREVIEW_RADIUS: u32 = 8;
/// Border width of `.desktop-selection` (`border: 2px solid`).
pub(crate) const PREVIEW_THICKNESS: u32 = 2;
/// Upper bound on a side. A larger frame draws no ring.
const MAX_SIDE: i32 = 32_767;

/// The preview's ring in `accent`. Both rings build their style here, so they cannot drift apart.
pub(crate) fn ring_style(accent: u32) -> RingOverlay {
    RingOverlay::new(
        PREVIEW_RADIUS,
        PREVIEW_THICKNESS,
        accent,
        flamewm_ui_core::style::PREVIEW_OUTLINE_ALPHA,
    )
}

/// One root-space piece of an outline: `(x, y, w, h)`.
pub(crate) type Piece = (i32, i32, i32, i32);

/// Appends `a` minus `b` to `out` as at most four disjoint pieces (top, bottom, left, right bands
/// of `a`). Appends nothing when `a` is degenerate; never allocates on its own.
fn subtract_into(a: Piece, b: Piece, out: &mut Vec<Piece>) {
    // Reject a degenerate rect before its far edge is computed: `a.0 + a.2` can overflow for a
    // rect near the coordinate limit even when its size is zero or negative.
    if a.2 <= 0 || a.3 <= 0 {
        return;
    }
    let (ax0, ay0, ax1, ay1) = (a.0, a.1, a.0 + a.2, a.1 + a.3);
    if b.2 <= 0 || b.3 <= 0 {
        out.push(a);
        return;
    }
    let (bx0, by0, bx1, by1) = (b.0, b.1, b.0 + b.2, b.1 + b.3);
    let (ix0, iy0) = (ax0.max(bx0), ay0.max(by0));
    let (ix1, iy1) = (ax1.min(bx1), ay1.min(by1));
    if ix0 >= ix1 || iy0 >= iy1 {
        out.push(a);
        return;
    }
    if ay0 < iy0 {
        out.push((ax0, ay0, a.2, iy0 - ay0));
    }
    if iy1 < ay1 {
        out.push((ax0, iy1, a.2, ay1 - iy1));
    }
    if ax0 < ix0 {
        out.push((ax0, iy0, ix0 - ax0, iy1 - iy0));
    }
    if ix1 < ax1 {
        out.push((ix1, iy0, ax1 - ix1, iy1 - iy0));
    }
}

/// Replaces every piece from `start` to the end of `out` with that piece minus `cut`, in place.
/// The survivors are appended after the old tail, then the old tail is drained, so no scratch
/// vector is allocated and the order matches a plain `flat_map` over the pieces.
fn subtract_from_tail(out: &mut Vec<Piece>, start: usize, cut: Piece) {
    let end = out.len();
    for i in start..end {
        let piece = out[i];
        subtract_into(piece, cut, out);
    }
    out.drain(start..end);
}

/// Stroke damage between two outlines into `out`, which is cleared first and keeps its capacity:
/// the exact symmetric difference, `old \ new` plus `new \ old`. A per-motion caller reuses one
/// `out` buffer, so a steady stream of motions allocates nothing once the buffer has grown.
pub(crate) fn stroke_damage_into(old: &[Piece], new: &[Piece], out: &mut Vec<Piece>) {
    out.clear();
    for &o in old {
        let start = out.len();
        out.push(o);
        for &c in new {
            subtract_from_tail(out, start, c);
        }
    }
    for &n in new {
        let start = out.len();
        out.push(n);
        for &c in old {
            subtract_from_tail(out, start, c);
        }
    }
}

/// Stroke damage between two outlines: the exact symmetric difference, `old \ new` plus
/// `new \ old`. Every outline (snap preview, desktop marquee, move, resize, selection) reports its
/// damage through this one function, so the regions are computed the same way everywhere. A hide
/// passes `new = &[]` and gets the old outline back whole; a first show passes `old = &[]`.
pub(crate) fn stroke_damage(old: &[Piece], new: &[Piece]) -> Vec<Piece> {
    let mut out = Vec::new();
    stroke_damage_into(old, new, &mut out);
    out
}

/// Root-space pieces of `style` drawn at `w x h` with its top-left at `origin`. This is the one
/// geometry source for the ring: [`RingPaint::rects`] and every damage path read it, so the damage
/// areas can never disagree with what [`RingPaint::set`] builds. Empty for a degenerate or oversized
/// frame, which draws no ring.
pub(crate) fn ring_pieces(style: RingOverlay, w: i32, h: i32, origin: (i32, i32)) -> Vec<Piece> {
    if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
        return Vec::new();
    }
    let (uw, uh) = (w as u32, h as u32);
    match style.layout(uw, uh) {
        Some(layout) => {
            let side = layout.tile as i32;
            let corners = layout
                .corners
                .iter()
                .map(|&(x, y)| (origin.0 + x as i32, origin.1 + y as i32, side, side));
            let edges = layout
                .edges
                .iter()
                .filter(|&&(_, _, ew, eh)| ew > 0 && eh > 0)
                .map(|&(x, y, ew, eh)| {
                    (
                        origin.0 + x as i32,
                        origin.1 + y as i32,
                        ew as i32,
                        eh as i32,
                    )
                });
            corners.chain(edges).collect()
        }
        None => style
            .strips(uw, uh)
            .into_iter()
            .map(|(x, y, sw, sh, _)| {
                (
                    origin.0 + x as i32,
                    origin.1 + y as i32,
                    sw as i32,
                    sh as i32,
                )
            })
            .collect(),
    }
}

/// Parses `FLAMEWM_RESIZE_RING_FAST`. Only an explicit `0` or `false` selects the previous
/// full-scene ring; unset or any other value keeps the cursor-slice ring.
pub(crate) fn ring_fast_from_env(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false")
    )
}

/// Process-wide kill switch, read from the environment once at first use.
pub(crate) fn ring_fast() -> bool {
    static FAST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FAST.get_or_init(|| {
        ring_fast_from_env(std::env::var("FLAMEWM_RESIZE_RING_FAST").ok().as_deref())
    })
}

/// Whether the next paint must be a full scene paint. Only the cursor-slice ring needs a scrub:
/// it can leave a ghost edge once it is hidden or a paint that showed it was deferred. The
/// kill-switch ring lives in the scene, so every change already repaints it.
pub(crate) const fn scrub_due(fast: bool, ring_ended: bool, deferred_while_visible: bool) -> bool {
    fast && (ring_ended || deferred_while_visible)
}

/// One exact-path strip: a buffer positioned from the ring's origin.
struct Strip {
    offset: (i32, i32),
    size: (i32, i32),
    buffer: MemoryRenderBuffer,
}

/// Premultiplied solid colour of a straight RGBA edge. Rounded like [`premultiplied_argb_bytes`],
/// so an edge matches the corner textures byte for byte.
fn premultiplied_color([r, g, b, a]: [u8; 4]) -> Color32F {
    let scale = |c: u8| f32::from(((u32::from(c) * u32::from(a) + 127) / 255) as u8) / 255.0;
    Color32F::new(scale(r), scale(g), scale(b), f32::from(a) / 255.0)
}

/// Exact-path strips as buffers, one per perimeter piece.
fn exact_strips(strips: Vec<OutlineStrip>) -> Vec<Strip> {
    strips
        .into_iter()
        .map(|(x, y, w, h, rgba)| Strip {
            offset: (x as i32, y as i32),
            size: (w as i32, h as i32),
            buffer: MemoryRenderBuffer::from_slice(
                &premultiplied_argb_bytes(&rgba),
                Fourcc::Argb8888,
                (w as i32, h as i32),
                1,
                Transform::Normal,
                None,
            ),
        })
        .collect()
}

/// A logical root point scaled to physical pixels, the form memory elements take.
fn scaled(at: (i32, i32), scale: f64) -> Point<f64, Physical> {
    Point::from((f64::from(at.0) * scale, f64::from(at.1) * scale))
}

/// The ring as overlay elements. The one render path for the snap preview and the desktop marquee.
#[derive(Default)]
pub(crate) struct RingPaint {
    /// What is drawn: the style and the frame size. `None` while no ring is set.
    key: Option<(RingOverlay, i32, i32)>,
    /// Style the corner tiles were rasterised for.
    tiles_for: Option<RingOverlay>,
    /// The four corner tiles in [`RingCorner::ALL`] order, built once per style.
    corners: Vec<MemoryRenderBuffer>,
    /// The four solid edges in top, bottom, left, right order. Resized in place, so their element
    /// ids stay stable and damage tracking diffs only their geometry.
    edges: [SolidColorBuffer; 4],
    /// Tiled layout of `key`; `None` when the exact path draws it.
    layout: Option<RingLayout>,
    /// Exact perimeter strips of `key`, drawn only when `layout` is `None`.
    strips: Vec<Strip>,
    /// Root-relative pieces of `key` (origin `(0, 0)`), computed once per geometry change. A move
    /// only adds its origin, so per-motion damage never recomputes the layout.
    pieces: Vec<Piece>,
    /// Geometry rebuilds: each change of `key`. A move keeps the same size and adds none.
    #[cfg(test)]
    pub(crate) piece_builds: u32,
    /// Raster passes: each tile set or exact strip set built. The tests assert the resize budget.
    #[cfg(test)]
    pub(crate) rasters: u32,
}

impl RingPaint {
    /// Sets the ring for `style` over a `w x h` rectangle. A move changes nothing here, and a resize
    /// on the tiled path changes only the edge geometry.
    pub(crate) fn set(&mut self, style: RingOverlay, w: i32, h: i32) {
        if self.key == Some((style, w, h)) {
            return;
        }
        self.key = Some((style, w, h));
        self.layout = None;
        self.strips.clear();
        self.pieces = ring_pieces(style, w, h, (0, 0));
        #[cfg(test)]
        {
            self.piece_builds += 1;
        }
        if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
            return;
        }
        let (uw, uh) = (w as u32, h as u32);
        if let Some(layout) = style.layout(uw, uh) {
            self.build_tiles(style);
            let color = premultiplied_color(style.edge_rgba());
            for (edge, &(_, _, ew, eh)) in self.edges.iter_mut().zip(&layout.edges) {
                edge.update((ew as i32, eh as i32), color);
            }
            self.layout = Some(layout);
        } else {
            self.strips = exact_strips(style.strips(uw, uh));
            self.count_raster();
        }
    }

    /// Rasterises the four corner tiles for `style`, unless they already exist for it.
    fn build_tiles(&mut self, style: RingOverlay) {
        if self.tiles_for == Some(style) {
            return;
        }
        let side = style.tile() as i32;
        self.corners = RingCorner::ALL
            .into_iter()
            .map(|corner| {
                MemoryRenderBuffer::from_slice(
                    &premultiplied_argb_bytes(&style.corner_rgba(corner)),
                    Fourcc::Argb8888,
                    (side, side),
                    1,
                    Transform::Normal,
                    None,
                )
            })
            .collect();
        self.tiles_for = Some(style);
        self.count_raster();
    }

    fn count_raster(&mut self) {
        #[cfg(test)]
        {
            self.rasters += 1;
        }
    }

    /// Drops the ring's tiles, strips and key. The edges keep their storage: they hold no texture.
    pub(crate) fn clear(&mut self) {
        self.key = None;
        self.tiles_for = None;
        self.corners.clear();
        self.layout = None;
        self.strips.clear();
        self.pieces.clear();
    }

    /// Root-space `(x, y, w, h)` of every piece with the ring at `origin`, written into `out`
    /// (cleared first). These are the only areas it occupies, so they bound its damage. Empty
    /// while no ring is set. Reads the cached pieces: no layout is computed here.
    pub(crate) fn rects_into(&self, origin: (i32, i32), out: &mut Vec<Piece>) {
        out.clear();
        if self.key.is_none() {
            return;
        }
        out.extend(
            self.pieces
                .iter()
                .map(|&(x, y, w, h)| (origin.0 + x, origin.1 + y, w, h)),
        );
    }

    /// Allocating form of [`Self::rects_into`].
    pub(crate) fn rects(&self, origin: (i32, i32)) -> Vec<Piece> {
        let mut out = Vec::with_capacity(self.pieces.len());
        self.rects_into(origin, &mut out);
        out
    }

    /// The ring as overlay elements, with its origin at `origin` in root-local logical pixels.
    pub(crate) fn elements(
        &self,
        renderer: &mut GlowRenderer,
        scale: f64,
        origin: (i32, i32),
    ) -> Vec<Elem> {
        let Some(layout) = self.layout else {
            return self
                .strips
                .iter()
                .filter_map(|strip| {
                    let at = (origin.0 + strip.offset.0, origin.1 + strip.offset.1);
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        scaled(at, scale),
                        &strip.buffer,
                        None,
                        None,
                        Some(Size::from(strip.size)),
                        Kind::Unspecified,
                    )
                    .ok()
                    .map(Elem::Memory)
                })
                .collect();
        };
        let side = layout.tile as i32;
        let mut out = Vec::with_capacity(8);
        for (buffer, &(x, y)) in self.corners.iter().zip(&layout.corners) {
            let at = (origin.0 + x as i32, origin.1 + y as i32);
            if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                scaled(at, scale),
                buffer,
                None,
                None,
                Some(Size::from((side, side))),
                Kind::Unspecified,
            ) {
                out.push(Elem::Memory(elem));
            }
        }
        for (edge, &(x, y, w, h)) in self.edges.iter().zip(&layout.edges) {
            if w == 0 || h == 0 {
                continue;
            }
            let at = scaled((origin.0 + x as i32, origin.1 + y as i32), scale);
            let at = Point::<i32, Physical>::from((at.x.round() as i32, at.y.round() as i32));
            out.push(Elem::Solid(SolidColorRenderElement::from_buffer(
                edge,
                at,
                scale,
                1.0,
                Kind::Unspecified,
            )));
        }
        out
    }
}

pub struct SnapPreview {
    accent: u32,
    /// `FLAMEWM_RESIZE_RING_FAST` read once: true puts the ring in the cursor slice.
    fast: bool,
    /// Set when a fast ring ends or a paint showing it is deferred; the next paint is full.
    scrub_owed: bool,
    /// The landing frame of the visible ring; `None` while hidden.
    shown: Option<Rect>,
    paint: RingPaint,
}

impl Default for SnapPreview {
    fn default() -> Self {
        Self {
            accent: flamewm_api::settings::DEFAULT_ACCENT_RGB,
            fast: ring_fast(),
            scrub_owed: false,
            shown: None,
            paint: RingPaint::default(),
        }
    }
}

impl SnapPreview {
    /// Records the accent from the shared settings owner. Returns whether it changed; a visible
    /// preview is re-rasterised in place, so the next frame paints the new colour.
    pub fn set_accent(&mut self, rgb: u32) -> bool {
        if self.accent == rgb {
            return false;
        }
        self.accent = rgb;
        if let Some(frame) = self.shown {
            self.paint.set(ring_style(rgb), frame.w, frame.h);
        }
        true
    }

    /// Shows the preview around `frame`. A move or a resize on the tiled path never rasterises: the
    /// tiles depend only on the accent. Returns whether the visible preview changed.
    pub fn show(&mut self, frame: Rect) -> bool {
        let changed = self.shown != Some(frame);
        self.paint.set(ring_style(self.accent), frame.w, frame.h);
        self.shown = Some(frame);
        changed
    }

    /// Whether a ring is visible. A visible ring spans outputs, so the paint wakes every output.
    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    /// The layout-space rect the visible ring is drawn around, or `None` while hidden. The wake now
    /// scopes by `pieces`; this bounding rect is kept for callers that need the whole ring extent.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn rect(&self) -> Option<Rect> {
        self.shown
    }

    /// Root-space pieces of the visible ring, empty while hidden. Capture them before a change and
    /// pass that snapshot to [`Self::damage_since`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pieces(&self) -> Vec<Piece> {
        match self.shown {
            Some(frame) => self.paint.rects((frame.x, frame.y)),
            None => Vec::new(),
        }
    }

    /// Stroke damage from the outline `before` to the ring now shown, through the shared
    /// [`stroke_damage`]. A move, resize, show or hide all come through here; a hide is the whole
    /// old ring and a first show is the whole new ring.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn damage_since(&self, before: &[Piece]) -> Vec<Piece> {
        stroke_damage(before, &self.pieces())
    }

    /// Whether the ring rides the cursor slice (`FLAMEWM_RESIZE_RING_FAST` not disabled).
    pub fn fast(&self) -> bool {
        self.fast
    }

    /// Whether the next paint owes a full scene scrub.
    pub fn scrub_owed(&self) -> bool {
        self.scrub_owed
    }

    /// Called once the scrub paint has built the full scene.
    pub fn clear_scrub(&mut self) {
        self.scrub_owed = false;
    }

    /// Called when a paint that showed the ring was deferred: the next paint must be full.
    pub fn defer_scrub(&mut self) {
        self.scrub_owed |= scrub_due(self.fast, false, self.is_visible());
    }

    /// Hides the preview while retaining its bounded paint cache for the next show. A fast ring
    /// that ends owes one full scrub paint so no ghost edge survives in the cursor-only frames.
    pub fn hide(&mut self) -> bool {
        if self.shown.take().is_none() {
            return false;
        }
        self.scrub_owed |= scrub_due(self.fast, true, false);
        true
    }

    /// The cached ring as overlay elements at the shown frame. Empty while hidden.
    pub fn elements(&self, renderer: &mut GlowRenderer, scale: f64) -> Vec<Elem> {
        let Some(frame) = self.shown else {
            return Vec::new();
        };
        self.paint.elements(renderer, scale, (frame.x, frame.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Rect = Rect {
        x: 10,
        y: 20,
        w: 300,
        h: 200,
    };

    #[test]
    fn show_rasterises_the_tiles_once_per_style() {
        let mut preview = SnapPreview::default();
        assert!(preview.show(FRAME));
        assert!(!preview.show(FRAME), "same frame is a cache hit");
        assert!(
            preview.show(Rect { x: 11, ..FRAME }),
            "a move is a visible change"
        );
        assert_eq!(preview.paint.rasters, 1, "a move re-rasterises nothing");
        assert!(
            preview.show(Rect { w: 301, ..FRAME }),
            "a resize is a visible change"
        );
        assert_eq!(
            preview.paint.rasters, 1,
            "a tiled resize re-rasterises nothing"
        );
        assert_eq!(preview.paint.layout.map(|l| l.edges[0].2), Some(301 - 20));
    }

    #[test]
    fn rect_tracks_the_shown_frame_and_clears_on_hide() {
        let mut preview = SnapPreview::default();
        assert_eq!(preview.rect(), None, "hidden ring has no rect");
        preview.show(FRAME);
        assert_eq!(preview.rect(), Some(FRAME));
        preview.show(Rect { x: 900, ..FRAME });
        assert_eq!(
            preview.rect(),
            Some(Rect { x: 900, ..FRAME }),
            "a move moves the rect"
        );
        preview.hide();
        assert_eq!(preview.rect(), None, "hide clears the rect");
    }

    #[test]
    fn hidden_preview_reuses_paint_and_updates_changed_accent() {
        let mut preview = SnapPreview::default();
        assert!(preview.show(FRAME));
        assert!(preview.hide());
        assert_eq!(preview.pieces(), [] as [(i32, i32, i32, i32); 0]);
        assert!(preview.show(FRAME));
        assert_eq!(preview.paint.rasters, 1);
        assert!(preview.hide());
        assert!(preview.set_accent(0x0012_3456));
        assert!(preview.show(FRAME));
        assert_eq!(preview.paint.rasters, 2);
    }

    #[test]
    fn resizing_a_built_ring_performs_zero_raster_or_texture_builds() {
        let mut preview = SnapPreview::default();
        preview.show(FRAME);
        let rasters = preview.paint.rasters;
        for i in 0..500 {
            preview.show(Rect {
                w: FRAME.w + i,
                h: FRAME.h + i / 2,
                ..FRAME
            });
        }
        assert_eq!(preview.paint.rasters, rasters, "500 resizes build no tile");
        assert_eq!(preview.paint.corners.len(), 4);
        let layout = preview.paint.layout.expect("still on the tiled path");
        assert_eq!(layout.edges[0].2, (FRAME.w + 499 - 20) as u32);
    }

    #[test]
    fn hundred_translation_motions_rasterise_once() {
        let mut preview = SnapPreview::default();
        preview.show(FRAME);
        for step in 1..=100 {
            let moved = Rect {
                x: FRAME.x + step,
                y: FRAME.y + step / 2,
                ..FRAME
            };
            assert!(preview.show(moved), "step {step} moves the visible ring");
        }
        assert_eq!(
            preview.paint.rasters, 1,
            "100 translations: one tile set, zero rebuilds"
        );
        assert_eq!(preview.shown.map(|s| s.x), Some(FRAME.x + 100));
    }

    #[test]
    fn one_second_of_outline_resize_costs_no_rasters() {
        let mut preview = SnapPreview::default();
        preview.show(FRAME);
        let rasters_before = preview.paint.rasters;
        // 1000 resize events, one per millisecond: a second of pointer motion.
        for i in 0..1000i32 {
            preview.show(Rect {
                w: FRAME.w + i + 1,
                h: FRAME.h + i + 1,
                ..FRAME
            });
        }
        assert_eq!(
            preview.paint.rasters - rasters_before,
            0,
            "one second of outline resize rasterises nothing"
        );
        let last = Rect {
            w: FRAME.w + 1000,
            h: FRAME.h + 1000,
            ..FRAME
        };
        assert_eq!(
            preview.shown.map(|s| (s.w, s.h)),
            Some((last.w, last.h)),
            "the ring lands on the last frame"
        );
        assert_eq!(
            preview.paint.key.map(|k| (k.1, k.2)),
            Some((last.w, last.h)),
            "the geometry key matches the last frame"
        );
    }

    #[test]
    fn a_frame_too_small_for_tiles_takes_the_exact_path() {
        let mut preview = SnapPreview::default();
        let small = Rect {
            w: 15,
            h: 12,
            ..FRAME
        };
        assert!(preview.show(small));
        assert!(preview.paint.layout.is_none());
        assert!(!preview.paint.strips.is_empty());
        assert_eq!(preview.paint.rasters, 1);
        assert!(preview.show(Rect { w: 16, ..small }));
        assert_eq!(
            preview.paint.rasters, 2,
            "exact strips are rebuilt per size"
        );
        assert!(preview.show(FRAME));
        assert!(preview.paint.layout.is_some(), "a big frame is tiled again");
        assert_eq!(preview.paint.rasters, 3, "and its tiles are built");
    }

    fn area(pieces: &[Piece]) -> i64 {
        pieces
            .iter()
            .map(|&(_, _, w, h)| i64::from(w) * i64::from(h))
            .sum()
    }

    fn covers(pieces: &[Piece], x: i32, y: i32) -> bool {
        pieces
            .iter()
            .any(|&(px, py, w, h)| x >= px && x < px + w && y >= py && y < py + h)
    }

    /// Pixel-exact check: damage is exactly the symmetric difference of the two outlines.
    fn assert_symmetric_difference(old: &[Piece], new: &[Piece]) {
        let damage = stroke_damage(old, new);
        for y in -5..60 {
            for x in -5..80 {
                let want = covers(old, x, y) != covers(new, x, y);
                assert_eq!(covers(&damage, x, y), want, "pixel {x},{y}");
            }
        }
    }

    #[test]
    fn an_unchanged_outline_has_no_stroke_damage() {
        let ring = [(0, 0, 10, 2), (0, 8, 10, 2), (0, 2, 2, 6), (8, 2, 2, 6)];
        assert_eq!(stroke_damage(&ring, &ring), [] as [(i32, i32, i32, i32); 0]);
    }

    #[test]
    fn a_move_damages_the_old_strip_and_the_new_strip_only() {
        let old = [(0, 0, 10, 10)];
        let new = [(3, 0, 10, 10)];
        let damage = stroke_damage(&old, &new);
        assert_eq!(area(&damage), 60, "3 columns lost plus 3 gained");
        assert_symmetric_difference(&old, &new);
    }

    #[test]
    fn a_grow_damages_only_the_added_band() {
        let old = [(0, 0, 10, 10)];
        let new = [(0, 0, 10, 14)];
        assert_eq!(stroke_damage(&old, &new), vec![(0, 10, 10, 4)]);
        assert_eq!(
            stroke_damage(&new, &old),
            vec![(0, 10, 10, 4)],
            "a shrink damages the same band"
        );
    }

    #[test]
    fn hide_and_first_show_damage_the_whole_outline() {
        let ring = [(0, 0, 12, 2), (0, 10, 12, 2), (0, 2, 2, 8), (10, 2, 2, 8)];
        assert_eq!(
            stroke_damage(&ring, &[]),
            ring.to_vec(),
            "hide is the old ring"
        );
        assert_eq!(
            stroke_damage(&[], &ring),
            ring.to_vec(),
            "show is the new ring"
        );
    }

    #[test]
    fn a_disjoint_move_damages_both_outlines_fully() {
        let old = [(0, 0, 4, 4)];
        let new = [(100, 100, 4, 4)];
        assert_eq!(area(&stroke_damage(&old, &new)), 32);
    }

    #[test]
    fn a_ring_piece_split_is_exact_for_moves_and_resizes() {
        let old = [(0, 0, 40, 2), (0, 2, 2, 20), (38, 2, 2, 20), (0, 22, 40, 2)];
        let moved = [(5, 0, 40, 2), (5, 2, 2, 20), (43, 2, 2, 20), (5, 22, 40, 2)];
        assert_symmetric_difference(&old, &moved);
        let grown = [(0, 0, 40, 2), (0, 2, 2, 24), (38, 2, 2, 24), (0, 26, 40, 2)];
        assert_symmetric_difference(&old, &grown);
    }

    #[test]
    fn kill_switch_defaults_on_and_only_zero_or_false_disables() {
        assert!(ring_fast_from_env(None));
        assert!(ring_fast_from_env(Some("1")));
        assert!(ring_fast_from_env(Some("")));
        assert!(!ring_fast_from_env(Some("0")));
        assert!(!ring_fast_from_env(Some(" 0 ")));
        assert!(!ring_fast_from_env(Some("False")));
        assert!(ring_fast_from_env(Some("no")));
    }

    #[test]
    fn scrub_is_owed_only_by_a_fast_ring_ending_or_deferring() {
        assert!(scrub_due(true, true, false), "a fast ring ending scrubs");
        assert!(
            scrub_due(true, false, true),
            "a deferred visible paint scrubs"
        );
        assert!(!scrub_due(true, false, false));
        assert!(
            !scrub_due(false, true, true),
            "the kill switch never scrubs"
        );
    }

    #[test]
    fn ending_a_fast_ring_owes_one_scrub_until_the_paint_takes_it() {
        let mut preview = SnapPreview {
            fast: true,
            ..SnapPreview::default()
        };
        preview.show(FRAME);
        assert!(!preview.scrub_owed());
        assert!(preview.hide());
        assert!(preview.scrub_owed());
        preview.clear_scrub();
        assert!(!preview.scrub_owed());
        assert!(
            !preview.hide(),
            "hiding again changes nothing and owes nothing"
        );
        assert!(!preview.scrub_owed());
    }

    #[test]
    fn kill_switch_ring_never_owes_a_scrub() {
        let mut preview = SnapPreview {
            fast: false,
            ..SnapPreview::default()
        };
        preview.show(FRAME);
        preview.hide();
        preview.show(FRAME);
        preview.defer_scrub();
        assert!(!preview.scrub_owed());
    }

    #[test]
    fn deferred_visible_paint_owes_a_scrub() {
        let mut preview = SnapPreview {
            fast: true,
            ..SnapPreview::default()
        };
        preview.defer_scrub();
        assert!(!preview.scrub_owed(), "nothing visible, nothing to scrub");
        preview.show(FRAME);
        preview.defer_scrub();
        assert!(preview.scrub_owed());
    }

    #[test]
    fn hide_keeps_the_paint_cache_and_reports_only_real_changes() {
        let mut preview = SnapPreview::default();
        assert!(!preview.hide(), "hiding a hidden preview is a no-op");
        preview.show(FRAME);
        assert!(preview.hide());
        assert!(preview.pieces().is_empty(), "hidden ring draws no pieces");
        assert!(preview.paint.key.is_some(), "bounded cache survives hide");
        assert!(!preview.paint.corners.is_empty());
        assert!(preview.shown.is_none());
    }

    #[test]
    fn accent_change_re_rasterises_a_visible_preview_only() {
        let mut preview = SnapPreview::default();
        let accent = preview.accent;
        assert!(!preview.set_accent(accent));
        assert!(preview.set_accent(0x00ef_4048));
        assert!(preview.shown.is_none());
        preview.show(FRAME);
        let rasters = preview.paint.rasters;
        assert!(preview.set_accent(0x0011_2233));
        assert_eq!(preview.paint.rasters, rasters + 1);
        assert_eq!(
            preview.paint.key.map(|k| k.0),
            Some(ring_style(0x0011_2233))
        );
    }

    #[test]
    fn ring_is_rounded_and_degenerate_frames_draw_nothing() {
        // Corner pixel sits outside the 8px arc; the mid-edge pixel is on the 2px band.
        let rgba = flamewm_render_core::outline::outline_rgba(
            300,
            200,
            PREVIEW_RADIUS,
            PREVIEW_THICKNESS,
            0x003d_aee9,
            255,
        );
        let alpha = |x: usize, y: usize| rgba[(y * 300 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "rounded corner is transparent");
        assert_eq!(alpha(150, 0), 255, "top edge is the accent border");
        assert_eq!(alpha(150, 100), 0, "fill stays transparent");
        let mut paint = RingPaint::default();
        paint.set(ring_style(0x003d_aee9), 0, 200);
        assert_eq!(paint.rects((0, 0)), [] as [(i32, i32, i32, i32); 0]);
        assert!(paint.layout.is_none());
    }

    const SMALL: Rect = Rect {
        x: 0,
        y: 0,
        w: 30,
        h: 20,
    };

    #[test]
    fn ring_pieces_is_the_geometry_the_paint_draws_on_both_paths() {
        let style = ring_style(0x003d_aee9);
        let mut paint = RingPaint::default();
        for (w, h) in [(300, 200), (30, 20), (15, 12)] {
            paint.set(style, w, h);
            assert_eq!(
                paint.rects((7, 9)),
                ring_pieces(style, w, h, (7, 9)),
                "{w}x{h}: one source of ring geometry"
            );
            assert_ne!(paint.rects((7, 9)), [] as [(i32, i32, i32, i32); 0]);
        }
        assert!(paint.layout.is_none(), "the last frame took the exact path");
        assert_eq!(
            ring_pieces(style, 0, 20, (0, 0)),
            [] as [(i32, i32, i32, i32); 0]
        );
        assert_eq!(
            ring_pieces(style, 30, MAX_SIDE + 1, (0, 0)),
            [] as [(i32, i32, i32, i32); 0]
        );
    }

    #[test]
    fn snap_preview_move_damage_is_the_exact_symmetric_difference() {
        let mut preview = SnapPreview::default();
        preview.show(SMALL);
        let before = preview.pieces();
        assert!(preview.show(Rect {
            x: 3,
            y: 2,
            ..SMALL
        }));
        assert_eq!(
            preview.damage_since(&before),
            stroke_damage(&before, &preview.pieces())
        );
        assert_symmetric_difference(&before, &preview.pieces());
        assert_ne!(
            preview.damage_since(&before),
            [] as [(i32, i32, i32, i32); 0]
        );
    }

    #[test]
    fn snap_preview_resize_damage_matches_the_exact_symmetric_difference() {
        let mut preview = SnapPreview::default();
        preview.show(SMALL);
        let before = preview.pieces();
        assert!(preview.show(Rect {
            w: 40,
            h: 26,
            ..SMALL
        }));
        assert_symmetric_difference(&before, &preview.pieces());
    }

    #[test]
    fn snap_preview_first_show_and_hide_damage_the_whole_ring() {
        let mut preview = SnapPreview::default();
        let nothing = preview.pieces();
        assert!(nothing.is_empty(), "hidden ring has no pieces");
        preview.show(SMALL);
        let ring = preview.pieces();
        assert_eq!(
            preview.damage_since(&nothing),
            ring,
            "first show is the new ring"
        );
        let before = preview.pieces();
        assert!(preview.hide());
        assert_eq!(
            preview.damage_since(&before),
            before,
            "hide is the old ring"
        );
        assert!(
            preview.damage_since(&[]).is_empty(),
            "nothing before, nothing after"
        );
    }

    #[test]
    fn snap_preview_unchanged_frame_has_no_damage() {
        let mut preview = SnapPreview::default();
        preview.show(FRAME);
        let before = preview.pieces();
        assert!(!preview.show(FRAME));
        assert_eq!(
            preview.damage_since(&before),
            [] as [(i32, i32, i32, i32); 0]
        );
    }

    /// A one-pixel move changes exactly the stroke pixels that differ, and the damage buffer agrees
    /// pixel for pixel with the brute-force symmetric difference.
    #[test]
    fn a_one_pixel_move_damages_only_the_changed_stroke_pixels() {
        let style = ring_style(0x00ff_ffff);
        let old = ring_pieces(style, 60, 40, (10, 10));
        let new = ring_pieces(style, 60, 40, (11, 10));
        let mut damage = Vec::new();
        stroke_damage_into(&old, &new, &mut damage);
        let (mut changed, mut damaged) = (0, 0);
        for y in 0..60 {
            for x in 0..90 {
                let want = covers(&old, x, y) != covers(&new, x, y);
                changed += i64::from(want);
                damaged += i64::from(covers(&damage, x, y));
                assert_eq!(covers(&damage, x, y), want, "pixel {x},{y}");
            }
        }
        assert_eq!(damaged, changed);
        assert!(
            changed > 0 && changed <= 2 * 40 * 2 * 2,
            "only the left and right strips change, got {changed} pixels"
        );
    }

    /// The reusable buffer yields the same pieces as the allocating form on every motion.
    #[test]
    fn stroke_damage_into_matches_stroke_damage_across_motions() {
        let style = ring_style(0x00ff_ffff);
        let mut out = Vec::new();
        for step in 1..50 {
            let before = ring_pieces(style, 60, 40, (step - 1, 3));
            let after = ring_pieces(style, 60, 40, (step, 3));
            stroke_damage_into(&before, &after, &mut out);
            assert_eq!(out, stroke_damage(&before, &after), "step {step}");
        }
    }

    /// Moves reuse the cached pieces: one geometry build serves every move at the same size, and
    /// the cached pieces offset to exactly what the layout computes at the new origin.
    #[test]
    fn ring_paint_caches_pieces_so_a_move_rebuilds_nothing() {
        let style = ring_style(0x00ff_ffff);
        let mut paint = RingPaint::default();
        let mut out = Vec::new();
        for x in 0..100 {
            paint.set(style, 60, 40);
            paint.rects_into((x, 5), &mut out);
            assert_eq!(out, ring_pieces(style, 60, 40, (x, 5)), "move {x}");
        }
        assert_eq!(
            paint.piece_builds, 1,
            "one geometry build serves every move"
        );
        paint.set(style, 61, 40);
        assert_eq!(paint.piece_builds, 2, "a resize rebuilds once");
        paint.clear();
        paint.rects_into((0, 0), &mut out);
        assert!(out.is_empty(), "a cleared ring has no pieces");
    }
}
