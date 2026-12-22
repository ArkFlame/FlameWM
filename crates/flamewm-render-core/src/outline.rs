//! Backend-neutral window outline rasteriser (`windowOutlineColor`, `windowOutlineOpacity`,
//! `windowOutlineWidth`, `outlines`).
//!
//! One shared contract: the X11 frame painter and the Wayland overlay element paint these exact
//! bytes, so the two backends cannot drift. The band is `thickness` px wide, antialiased by 4x4
//! supersampling, and follows the rounded rectangle of `width` x `height` with corner `radius`.
//! It occupies the outermost `thickness` pixels of that silhouette (inset 0): the outer edge of the
//! band is the exact silhouette edge, so nothing is drawn outside the frame. `thickness == 0`
//! draws nothing.
//!
//! Every buffer here is straight-alpha RGBA, the shared image contract. A consumer that needs
//! premultiplied bytes (the Wayland memory element) converts once, in its own buffer, and never
//! re-rasterises the arc.
//!
//! `radius <= 1` is a plain rectangular border; a larger radius is clamped to
//! `min(width, height) / 2`, and so is `thickness`, so a tiny frame still yields a valid
//! silhouette.

/// Supersampling samples per axis: 16 samples per pixel keeps a 12px arc smooth.
const SAMPLES: u32 = 4;

/// Opacity of one ring pixel: the configured outline opacity scaled by the pixel coverage.
///
/// Shared rounding, so the X11 frame compositor and the Wayland overlay produce identical alpha.
#[must_use]
pub const fn ring_alpha(opacity: u8, coverage: u8) -> u8 {
    ((opacity as u16 * coverage as u16 + 127) / 255) as u8
}

/// One strip of the ring: `(x, y, width, height, rgba)`, positioned from the frame origin.
pub type OutlineStrip = (u32, u32, u32, u32, Vec<u8>);

/// Whether pixel `(x, y)` lies on the plain `thickness`-wide rectangular border of a
/// `width` x `height` rect. Written without `x + thickness`, whose u32 sum can overflow for an
/// extreme width; the saturated form is the exact mathematical test.
fn on_rect_border(width: u32, height: u32, thickness: u32, x: u32, y: u32) -> bool {
    x < thickness
        || y < thickness
        || x >= width.saturating_sub(thickness)
        || y >= height.saturating_sub(thickness)
}

/// Whether a point is inside the rounded rectangle `w` x `h` with corner `radius`.
fn inside_rounded(px: f32, py: f32, w: f32, h: f32, radius: f32) -> bool {
    if px < 0.0 || py < 0.0 || px >= w || py >= h {
        return false;
    }
    if radius <= 0.0 {
        return true;
    }
    // `max`/`min` instead of `clamp`: `clamp` panics when f32 rounding at huge sizes makes lo > hi.
    let dx = px - px.max(radius).min(w - radius);
    let dy = py - py.max(radius).min(h - radius);
    dx * dx + dy * dy <= radius * radius
}

/// Coverage (`0..=255`) of the antialiased `thickness`-px band on the rounded-rect silhouette, at
/// pixel `(x, y)`. Exterior and interior are 0; a fully covered band pixel is 255.
#[must_use]
pub fn ring_coverage(width: u32, height: u32, radius: u32, thickness: u32, x: u32, y: u32) -> u8 {
    if width == 0 || height == 0 || x >= width || y >= height {
        return 0;
    }
    let half = width.min(height) / 2;
    let thickness = thickness.min(half);
    if thickness == 0 {
        return 0;
    }
    let radius = radius.min(half);
    if radius <= 1 {
        // A plain rectangular border `thickness` px wide: every outermost pixel, nothing else.
        return if on_rect_border(width, height, thickness, x, y) {
            255
        } else {
            0
        };
    }
    let (w, h) = (width as f32, height as f32);
    let (outer, inner) = (radius as f32, radius.saturating_sub(thickness) as f32);
    let band = thickness as f32;
    let mut hits = 0;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
            let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
            // The band is the exact silhouette minus the same silhouette inset by `thickness`.
            if inside_rounded(px, py, w, h, outer)
                && !inside_rounded(px - band, py - band, w - 2.0 * band, h - 2.0 * band, inner)
            {
                hits += 1;
            }
        }
    }
    ((hits * 255 + SAMPLES * SAMPLES / 2) / (SAMPLES * SAMPLES)) as u8
}

