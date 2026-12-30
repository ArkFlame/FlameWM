//! Dependency-free software rasterizer for `PixelOp` batches.
//!
//! `flamewm-render-x11` paints through `XRender` and Xft, so a session that is not on X11 had no
//! way to turn a `PaintCommand` list into pixels. This backend runs the same normalized ops on
//! a plain RGBA8 frame, which is exactly what a Wayland shared-memory buffer holds.

use crate::pixels::{
    PixelBackend, PixelOp, RoundedRect, apply_ops_copied, apply_ops_in_place, paints_in_place,
};
use std::collections::HashMap;

const EDGE_SAMPLES: usize = 4;
const MAX_CACHED_EDGES: usize = 4096;

/// Largest frame scratch retained between paints; a bigger frame is released instead, so a
/// one-off huge surface cannot pin its bytes for the life of the process.
const FRAME_SCRATCH_RETAIN_BYTES: usize = 16 * 1024 * 1024;

/// Whole-frame RGBA8 software painting with a retained blur scratch buffer.
#[derive(Default)]
pub struct SoftPixels {
    scratch: flamewm_image_core::blur::BlurScratch,
    /// Retained frame copy for the ops that cannot run in place (blur, backdrop, clipped fill).
    /// Reused across frames so a changing document never reallocates a full frame per paint.
    frame: Vec<u8>,
    /// Retained clip-sized buffer for the clipped fill and backdrop helpers, reused the same way.
    region: Vec<u8>,
    /// Opt-in for small controls that need smooth rounded edges.
    antialias: bool,
    /// Device-space corner boundaries, keyed by radius and row from the corner.
    edges: HashMap<(u32, u32), [f64; EDGE_SAMPLES]>,
}

impl SoftPixels {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables subpixel coverage for rounded fills and strokes. The default retains the
    /// faster whole-pixel rasterization used by existing callers.
    #[must_use]
    pub fn antialiased() -> Self {
        Self {
            antialias: true,
            ..Self::default()
        }
    }

    /// Paints `ops` onto `pixels` in order.
    ///
    /// # Errors
    /// Returns `Err` when the frame length disagrees with its size, or when an op fails.
    pub fn paint(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        ops: &[PixelOp<'_>],
    ) -> Result<(), String> {
        if pixels.len() != width as usize * height as usize * 4 {
            return Err("pixel buffer does not match its size".to_owned());
        }
        self.paint_batch(pixels, width, height, ops)
    }
}

impl PixelBackend for SoftPixels {
    fn blur_rgba(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        radius: f32,
    ) -> Result<(), String> {
        flamewm_image_core::blur::gaussian_blur_rgba_with(
            &mut self.scratch,
            pixels,
            width,
            height,
            radius,
        )
        .map_err(|error| format!("{error:?}"))
    }

    fn fill_rounded_rect(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        outer: RoundedRect,
        hole: Option<RoundedRect>,
        color: [u8; 4],
    ) -> Result<(), String> {
        if self.antialias && (outer.radius > 0 || hole.is_some_and(|r| r.radius > 0)) {
            return fill_rounded_rect_aa(
                pixels,
                width,
                height,
                outer,
                hole,
                color,
                &mut self.edges,
            );
        }
        fill_rounded_rect_cpu(pixels, width, height, outer, hole, color)
    }

