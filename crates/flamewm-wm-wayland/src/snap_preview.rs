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
    }

    /// Root-space `(x, y, w, h)` of every piece with the ring at `origin`. These are the only areas
    /// it occupies, so they bound its damage. Empty while no ring is set.
    pub(crate) fn rects(&self, origin: (i32, i32)) -> Vec<(i32, i32, i32, i32)> {
        match self.layout {
            Some(layout) => {
                let side = layout.tile as i32;
                let corners = layout
                    .corners
                    .iter()
                    .map(|&(x, y)| (origin.0 + x as i32, origin.1 + y as i32, side, side));
                let edges = layout
                    .edges
                    .iter()
                    .filter(|&&(_, _, w, h)| w > 0 && h > 0)
                    .map(|&(x, y, w, h)| {
                        (origin.0 + x as i32, origin.1 + y as i32, w as i32, h as i32)
                    });
                corners.chain(edges).collect()
            }
            None => self
                .strips
                .iter()
                .map(|s| {
                    (
                        origin.0 + s.offset.0,
                        origin.1 + s.offset.1,
                        s.size.0,
                        s.size.1,
                    )
                })
                .collect(),
        }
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

    /// The layout-space rect the visible ring is drawn around, or `None` while hidden. The wake
    /// scopes the ring to the outputs this rect touches, so it must match what `elements` draws.
    pub fn rect(&self) -> Option<Rect> {
        self.shown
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

    /// Hides the preview and drops its tiles. Returns whether it was visible. A fast ring that ends
    /// owes one full scrub paint so no ghost edge survives in the cursor-only frames.
    pub fn hide(&mut self) -> bool {
        if self.shown.take().is_none() {
            return false;
        }
        self.paint.clear();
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
    fn hide_drops_the_tiles_and_reports_only_real_changes() {
        let mut preview = SnapPreview::default();
        assert!(!preview.hide(), "hiding a hidden preview is a no-op");
        preview.show(FRAME);
        assert!(preview.hide());
        assert!(preview.paint.corners.is_empty());
        assert!(preview.paint.key.is_none());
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
        assert!(paint.rects((0, 0)).is_empty());
        assert!(paint.layout.is_none());
    }
}