/// Sign of the signed distance field of a rounded rectangle: negative inside, positive outside.
/// The decision is `radial <= corner`, the exact expression [`inside_rounded`] uses; returning a
/// sign instead of `radial - corner` avoids subtraction rounding drift, so a GPU port can compare
/// distances without diverging from the rasteriser's pixels.
fn rounded_rect_sdf(px: f32, py: f32, w: f32, h: f32, radius: f32) -> f32 {
    if px < 0.0 || py < 0.0 || px >= w || py >= h {
        return 1.0;
    }
    if radius <= 0.0 {
        return -1.0;
    }
    // `max`/`min` instead of `clamp`: `clamp` panics when f32 rounding at huge sizes makes lo > hi.
    let dx = px - px.max(radius).min(w - radius);
    let dy = py - py.max(radius).min(h - radius);
    let radial = dx * dx + dy * dy;
    let corner = radius * radius;
    if radial <= corner { -1.0 } else { 1.0 }
}

/// Distance-field form of [`ring_coverage`]: same arguments, same per-pixel coverage, no raster
/// buffer. For each of the 4x4 sub-samples the outer silhouette SDF must be inside and the silhouette
/// inset by `thickness` must be outside; the hit count is rounded identically. Kept additive: no
/// production caller yet, so pixels cannot change. Step 1 of the resize-ring remaster.
#[must_use]
pub fn ring_coverage_sdf(
    width: u32,
    height: u32,
    radius: u32,
    thickness: u32,
    x: u32,
    y: u32,
) -> u8 {
    if width == 0 || height == 0 || x >= width || y >= height {
        return 0;
    }
    let half = width.min(height) / 2;
    let thickness = thickness.min(half);
    if thickness == 0 {
        return 0;
    }
    let radius = radius.min(half);
    if radius <= 1 {
        return if on_rect_border(width, height, thickness, x, y) {
            255
        } else {
            0
        };
    }
    let (w, h) = (width as f32, height as f32);
    let (outer, inner) = (radius as f32, radius.saturating_sub(thickness) as f32);
    let band = thickness as f32;
    let mut hits = 0;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
            let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
            if rounded_rect_sdf(px, py, w, h, outer) <= 0.0
                && rounded_rect_sdf(px - band, py - band, w - 2.0 * band, h - 2.0 * band, inner)
                    > 0.0
            {
                hits += 1;
            }
        }
    }
    ((hits * 255 + SAMPLES * SAMPLES / 2) / (SAMPLES * SAMPLES)) as u8
}

/// Largest corner tile: the side two of them take in a 32 767 px frame. A bigger style is never
/// tiled, so a tile always fits a Wayland buffer.
const MAX_TILE: u32 = 16_383;

/// One of the four corner tiles of a [`RingOverlay`], named by its corner of the rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl RingCorner {
    /// Every corner, in the order [`RingLayout::corners`] lists them.
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];
}

/// A rounded ring drawn as four corner tiles and four straight edges, with geometry that does not
/// depend on the rectangle's size.
///
/// A corner tile is `tile()` = `radius + thickness` pixels square and holds the whole arc and band
/// of its corner. The four tiles are mirror images of one reference, so every rectangle that
/// [`Self::fits`] gets the same tiles and a consumer rasterises them once per style. Between the
/// tiles a straight edge pixel has full coverage, so each edge is one solid colour,
/// [`Self::edge_rgba`]: a resize only moves the edges. The ring is the outline alone. Nothing inside
/// the rectangle inset by `tile()` is covered, and the five pieces never overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingOverlay {
    radius: u32,
    thickness: u32,
    rgb: u32,
    alpha: u8,
}

/// Where a [`RingOverlay`] sits in one rectangle, as `(x, y, w, h)` rects relative to its origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingLayout {
    /// Side of every corner tile.
    pub tile: u32,
    /// Top-left origin of each corner tile, in [`RingCorner::ALL`] order.
    pub corners: [(u32, u32); 4],
    /// Top, bottom, left and right edges. Top and bottom are empty when `w == 2 * tile`, left and
    /// right when `h == 2 * tile`.
    pub edges: [(u32, u32, u32, u32); 4],
}