    fn paint_batch(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        ops: &[PixelOp<'_>],
    ) -> Result<(), String> {
        if paints_in_place(pixels.len(), width, height, ops) {
            return apply_ops_in_place(self, pixels, width, height, ops);
        }
        let mut frame = std::mem::take(&mut self.frame);
        let mut region = std::mem::take(&mut self.region);
        let result = apply_ops_copied(self, pixels, &mut frame, &mut region, width, height, ops);
        if frame.capacity() <= FRAME_SCRATCH_RETAIN_BYTES {
            frame.clear();
            self.frame = frame;
        }
        if region.capacity() <= FRAME_SCRATCH_RETAIN_BYTES {
            region.clear();
            self.region = region;
        }
        result
    }
}

/// Horizontal inset of `rect`'s rounded outline on one row: the corner curve, or 0 away
/// from the corners. Same curve the X11 painter uses, so both agree pixel for pixel.
fn row_inset(width: u32, height: u32, radius: u32, row: u32) -> u32 {
    if radius == 0 || width == 0 || height == 0 {
        return 0;
    }
    let corner_row = row.min(height.saturating_sub(1).saturating_sub(row));
    if corner_row >= radius {
        return 0;
    }
    if radius == 1 {
        // A radius-1 corner is one pixel: notch it (1px inset on the outermost row) so the
        // 3px/4px taskbar indicator reads as rounded instead of square. Boxes under 3px on
        // either axis have no room for a notch that leaves a row behind, so they stay square.
        return u32::from(width >= 3 && height >= 3);
    }
    let r = f64::from(radius);
    let dy = r - (f64::from(corner_row) + 0.5);
    let dx = (r * r - dy * dy).max(0.0).sqrt();
    (r - dx).floor().clamp(0.0, r) as u32
}

/// Device x range `[start, end)` of `rect`'s rounded outline on device row `y`.
#[must_use]
pub fn hole_row_span(rect: RoundedRect, y: i32) -> Option<(i32, i32)> {
    // i64 difference: `y - rect.y` can overflow i32 for extreme origins.
    let row = u32::try_from(i64::from(y) - i64::from(rect.y))
        .ok()
        .filter(|row| *row < rect.height)?;
    let inset = i64::from(row_inset(rect.width, rect.height, rect.radius, row));
    // i64 edges: `rect.width as i32` wraps for widths past i32::MAX.
    let start = (i64::from(rect.x) + inset).clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    let end = (i64::from(rect.x) + i64::from(rect.width) - inset)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    let start = start as i32;
    Some((start, (end as i32).max(start)))
}

/// Per-channel lookup tables for [`blend_span`]: entry `d` is the same f32 expression the
/// per-pixel rule evaluates for destination value `d`, so the table path is bit-identical.
fn blend_luts(color: [u8; 4], alpha: f32) -> [[u8; 256]; 4] {
    let inverse = 1.0 - alpha;
    let [cr, cg, cb, ca] = color.map(f32::from);
    let mut luts = [[0u8; 256]; 4];
    for d in 0..256 {
        let v = d as f32;
        luts[0][d] = (cr * alpha + v * inverse).round() as u8;
        luts[1][d] = (cg * alpha + v * inverse).round() as u8;
        luts[2][d] = (cb * alpha + v * inverse).round() as u8;
        luts[3][d] = (ca + v * inverse).round() as u8;
    }
    luts
}

/// Fills at least this many pixels build the [`blend_luts`] tables; smaller translucent fills use
/// [`blend_span_direct`], which is the same arithmetic without the table setup.
const BLEND_LUT_MIN_PIXELS: usize = 1024;

/// Source-over of `color` at `alpha` (`color[3] / 255`) evaluated per pixel. Entry-for-entry the
/// same f32 expression as [`blend_luts`], so the two paths produce identical bytes.
fn blend_span_direct(span: &mut [u8], color: [u8; 4], alpha: f32) {
    let inverse = 1.0 - alpha;
    let [cr, cg, cb, ca] = color.map(f32::from);
    for pixel in span.as_chunks_mut::<4>().0.iter_mut() {
        pixel[0] = (cr * alpha + f32::from(pixel[0]) * inverse).round() as u8;
        pixel[1] = (cg * alpha + f32::from(pixel[1]) * inverse).round() as u8;
        pixel[2] = (cb * alpha + f32::from(pixel[2]) * inverse).round() as u8;
        pixel[3] = (ca + f32::from(pixel[3]) * inverse).round() as u8;
    }
}

/// Source-over of the colour the tables were built for, one lookup per channel per pixel.
fn blend_span(span: &mut [u8], luts: &[[u8; 256]; 4]) {
    for pixel in span.as_chunks_mut::<4>().0 {
        for (channel, lut) in pixel.iter_mut().zip(luts) {
            *channel = lut[usize::from(*channel)];
        }
    }
}

/// Source-over `color` through `outer` minus `hole`, the CPU twin of the X11 rounded fill.
///
/// # Errors
/// Returns `Err` when the frame length disagrees with its size.
pub fn fill_rounded_rect_cpu(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    outer: RoundedRect,
    hole: Option<RoundedRect>,
    color: [u8; 4],
) -> Result<(), String> {
    if pixels.len() != width as usize * height as usize * 4 {
        return Err("pixel buffer does not match its size".to_owned());
    }
    if color[3] == 0 {
        // Source-over with zero alpha leaves every pixel of the fill untouched.
        return Ok(());
    }
    let outer = outer.normalized();
    let hole = hole.map(RoundedRect::normalized);
    // Rows outside the frame can neither be seen nor written: visit only the intersection, so a
    // fill mostly off-screen costs its visible rows instead of all of them.
    let row_start = u32::try_from((-i64::from(outer.y)).max(0))
        .unwrap_or(u32::MAX)
        .min(outer.height);
    let row_end = u32::try_from((i64::from(height) - i64::from(outer.y)).max(0))
        .unwrap_or(u32::MAX)
        .min(outer.height);
    // A fully opaque fill writes the colour directly; a translucent one blends. The 4x256 lookup
    // tables cost about 1k float rounds to build, so a small fill evaluates the same expression
    // per pixel instead. Both paths are bit-identical (see the tests).
    let translucent = color[3] != 255;
    let covered = (row_end.saturating_sub(row_start) as usize) * outer.width as usize;
    let alpha = f32::from(color[3]) / 255.0;
    let luts = (translucent && covered >= BLEND_LUT_MIN_PIXELS).then(|| blend_luts(color, alpha));
    let frame_width = i64::from(width);
    for row in row_start..row_end {
        let y = outer.y + row as i32;
        let inset = i64::from(row_inset(outer.width, outer.height, outer.radius, row));
        // i64 edges: extreme origins cannot overflow the i32 arithmetic, and both ends are
        // clamped into the frame before they index the row.
        let start = (i64::from(outer.x) + inset).clamp(0, frame_width);
        let end = (i64::from(outer.x) + i64::from(outer.width) - inset).clamp(0, frame_width);
        let (hole_start, hole_end) = hole
            .and_then(|hole| hole_row_span(hole, y))
            .map_or((end, end), |(first, last)| {
                (i64::from(first), i64::from(last))
            });
        let row_base = y as usize * width as usize * 4;
        for (from, to) in [(start, hole_start.min(end)), (hole_end.max(start), end)] {
            if from < to {
                let span = &mut pixels[row_base + from as usize * 4..row_base + to as usize * 4];
                match (&luts, translucent) {
                    (Some(luts), _) => blend_span(span, luts),
                    (None, true) => blend_span_direct(span, color, alpha),
                    (None, false) => fill_span_solid(span, color),
                }
            }
        }
    }
    Ok(())
}

/// Writes an opaque `color` over every pixel of `span`, the alpha-255 case of [`blend_span`].
fn fill_span_solid(span: &mut [u8], color: [u8; 4]) {
    let solid = [color[0], color[1], color[2], 255];
    span.as_chunks_mut::<4>().0.fill(solid);
}

/// Horizontal intervals at subscanline centres. The cached inset depends only on
/// the device radius and the distance from the nearest vertical edge.
fn aa_intervals(
    rect: RoundedRect,
    y: i64,
    edges: &mut HashMap<(u32, u32), [f64; EDGE_SAMPLES]>,
) -> Option<[(f64, f64); EDGE_SAMPLES]> {
    let row = u32::try_from(y - i64::from(rect.y)).ok()?;
    if row >= rect.height {
        return None;
    }
    let radius = rect.radius;
    let corner_row = row.min(rect.height - 1 - row);
    let offsets = if radius == 0 || corner_row >= radius {
        [0.0; EDGE_SAMPLES]
    } else {
        if edges.len() >= MAX_CACHED_EDGES && !edges.contains_key(&(radius, corner_row)) {
            edges.clear();
        }
        let mut offsets = *edges.entry((radius, corner_row)).or_insert_with(|| {
            let r = f64::from(radius);
            std::array::from_fn(|sample| {
                let dy = r - (f64::from(corner_row) + (sample as f64 + 0.5) / EDGE_SAMPLES as f64);
                r - (r * r - dy * dy).max(0.0).sqrt()
            })
        });
        if row != corner_row {
            offsets.reverse();
        }
        offsets
    };
    let left = f64::from(rect.x);
    let right = left + f64::from(rect.width);
    Some(offsets.map(|inset| (left + inset, right - inset)))
}

/// Antialias only the boundaries of the rounded control, preserving the original
/// source-over color in its interior and the destination inside a stroke's hole.
fn fill_rounded_rect_aa(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    outer: RoundedRect,
    hole: Option<RoundedRect>,
    color: [u8; 4],
    edges: &mut HashMap<(u32, u32), [f64; EDGE_SAMPLES]>,
) -> Result<(), String> {
    if pixels.len() != width as usize * height as usize * 4 {
        return Err("pixel buffer does not match its size".to_owned());
    }
    if color[3] == 0 {
        return Ok(());
    }
    let outer = outer.normalized();
    let hole = hole.map(RoundedRect::normalized);
    let x0 = i64::from(outer.x).clamp(0, i64::from(width));
    let x1 = (i64::from(outer.x) + i64::from(outer.width)).clamp(x0, i64::from(width));
    let y0 = i64::from(outer.y).clamp(0, i64::from(height));
    let y1 = (i64::from(outer.y) + i64::from(outer.height)).clamp(y0, i64::from(height));
    // Interior spans carry the full colour alpha, so a large translucent panel blends them through
    // the same tables as the hard-edged fill (bit-identical to the per-pixel expression). A ring has
    // no large interior and does not pay the table setup.
    let covered = ((x1 - x0) as usize).saturating_mul((y1 - y0) as usize);
    let luts = (color[3] != 255 && hole.is_none() && covered >= BLEND_LUT_MIN_PIXELS)
        .then(|| blend_luts(color, f32::from(color[3]) / 255.0));
    for y in y0..y1 {
        let Some(outer_row) = aa_intervals(outer, y, edges) else {
            continue;
        };
        let hole_row = hole.and_then(|rect| aa_intervals(rect, y, edges));
        // Coverage can only change in pixels containing a sampled boundary. Split at
        // those pixels so the straight interior is blended as a single span.
        let mut cuts = [0i64; 2 + EDGE_SAMPLES * 8];
        cuts[0] = x0;
        cuts[1] = x1;
        let mut count = 2;
        for (a, b) in outer_row.iter().chain(hole_row.iter().flatten()) {
            for edge in [*a, *b] {
                cuts[count] = (edge.floor() as i64).clamp(x0, x1);
                cuts[count + 1] = (edge.ceil() as i64).clamp(x0, x1);
                count += 2;
            }
        }
        cuts[..count].sort_unstable();
        for pair in cuts[..count].windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start == end {
                continue;
            }
            let left = start as f64;
            let right = left + 1.0;
            let mut coverage = 0.0;
            for sample in 0..EDGE_SAMPLES {
                let (a, b) = outer_row[sample];
                let a = a.max(left);
                let b = b.min(right);
                let mut span = (b - a).max(0.0);
                if let Some(inner) = hole_row {
                    let (c, d) = inner[sample];
                    span -= (b.min(d) - a.max(c)).max(0.0);
                }
                coverage += span.max(0.0);
            }
            let alpha = (f64::from(color[3]) * coverage / EDGE_SAMPLES as f64).round() as u8;
            if alpha == 0 {
                continue;
            }
            let base = y as usize * width as usize * 4;
            let span = &mut pixels[base + start as usize * 4..base + end as usize * 4];
            let mut covered_color = color;
            covered_color[3] = alpha;
            if alpha == 255 {
                fill_span_solid(span, covered_color);
            } else if let Some(luts) = luts.as_ref().filter(|_| alpha == color[3]) {
                blend_span(span, luts);
            } else {
                blend_span_direct(span, covered_color, f32::from(alpha) / 255.0);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antialiased_round_controls_have_partial_symmetric_edges() {
        let rect = RoundedRect {
            x: 0,
            y: 0,
            width: 12,
            height: 12,
            radius: 6,
        };
        let mut painter = SoftPixels::antialiased();
        let mut pixels = vec![0; 12 * 12 * 4];
        painter
            .paint(
                &mut pixels,
                12,
                12,
                &[PixelOp::FillRoundedRect {
                    outer: rect,
                    hole: None,
                    color: [255, 255, 255, 255],
                }],
            )
            .expect("paint");
        let alpha = |x: usize, y: usize| pixels[(y * 12 + x) * 4 + 3];
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0 && p[3] < 255)
        );
        for y in 0..12 {
            for x in 0..12 {
                assert_eq!(alpha(x, y), alpha(11 - x, y));
                assert_eq!(alpha(x, y), alpha(x, 11 - y));
            }
        }
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(6, 6), 255);
        let cached = painter.edges.len();
        pixels.fill(0);
        painter
            .paint(
                &mut pixels,
                12,
                12,
                &[PixelOp::FillRoundedRect {
                    outer: rect,
                    hole: None,
                    color: [255, 255, 255, 255],
                }],
            )
            .expect("repaint");
        assert_eq!(painter.edges.len(), cached);
    }

