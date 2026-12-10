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

/// Whether a point is inside the rounded rectangle `w` x `h` with corner `radius`.
fn inside_rounded(px: f32, py: f32, w: f32, h: f32, radius: f32) -> bool {
    if px < 0.0 || py < 0.0 || px >= w || py >= h {
        return false;
    }
    if radius <= 0.0 {
        return true;
    }
    let dx = px - px.clamp(radius, w - radius);
    let dy = py - py.clamp(radius, h - radius);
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
        let border =
            x < thickness || y < thickness || x + thickness >= width || y + thickness >= height;
        return if border { 255 } else { 0 };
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
    let dx = px - px.clamp(radius, w - radius);
    let dy = py - py.clamp(radius, h - radius);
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
        let border =
            x < thickness || y < thickness || x + thickness >= width || y + thickness >= height;
        return if border { 255 } else { 0 };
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

/// The same ring pixels as [`outline_strips`], split into the fewest pieces that cover it: four
/// straight edges of `thickness` between the corners and four `radius` x `radius` corner tiles.
/// Their total area is the ring's own footprint, about `2 * thickness * (w + h)` plus the corners,
/// so a marquee repaints and damages only its outline, never the interior. Pixels match
/// `outline_strips` exactly; only the covered rectangles differ.
#[must_use]
pub fn ring_pieces(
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
    let t = thickness.min(half);
    let c = if radius <= 1 { 0 } else { radius.min(half) };
    let rects: Vec<(u32, u32, u32, u32)> = if c == 0 {
        vec![
            (0, 0, width, t),
            (0, height - t, width, t),
            (0, t, t, height - 2 * t),
            (width - t, t, t, height - 2 * t),
        ]
    } else {
        vec![
            (c, 0, width - 2 * c, t),
            (c, height - t, width - 2 * c, t),
            (0, c, t, height - 2 * c),
            (width - t, c, t, height - 2 * c),
            (0, 0, c, c),
            (width - c, 0, c, c),
            (0, height - c, c, c),
            (width - c, height - c, c, c),
        ]
    };
    rects
        .into_iter()
        .filter(|&(_, _, w, h)| w > 0 && h > 0)
        .map(|(x, y, w, h)| {
            let rgba = strip_rgba(width, height, radius, thickness, rgb, alpha, (x, y, w, h));
            (x, y, w, h, rgba)
        })
        .collect()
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
    let mut strips = Vec::new();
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
    for y in 0..h {
        for x in 0..w {
            let coverage = ring_coverage(width, height, radius, thickness, x0 + x, y0 + y);
            if coverage == 0 {
                continue;
            }
            let at = ((y as usize * w as usize) + x as usize) * 4;
            out[at..at + 4].copy_from_slice(&[
                (rgb >> 16) as u8,
                (rgb >> 8) as u8,
                rgb as u8,
                ring_alpha(alpha, coverage),
            ]);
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
        assert!(outline_strips(w, h, r, 0, 0x00ff_ffff, 255).is_empty());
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
        assert!(outline_strips(w, h, r, 1, 0x00ff_ffff, 0).is_empty());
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
mod ring_piece_tests {
    use super::*;

    /// Composites pieces into a full frame so two decompositions can be compared pixel by pixel.
    fn raster(pieces: &[OutlineStrip], w: u32, h: u32) -> Vec<u8> {
        let mut frame = vec![0_u8; (w * h * 4) as usize];
        for (x, y, pw, ph, rgba) in pieces {
            for py in 0..*ph {
                for px in 0..*pw {
                    let src = (py * pw + px) as usize * 4;
                    let dst = ((y + py) * w + x + px) as usize * 4;
                    frame[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
                }
            }
        }
        frame
    }

    #[test]
    fn ring_pieces_match_outline_strips_pixel_for_pixel() {
        for &(w, h, r, t) in &[
            (40, 30, 8, 2),
            (1000, 800, 8, 2),
            (9, 7, 8, 2),
            (60, 20, 1, 2),
        ] {
            let tight = raster(&ring_pieces(w, h, r, t, 0x00ff_ffff, 255), w, h);
            let wide = raster(&outline_strips(w, h, r, t, 0x00ff_ffff, 255), w, h);
            assert_eq!(tight, wide, "{w}x{h} r={r} t={t}");
        }
    }

    #[test]
    fn ring_pieces_cover_only_the_outline() {
        let (w, h) = (1000_u32, 800_u32);
        let pieces = ring_pieces(w, h, 8, 2, 0x00ff_ffff, 255);
        let area: u64 = pieces
            .iter()
            .map(|(_, _, pw, ph, _)| u64::from(*pw) * u64::from(*ph))
            .sum();
        assert!(
            area * 100 < u64::from(w) * u64::from(h) * 2,
            "covered area {area} must be under 2%"
        );
        // Nothing reaches the interior: every piece lies in the outer 2px band or an 8px corner.
        for (x, y, pw, ph, _) in &pieces {
            let inside_x = *x >= 8 && x + pw <= w - 8;
            let inside_y = *y >= 8 && y + ph <= h - 8;
            assert!(
                !(inside_x && inside_y),
                "piece {x},{y} {pw}x{ph} reaches the interior"
            );
        }
    }
}