impl RingOverlay {
    /// The ring of `radius` and `thickness` in `rgb` at `alpha`. A radius of 0 or 1 is a plain
    /// rectangular border and is stored as 0, which draws the same pixels.
    #[must_use]
    pub const fn new(radius: u32, thickness: u32, rgb: u32, alpha: u8) -> Self {
        let radius = if radius <= 1 { 0 } else { radius };
        Self {
            radius,
            thickness,
            rgb,
            alpha,
        }
    }

    /// Whether the ring draws nothing: no thickness or no alpha.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.thickness == 0 || self.alpha == 0
    }

    /// Side of a corner tile: the arc plus the band.
    #[must_use]
    pub const fn tile(&self) -> u32 {
        self.radius.saturating_add(self.thickness)
    }

    /// Whether a `w x h` rectangle takes the tiled layout. Smaller rectangles, and styles whose tile
    /// exceeds [`MAX_TILE`], take the exact path ([`Self::strips`]) because their tiles would
    /// overlap.
    #[must_use]
    pub const fn fits(&self, w: u32, h: u32) -> bool {
        let tile = self.tile();
        !self.is_empty() && tile <= MAX_TILE && w >= 2 * tile && h >= 2 * tile
    }

    /// The tiled layout in a `w x h` rectangle, or `None` when [`Self::fits`] is false.
    #[must_use]
    pub fn layout(&self, w: u32, h: u32) -> Option<RingLayout> {
        if !self.fits(w, h) {
            return None;
        }
        let tile = self.tile();
        let t = self.thickness;
        Some(RingLayout {
            tile,
            corners: [(0, 0), (w - tile, 0), (0, h - tile), (w - tile, h - tile)],
            edges: [
                (tile, 0, w - 2 * tile, t),
                (tile, h - t, w - 2 * tile, t),
                (0, tile, t, h - 2 * tile),
                (w - t, tile, t, h - 2 * tile),
            ],
        })
    }

    /// Straight-alpha RGBA of one corner tile, `tile()` pixels square. Empty when the style has no
    /// tile at all ([`Self::fits`] is false for every size).
    #[must_use]
    pub fn corner_rgba(&self, corner: RingCorner) -> Vec<u8> {
        if self.is_empty() || self.tile() > MAX_TILE {
            return Vec::new();
        }
        let side = self.tile();
        // A 2 * side square holds the arc of every corner that fits: its top-left quadrant is the
        // tile at any size that fits, so the reference never depends on the real rectangle.
        let reference = 2 * side;
        let (r, g, b) = (
            (self.rgb >> 16) as u8,
            (self.rgb >> 8) as u8,
            self.rgb as u8,
        );
        let mut out = vec![0_u8; (side * side * 4) as usize];
        for y in 0..side {
            for x in 0..side {
                let (sx, sy) = match corner {
                    RingCorner::TopLeft => (x, y),
                    RingCorner::TopRight => (side - 1 - x, y),
                    RingCorner::BottomLeft => (x, side - 1 - y),
                    RingCorner::BottomRight => (side - 1 - x, side - 1 - y),
                };
                let coverage =
                    ring_coverage(reference, reference, self.radius, self.thickness, sx, sy);
                if coverage == 0 {
                    continue;
                }
                let at = ((y * side + x) * 4) as usize;
                out[at..at + 4].copy_from_slice(&[r, g, b, ring_alpha(self.alpha, coverage)]);
            }
        }
        out
    }

    /// Straight-alpha RGBA of every straight edge pixel. Its coverage is full, so the alpha is the
    /// outline alpha and the colour is the whole edge.
    #[must_use]
    pub const fn edge_rgba(&self) -> [u8; 4] {
        [
            (self.rgb >> 16) as u8,
            (self.rgb >> 8) as u8,
            self.rgb as u8,
            ring_alpha(self.alpha, 255),
        ]
    }

    /// The exact perimeter strips of this ring in a `w x h` rectangle: the reference every tiled
    /// layout must match, and the path for a rectangle that [`Self::fits`] rejects.
    #[must_use]
    pub fn strips(&self, w: u32, h: u32) -> Vec<OutlineStrip> {
        outline_strips(w, h, self.radius, self.thickness, self.rgb, self.alpha)
    }
}