    #[test]
    fn antialiased_stroke_preserves_the_hole_and_clips_to_frame() {
        let outer = RoundedRect {
            x: -1,
            y: -1,
            width: 14,
            height: 14,
            radius: 7,
        };
        let hole = RoundedRect {
            x: 0,
            y: 0,
            width: 12,
            height: 12,
            radius: 6,
        };
        let mut pixels = vec![0; 12 * 12 * 4];
        SoftPixels::antialiased()
            .paint(
                &mut pixels,
                12,
                12,
                &[PixelOp::FillRoundedRect {
                    outer,
                    hole: Some(hole),
                    color: [255, 255, 255, 255],
                }],
            )
            .expect("paint");
        assert_eq!(pixels[(6 * 12 + 6) * 4 + 3], 0);
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0 && p[3] < 255)
        );
    }

    /// The pre-table per-pixel rule, kept as the reference for the lookup-table path.
    fn blend_span_reference(span: &mut [u8], color: [u8; 4], alpha: f32) {
        let inverse = 1.0 - alpha;
        let [cr, cg, cb, ca] = color.map(f32::from);
        for pixel in span.as_chunks_mut::<4>().0.iter_mut() {
            pixel[0] = (cr * alpha + f32::from(pixel[0]) * inverse).round() as u8;
            pixel[1] = (cg * alpha + f32::from(pixel[1]) * inverse).round() as u8;
            pixel[2] = (cb * alpha + f32::from(pixel[2]) * inverse).round() as u8;
            pixel[3] = (ca + f32::from(pixel[3]) * inverse).round() as u8;
        }
    }

    #[test]
    #[ignore]
    fn lut_blend_ab() {
        let color = [200, 10, 90, 180];
        let alpha = f32::from(color[3]) / 255.0;
        let luts = blend_luts(color, alpha);
        let mut span: Vec<u8> = (0..1920 * 4).map(|i| (i * 7) as u8).collect();
        for round in 0..2 {
            for variant in ["per_pixel", "lut"] {
                let start = std::time::Instant::now();
                for _ in 0..2000 {
                    if variant == "per_pixel" {
                        blend_span_reference(std::hint::black_box(&mut span), color, alpha);
                    } else {
                        blend_span(std::hint::black_box(&mut span), &luts);
                    }
                }
                println!(
                    "KLUT round {round} {variant}: {:.3} ns/px",
                    start.elapsed().as_nanos() as f64 / (2000.0 * 1920.0)
                );
            }
        }
    }

    #[test]
    fn lut_blend_is_bit_identical_to_per_pixel_rule() {
        let mut seed = 0xdead_beef_u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for color in [
            [200, 10, 90, 255],
            [30, 200, 60, 128],
            [0, 0, 0, 1],
            [255, 255, 255, 0],
        ] {
            let alpha = f32::from(color[3]) / 255.0;
            let luts = blend_luts(color, alpha);
            let mut want: Vec<u8> = (0..256 * 4).map(|i| i as u8).collect();
            let mut got = want.clone();
            blend_span_reference(&mut want, color, alpha);
            blend_span(&mut got, &luts);
            assert_eq!(got, want, "colour {color:?}");
            for _ in 0..200 {
                let mut a: Vec<u8> = (0..64 * 4).map(|_| rnd() as u8).collect();
                let mut b = a.clone();
                blend_span_reference(&mut a, color, alpha);
                blend_span(&mut b, &luts);
                assert_eq!(a, b, "colour {color:?}");
            }
        }
    }

    #[test]
    fn small_and_large_translucent_fills_match_the_lut_reference() {
        // 40x20 = 800 px takes the direct path; 64x32 = 2048 px takes the tables. Both must equal
        // a straight LUT blend over the same rectangle, byte for byte.
        for (rect_w, rect_h) in [(40u32, 20u32), (64, 32)] {
            let (width, height) = (96u32, 48u32);
            let color = [200, 10, 90, 180];
            let alpha = f32::from(color[3]) / 255.0;
            let start: Vec<u8> = (0..width as usize * height as usize * 4)
                .map(|i| (i * 13 % 251) as u8)
                .collect();
            let mut got = start.clone();
            fill_rounded_rect_cpu(
                &mut got,
                width,
                height,
                RoundedRect {
                    x: 3,
                    y: 5,
                    width: rect_w,
                    height: rect_h,
                    radius: 0,
                },
                None,
                color,
            )
            .expect("fill");
            let mut want = start;
            let luts = blend_luts(color, alpha);
            for row in 5..5 + rect_h as usize {
                let base = row * width as usize * 4;
                blend_span(
                    &mut want[base + 3 * 4..base + (3 + rect_w as usize) * 4],
                    &luts,
                );
            }
            assert_eq!(got, want, "rect {rect_w}x{rect_h}");
        }
    }

    fn frame(width: u32, height: u32) -> Vec<u8> {
        vec![0u8; width as usize * height as usize * 4]
    }

    fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let index = (y as usize * width as usize + x as usize) * 4;
        [
            pixels[index],
            pixels[index + 1],
            pixels[index + 2],
            pixels[index + 3],
        ]
    }

    #[test]
    fn fills_a_rect_opaque() {
        let (width, height) = (4, 4);
        let mut pixels = frame(width, height);
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                    radius: 0,
                },
                hole: None,
                color: [255, 0, 0, 255],
            }],
        )
        .expect("paint");
        assert_eq!(pixel(&pixels, width, 1, 1), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, width, 0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn a_stroke_leaves_the_hole_untouched() {
        let (width, height) = (4, 4);
        let mut pixels = frame(width, height);
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                    radius: 0,
                },
                hole: Some(RoundedRect {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                    radius: 0,
                }),
                color: [0, 255, 0, 255],
            }],
        )
        .expect("paint");
        assert_eq!(pixel(&pixels, width, 0, 0), [0, 255, 0, 255]);
        assert_eq!(pixel(&pixels, width, 1, 1), [0, 0, 0, 0], "hole kept");
    }

    #[test]
    fn a_corner_radius_leaves_the_corner_empty() {
        let (width, height) = (8, 8);
        let mut pixels = frame(width, height);
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 8,
                    height: 8,
                    radius: 4,
                },
                hole: None,
                color: [255, 255, 255, 255],
            }],
        )
        .expect("paint");
        assert_eq!(pixel(&pixels, width, 0, 0), [0, 0, 0, 0], "corner clipped");
        assert_eq!(pixel(&pixels, width, 4, 4), [255, 255, 255, 255]);
    }

    #[test]
    fn a_radius_one_box_notches_only_its_outer_corner_pixels() {
        let (width, height) = (8, 3);
        let mut pixels = frame(width, height);
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 8,
                    height: 3,
                    radius: 1,
                },
                hole: None,
                color: [255, 255, 255, 255],
            }],
        )
        .expect("paint");
        assert_eq!(pixel(&pixels, width, 0, 0), [0, 0, 0, 0], "top-left notch");
        assert_eq!(pixel(&pixels, width, 7, 0), [0, 0, 0, 0], "top-right notch");
        assert_eq!(
            pixel(&pixels, width, 0, 2),
            [0, 0, 0, 0],
            "bottom-left notch"
        );
        assert_eq!(
            pixel(&pixels, width, 7, 2),
            [0, 0, 0, 0],
            "bottom-right notch"
        );
        assert_eq!(pixel(&pixels, width, 1, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&pixels, width, 0, 1), [255, 255, 255, 255]);
        assert_eq!(pixel(&pixels, width, 6, 2), [255, 255, 255, 255]);
    }

    #[test]
    fn a_radius_one_box_under_three_pixels_is_never_notched_to_nothing() {
        // 1px: no notch. 2px: no notch (never a whole row lost). Width 2 with height 3: no notch.
        assert_eq!(row_inset(1, 1, 1, 0), 0, "1px tall and wide");
        assert_eq!(row_inset(8, 1, 1, 0), 0, "1px tall");
        assert_eq!(row_inset(8, 2, 1, 0), 0, "2px tall, top row");
        assert_eq!(row_inset(8, 2, 1, 1), 0, "2px tall, bottom row");
        assert_eq!(row_inset(2, 3, 1, 0), 0, "2px wide");
        // 3px: outer rows get the corner notch, the middle row stays full.
        assert_eq!(row_inset(8, 3, 1, 0), 1);
        assert_eq!(row_inset(8, 3, 1, 1), 0);
        assert_eq!(row_inset(8, 3, 1, 2), 1);
        // Hole and fill spans on a 1px box keep the full row; a 2px-wide box keeps its row.
        assert_eq!(
            hole_row_span(
                RoundedRect {
                    x: 4,
                    y: 0,
                    width: 1,
                    height: 1,
                    radius: 1
                },
                0
            ),
            Some((4, 5))
        );
    }

    #[test]
    fn a_huge_hole_span_does_not_overflow_i32() {
        // width past i32::MAX used to wrap through `as i32`; the span must stay ordered.
        let rect = RoundedRect {
            x: i32::MAX - 10,
            y: 0,
            width: u32::MAX,
            height: 4,
            radius: 0,
        };
        let (start, end) = hole_row_span(rect, 1).expect("row inside rect");
        assert_eq!(start, i32::MAX - 10);
        assert!(end >= start);
    }

    #[test]
    fn a_fill_with_extreme_origin_and_size_clips_to_the_frame() {
        let (width, height) = (4u32, 2u32);
        let mut pixels = frame(width, height);
        fill_rounded_rect_cpu(
            &mut pixels,
            width,
            height,
            RoundedRect {
                x: i32::MIN,
                y: i32::MAX - 1,
                width: u32::MAX,
                height: u32::MAX,
                radius: u32::MAX,
            },
            Some(RoundedRect {
                x: i32::MAX - 3,
                y: i32::MIN,
                width: u32::MAX,
                height: u32::MAX,
                radius: 0,
            }),
            [255, 255, 255, 255],
        )
        .expect("fill");
        assert!(
            pixels.iter().all(|byte| *byte == 0),
            "off-frame fill writes nothing"
        );
    }

    #[test]
    fn a_radius_zero_box_keeps_its_corner_pixels() {
        let (width, height) = (8, 3);
        let mut pixels = frame(width, height);
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 8,
                    height: 3,
                    radius: 0,
                },
                hole: None,
                color: [255, 255, 255, 255],
            }],
        )
        .expect("paint");
        assert_eq!(pixel(&pixels, width, 0, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&pixels, width, 7, 2), [255, 255, 255, 255]);
    }

    #[test]
    fn blends_a_mask_through_its_coverage() {
        let (width, height) = (2, 1);
        let mut pixels = frame(width, height);
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::BlendMask {
                x: 0,
                y: 0,
                width: 2,
                height: 1,
                mask: &[0, 255],
                color: [0, 0, 255, 255],
            }],
        )
        .expect("paint");
        // Zero coverage composites nothing; full coverage copies the colour.
        assert_eq!(pixel(&pixels, width, 0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&pixels, width, 1, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn a_translucent_fill_composites_over_what_is_below() {
        let (width, height) = (1, 1);
        let mut pixels = vec![0u8, 0, 0, 255];
        let mut soft = SoftPixels::new();
        soft.paint(
            &mut pixels,
            width,
            height,
            &[PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                    radius: 0,
                },
                hole: None,
                color: [255, 255, 255, 128],
            }],
        )
        .expect("paint");
        let got = pixel(&pixels, width, 0, 0);
        assert!(
            got[0] > 120 && got[0] < 135,
            "half white over black: {got:?}"
        );
    }

    #[test]
    fn rejects_a_frame_that_disagrees_with_its_size() {
        let mut pixels = frame(2, 2);
        let mut soft = SoftPixels::new();
        let error = soft
            .paint(&mut pixels, 3, 2, &[])
            .expect_err("size mismatch must fail");
        assert!(error.contains("does not match"), "{error}");
    }

    /// A light translucent fill (the Dock material, alpha 46) over an opaque mid-grey backdrop must lighten it.
    /// Expected: 255 * 46/255 + 128 * (1 - 46/255) = 151 per colour channel, alpha stays 255.
    #[test]
    fn light_translucent_fill_over_mid_grey_lightens_not_blackens() {
        let (width, height) = (4u32, 4u32);
        let mut pixels: Vec<u8> = (0..width * height)
            .flat_map(|_| [128u8, 128, 128, 255])
            .collect();
        let rect = RoundedRect {
            x: 0,
            y: 0,
            width,
            height,
            radius: 0,
        };
        fill_rounded_rect_cpu(
            &mut pixels,
            width,
            height,
            rect,
            None,
            [255, 255, 255, 0x2e],
        )
        .expect("fill");
        for px in pixels.as_chunks::<4>().0.iter() {
            assert_eq!(*px, [151, 151, 151, 255], "light fill must lighten grey");
        }
    }
}

#[cfg(test)]
mod bench_soft;

#[cfg(test)]
mod solid_span_tests {
    use super::fill_span_solid;

    #[test]
    fn solid_span_is_opaque_and_leaves_the_partial_tail() {
        let mut span = [9u8; 15];
        fill_span_solid(&mut span[1..], [1, 2, 3, 4]);
        assert_eq!(span, [9, 1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255, 9, 9]);
    }
}