/// `width * height * 4` straight-alpha RGBA of the ring, zero where the coverage is 0.
#[must_use]
pub fn outline_rgba(
    width: u32,
    height: u32,
    radius: u32,
    thickness: u32,
    rgb: u32,
    alpha: u8,
) -> Vec<u8> {
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    if alpha == 0 || thickness == 0 || width == 0 || height == 0 {
        return out;
    }
    // The ring only reaches the perimeter strips: rasterize those and blit them into the image
    // instead of supersampling every interior pixel.
    for (x, y, w, h, rgba) in outline_strips(width, height, radius, thickness, rgb, alpha) {
        let row_bytes = w as usize * 4;
        for row in 0..h as usize {
            let dst = ((y as usize + row) * width as usize + x as usize) * 4;
            let src = row * row_bytes;
            out[dst..dst + row_bytes].copy_from_slice(&rgba[src..src + row_bytes]);
        }
    }
    out
}

/// The same image as [`outline_rgba`] cut into the bounded perimeter strips a caller uploads:
/// top band, bottom band, then the left and right bands between them. `width * height * 4` bytes
/// are never allocated for a large frame.
#[must_use]
pub fn outline_strips(
    width: u32,
    height: u32,
    radius: u32,
    thickness: u32,
    rgb: u32,
    alpha: u8,
) -> Vec<OutlineStrip> {
    if alpha == 0 || thickness == 0 || width == 0 || height == 0 {
        return Vec::new();
    }
    let half = width.min(height) / 2;
    let thickness = thickness.min(half);
    let radius = radius.min(half);
    // Rows and columns the band can reach: the corner arcs span `radius` pixels plus the band.
    let band = if radius <= 1 {
        thickness
    } else {
        radius + thickness
    };
    let top_h = band.min(height);
    let bottom_h = band.min(height - top_h);
    let mid_y = top_h;
    let mid_h = height - top_h - bottom_h;
    let left_w = band.min(width);
    let right_w = band.min(width - left_w);
    // Four perimeter bands at most: top, bottom, left, right.
    let mut strips = Vec::with_capacity(4);
    for (x, y, w, h) in [
        (0, 0, width, top_h),
        (0, height - bottom_h, width, bottom_h),
        (0, mid_y, left_w, mid_h),
        (width - right_w, mid_y, right_w, mid_h),
    ] {
        if w > 0 && h > 0 {
            let rgba = strip_rgba(width, height, radius, thickness, rgb, alpha, (x, y, w, h));
            strips.push((x, y, w, h, rgba));
        }
    }
    strips
}

/// Ring pixels of one `(x, y, w, h)` region, indexed from the frame origin.
fn strip_rgba(
    width: u32,
    height: u32,
    radius: u32,
    thickness: u32,
    rgb: u32,
    alpha: u8,
    (x0, y0, w, h): (u32, u32, u32, u32),
) -> Vec<u8> {
    let mut out = vec![0_u8; w as usize * h as usize * 4];
    // The colour bytes are loop-invariant: split them once, not once per painted pixel.
    let (r, g, b) = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    for y in 0..h {
        for x in 0..w {
            let coverage = ring_coverage(width, height, radius, thickness, x0 + x, y0 + y);
            if coverage == 0 {
                continue;
            }
            let at = ((y as usize * w as usize) + x as usize) * 4;
            out[at..at + 4].copy_from_slice(&[r, g, b, ring_alpha(alpha, coverage)]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reconstruct(
        width: u32,
        height: u32,
        radius: u32,
        thickness: u32,
        rgb: u32,
        alpha: u8,
    ) -> Vec<u8> {
        let mut full = vec![0_u8; width as usize * height as usize * 4];
        for (x, y, w, h, rgba) in outline_strips(width, height, radius, thickness, rgb, alpha) {
            for row in 0..h {
                let src = (row as usize * w as usize) * 4;
                let dst = ((y + row) as usize * width as usize + x as usize) * 4;
                full[dst..dst + w as usize * 4].copy_from_slice(&rgba[src..src + w as usize * 4]);
            }
        }
        full
    }

    #[test]
    fn strips_reconstruct_the_full_image() {
        for (w, h, r) in [
            (120, 80, 12),
            (200, 200, 6),
            (64, 40, 0),
            (40, 64, 1),
            (30, 30, 99),
        ] {
            for thickness in [1_u32, 2, 4] {
                for alpha in [127_u8, 255] {
                    let full = outline_rgba(w, h, r, thickness, 0x00ab_cdef, alpha);
                    assert_eq!(
                        reconstruct(w, h, r, thickness, 0x00ab_cdef, alpha),
                        full,
                        "{w}x{h} r{r} t{thickness}"
                    );
                }
            }
        }
    }

    #[test]
    fn strips_are_perimeter_only() {
        let (w, h, r) = (1920_u32, 1080_u32, 12_u32);
        let pixels: u64 = outline_strips(w, h, r, 1, 0x00ff_ffff, 127)
            .iter()
            .map(|(_, _, sw, sh, _)| u64::from(*sw) * u64::from(*sh))
            .sum();
        assert!(
            pixels < u64::from(w) * u64::from(h) / 4,
            "perimeter strips must stay far below a full-window buffer, got {pixels}"
        );
    }

    /// `thickness` is the band width: 1 covers one outer pixel row/column, 2 covers two.
    #[test]
    fn thickness_two_draws_a_two_pixel_band() {
        let (w, h, r) = (120_u32, 80_u32, 12_u32);
        let alpha_at = |thickness: u32, x: u32, y: u32| {
            let full = outline_rgba(w, h, r, thickness, 0x00ff_ffff, 255);
            full[(y as usize * w as usize + x as usize) * 4 + 3]
        };
        // Left edge, away from the corner arcs.
        assert_eq!((alpha_at(1, 0, 40), alpha_at(1, 1, 40)), (255, 0));
        assert_eq!((alpha_at(2, 0, 40), alpha_at(2, 1, 40)), (255, 255));
        assert_eq!(alpha_at(2, 2, 40), 0, "the band is exactly two pixels wide");
        // Bottom edge.
        assert_eq!((alpha_at(1, 60, h - 1), alpha_at(1, 60, h - 2)), (255, 0));
        assert_eq!((alpha_at(2, 60, h - 1), alpha_at(2, 60, h - 2)), (255, 255));
        assert_eq!(alpha_at(2, 60, h - 3), 0);
        // Top edge and the band on the straight middle rows.
        assert_eq!((alpha_at(2, 60, 0), alpha_at(2, 60, 1)), (255, 255));
        assert_eq!(alpha_at(2, 60, 2), 0);
    }

    #[test]
    fn zero_thickness_draws_nothing() {
        let (w, h, r) = (120_u32, 80_u32, 12_u32);
        assert!(
            outline_rgba(w, h, r, 0, 0x00ff_ffff, 255)
                .iter()
                .all(|byte| *byte == 0)
        );
        assert_eq!(outline_strips(w, h, r, 0, 0x00ff_ffff, 255).len(), 0);
        for y in 0..h {
            for x in 0..w {
                assert_eq!(ring_coverage(w, h, r, 0, x, y), 0, "{x},{y}");
            }
        }
    }

    #[test]
    fn ring_is_mirror_symmetric_on_both_axes() {
        let (w, h, r, t) = (90_u32, 50_u32, 16_u32, 2_u32);
        for y in 0..h {
            for x in 0..w {
                let coverage = ring_coverage(w, h, r, t, x, y);
                assert_eq!(
                    coverage,
                    ring_coverage(w, h, r, t, w - 1 - x, y),
                    "x {x} y {y}"
                );
                assert_eq!(
                    coverage,
                    ring_coverage(w, h, r, t, x, h - 1 - y),
                    "x {x} y {y}"
                );
            }
        }
    }

    #[test]
    fn straight_edges_are_exactly_the_alpha() {
        let (w, h, r, alpha) = (120_u32, 80_u32, 12_u32, 127_u8);
        let full = outline_rgba(w, h, r, 1, 0x0011_2233, alpha);
        let pixel = |x: u32, y: u32| {
            let at = (y as usize * w as usize + x as usize) * 4;
            &full[at..at + 4]
        };
        assert_eq!(pixel(60, 0), [0x11, 0x22, 0x33, alpha]);
        assert_eq!(pixel(60, h - 1), [0x11, 0x22, 0x33, alpha]);
        assert_eq!(pixel(0, 40), [0x11, 0x22, 0x33, alpha]);
        assert_eq!(pixel(w - 1, 40), [0x11, 0x22, 0x33, alpha]);
        assert_eq!(pixel(60, 40), [0, 0, 0, 0], "interior stays empty");
    }

    #[test]
    fn radius_zero_and_one_are_rectangular_borders() {
        let (w, h) = (40_u32, 24_u32);
        assert_eq!(
            outline_rgba(w, h, 0, 1, 0x00ff_ffff, 255),
            outline_rgba(w, h, 1, 1, 0x00ff_ffff, 255)
        );
        for y in 0..h {
            for x in 0..w {
                let border = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
                let expected = if border { 255 } else { 0 };
                assert_eq!(
                    ring_coverage(w, h, 0, 1, x, y),
                    expected,
                    "radius 0 at {x},{y}"
                );
            }
        }
        // A thicker rectangular border keeps its full width at every edge.
        for (x, y) in [(0, 12), (1, 12), (39, 12), (38, 12), (12, 0), (12, 1)] {
            assert_eq!(ring_coverage(w, h, 1, 2, x, y), 255, "{x},{y}");
        }
        assert_eq!(ring_coverage(w, h, 1, 2, 2, 12), 0);
        assert_eq!(ring_coverage(w, h, 1, 2, 12, 2), 0);
    }

    #[test]
    fn corner_arc_has_an_outside_pixel_and_a_partial_pixel() {
        let (w, h, r) = (120_u32, 80_u32, 12_u32);
        assert_eq!(
            ring_coverage(w, h, r, 1, 0, 0),
            0,
            "corner is outside the arc"
        );
        let partial: Vec<u8> = (0..r)
            .flat_map(|y| (0..r).map(move |x| (x, y)))
            .map(|(x, y)| ring_coverage(w, h, r, 1, x, y))
            .filter(|coverage| *coverage > 0 && *coverage < 255)
            .collect();
        assert!(
            partial.len() > 3,
            "the arc must be antialiased, got {} partial pixels",
            partial.len()
        );
    }

    #[test]
    fn alpha_zero_renders_nothing() {
        let (w, h, r) = (120_u32, 80_u32, 12_u32);
        assert!(
            outline_rgba(w, h, r, 1, 0x00ff_ffff, 0)
                .iter()
                .all(|byte| *byte == 0)
        );
        assert_eq!(outline_strips(w, h, r, 1, 0x00ff_ffff, 0).len(), 0);
    }

    #[test]
    fn radius_and_thickness_are_clamped_on_tiny_rects() {
        for (w, h) in [(1_u32, 1_u32), (2, 7), (3, 3), (9, 4)] {
            for radius in [0_u32, 1, 2, 50, u32::MAX] {
                for thickness in [0_u32, 1, 2, 50, u32::MAX] {
                    let clamped = radius.min(w.min(h) / 2);
                    let band = thickness.min(w.min(h) / 2);
                    for y in 0..h {
                        for x in 0..w {
                            assert_eq!(
                                ring_coverage(w, h, radius, thickness, x, y),
                                ring_coverage(w, h, clamped, band, x, y),
                                "{w}x{h} r{radius} t{thickness} at {x},{y}"
                            );
                        }
                    }
                    assert_eq!(
                        outline_rgba(w, h, radius, thickness, 0x00ff_ffff, 255).len(),
                        (w * h * 4) as usize
                    );
                }
            }
        }
    }

    #[test]
    fn no_pixel_outside_the_image_is_addressed() {
        for (w, h, r) in [
            (1_u32, 9_u32, 3_u32),
            (9, 1, 3),
            (5, 5, 5),
            (80, 3, 2),
            (3, 80, 2),
        ] {
            for (x, y, sw, sh, rgba) in outline_strips(w, h, r, 2, 0x00ff_ffff, 255) {
                assert!(sw > 0 && sh > 0);
                assert!(
                    x + sw <= w && y + sh <= h,
                    "{w}x{h} strip at {x},{y} {sw}x{sh}"
                );
                assert_eq!(rgba.len(), (sw * sh * 4) as usize);
            }
            assert_eq!(
                reconstruct(w, h, r, 2, 0x00ff_ffff, 255),
                outline_rgba(w, h, r, 2, 0x00ff_ffff, 255)
            );
        }
    }

    /// Step 1 parity: the distance-field form must equal the supersampled raster pixel for pixel.
    #[test]
    fn sdf_coverage_matches_the_supersampled_raster() {
        for (w, h, r) in [
            (120_u32, 80_u32, 12_u32),
            (200, 200, 6),
            (64, 40, 3),
            (40, 64, 16),
            (31, 31, 9),
            (80, 24, 1),
        ] {
            for thickness in [1_u32, 2, 4, u32::MAX] {
                for y in 0..h {
                    for x in 0..w {
                        assert_eq!(
                            ring_coverage_sdf(w, h, r, thickness, x, y),
                            ring_coverage(w, h, r, thickness, x, y),
                            "{w}x{h} r{r} t{thickness} at {x},{y}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod ring_overlay_tests {
    use super::*;

    /// Every ring shape the layout must handle: a border, the snap radius, a band thicker than the
    /// arc (where naive edge splits overlap), and a large radius; each at two alphas.
    fn styles() -> Vec<RingOverlay> {
        let mut out = Vec::new();
        for (radius, thickness) in [(0, 1), (1, 2), (2, 2), (8, 2), (3, 5), (16, 9)] {
            for alpha in [127_u8, 255] {
                out.push(RingOverlay::new(radius, thickness, 0x0011_2233, alpha));
            }
        }
        out
    }

    /// Writes `pixel(x, y)` into the `(x0, y0, pw, ph)` rect of a `stride`-px wide RGBA frame.
    fn paint(
        frame: &mut [u8],
        stride: u32,
        (x0, y0, pw, ph): (u32, u32, u32, u32),
        pixel: impl Fn(u32, u32) -> [u8; 4],
    ) {
        for y in 0..ph {
            for x in 0..pw {
                let at = (((y0 + y) * stride + x0 + x) * 4) as usize;
                frame[at..at + 4].copy_from_slice(&pixel(x, y));
            }
        }
    }

    /// The frame the compositor draws for a tiled layout: four corner tiles, then four solid edges.
    fn compose(ring: &RingOverlay, w: u32, h: u32) -> Vec<u8> {
        let layout = ring.layout(w, h).expect("the size fits the tiles");
        let side = layout.tile;
        let mut frame = vec![0_u8; (w * h * 4) as usize];
        for (corner, &at) in RingCorner::ALL.into_iter().zip(&layout.corners) {
            let tile = ring.corner_rgba(corner);
            paint(&mut frame, w, (at.0, at.1, side, side), |x, y| {
                let i = ((y * side + x) * 4) as usize;
                [tile[i], tile[i + 1], tile[i + 2], tile[i + 3]]
            });
        }
        let edge = ring.edge_rgba();
        for &(x, y, ew, eh) in &layout.edges {
            if ew > 0 && eh > 0 {
                paint(&mut frame, w, (x, y, ew, eh), |_, _| edge);
            }
        }
        frame
    }

    /// The non-empty pieces of a layout: the four tiles, then the non-empty edges.
    fn pieces(ring: &RingOverlay, w: u32, h: u32) -> Vec<(u32, u32, u32, u32)> {
        let layout = ring.layout(w, h).expect("the size fits the tiles");
        let side = layout.tile;
        let mut out: Vec<_> = layout
            .corners
            .iter()
            .map(|&(x, y)| (x, y, side, side))
            .collect();
        out.extend(
            layout
                .edges
                .into_iter()
                .filter(|&(_, _, ew, eh)| ew > 0 && eh > 0),
        );
        out
    }

    fn overlaps(a: (u32, u32, u32, u32), b: (u32, u32, u32, u32)) -> bool {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    }

    #[test]
    fn tiled_layout_matches_outline_strips_pixel_for_pixel() {
        for ring in styles() {
            for (w, h) in [(20, 20), (21, 23), (33, 41), (40, 30), (64, 24), (90, 200)] {
                if !ring.fits(w, h) {
                    continue;
                }
                let reference =
                    outline_rgba(w, h, ring.radius, ring.thickness, ring.rgb, ring.alpha);
                assert!(
                    compose(&ring, w, h) == reference,
                    "{w}x{h} r{} t{} alpha {}",
                    ring.radius,
                    ring.thickness,
                    ring.alpha
                );
            }
        }
    }

    #[test]
    fn corner_tiles_are_identical_at_every_size_that_fits() {
        for ring in styles() {
            let side = ring.tile() as usize;
            for (w, h) in [
                (2 * side, 2 * side),
                (2 * side + 1, 60),
                (150, 2 * side),
                (400, 300),
            ] {
                if !ring.fits(w as u32, h as u32) {
                    continue;
                }
                let frame = outline_rgba(
                    w as u32,
                    h as u32,
                    ring.radius,
                    ring.thickness,
                    ring.rgb,
                    ring.alpha,
                );
                let crop = |x0: usize, y0: usize| -> Vec<u8> {
                    let mut out = Vec::with_capacity(side * side * 4);
                    for y in 0..side {
                        let at = ((y0 + y) * w + x0) * 4;
                        out.extend_from_slice(&frame[at..at + side * 4]);
                    }
                    out
                };
                for corner in RingCorner::ALL {
                    let (x0, y0) = match corner {
                        RingCorner::TopLeft => (0, 0),
                        RingCorner::TopRight => (w - side, 0),
                        RingCorner::BottomLeft => (0, h - side),
                        RingCorner::BottomRight => (w - side, h - side),
                    };
                    assert!(
                        crop(x0, y0) == ring.corner_rgba(corner),
                        "{corner:?} of {w}x{h} r{} t{}",
                        ring.radius,
                        ring.thickness
                    );
                }
            }
        }
    }

    #[test]
    fn pieces_never_overlap_and_never_reach_the_interior() {
        for ring in styles() {
            for (w, h) in [(40, 30), (60, 20), (1000, 800)] {
                if !ring.fits(w, h) {
                    continue;
                }
                let all = pieces(&ring, w, h);
                for (i, a) in all.iter().enumerate() {
                    for b in &all[i + 1..] {
                        assert!(!overlaps(*a, *b), "{a:?} overlaps {b:?} at {w}x{h}");
                    }
                }
                let side = ring.tile();
                let interior = (side, side, w - 2 * side, h - 2 * side);
                for piece in &all {
                    assert!(
                        !overlaps(*piece, interior),
                        "{piece:?} reaches the interior at {w}x{h}"
                    );
                }
            }
        }
    }

    #[test]
    fn large_ring_covers_a_small_share_of_its_rect() {
        let ring = RingOverlay::new(8, 2, 0x00ff_ffff, 255);
        let (w, h) = (1000_u32, 800_u32);
        let area: u64 = pieces(&ring, w, h)
            .iter()
            .map(|&(_, _, pw, ph)| u64::from(pw) * u64::from(ph))
            .sum();
        assert!(
            area * 100 < u64::from(w) * u64::from(h) * 2,
            "covered area {area} must be under 2%"
        );
    }

    #[test]
    fn rectangles_below_two_tiles_take_the_exact_path() {
        let ring = RingOverlay::new(8, 2, 0x00ff_ffff, 255);
        assert!(ring.fits(20, 20), "two tiles of 10 exactly fit");
        assert!(!ring.fits(19, 40));
        assert!(!ring.fits(40, 19));
        assert!(ring.layout(12, 12).is_none());
        assert!(
            !RingOverlay::new(8, 0, 0x00ff_ffff, 255).fits(100, 100),
            "no thickness"
        );
        assert!(
            !RingOverlay::new(8, 2, 0x00ff_ffff, 0).fits(100, 100),
            "no alpha"
        );
        let huge = RingOverlay::new(8, u32::MAX, 0x00ff_ffff, 255);
        assert!(!huge.fits(u32::MAX, u32::MAX));
        assert_eq!(huge.corner_rgba(RingCorner::TopLeft).len(), 0);
        assert!(
            !ring.strips(12, 12).is_empty(),
            "the exact path still draws it"
        );
    }

    #[test]
    fn radius_zero_and_one_are_one_style() {
        assert_eq!(
            RingOverlay::new(1, 2, 0x00ff_ffff, 255),
            RingOverlay::new(0, 2, 0x00ff_ffff, 255)
        );
    }

    #[test]
    fn edge_colour_is_the_outline_alpha_at_full_coverage() {
        assert_eq!(
            RingOverlay::new(8, 2, 0x0011_2233, 127).edge_rgba(),
            [0x11, 0x22, 0x33, 127]
        );
        assert_eq!(
            RingOverlay::new(8, 2, 0x0011_2233, 255).edge_rgba(),
            [0x11, 0x22, 0x33, 255]
        );
    }
}
