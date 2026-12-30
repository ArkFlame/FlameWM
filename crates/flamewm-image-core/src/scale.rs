//! Deterministic RGBA8 scaling: nearest-neighbor, bilinear, and box-area.

use crate::RgbaImage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScaleFilter {
    Nearest,
    Bilinear,
    /// Box-average (area coverage) filter. Preferred for downscaling: each
    /// output pixel is the coverage-weighted mean of the source pixels it spans.
    Area,
}

/// `Bilinear` requests that shrink by more than this factor (on either axis)
/// are promoted to `Area` so downscaled art does not alias.
const AREA_DOWNSCALE_THRESHOLD_NUM: u64 = 3;
const AREA_DOWNSCALE_THRESHOLD_DEN: u64 = 2;

/// Scales to an exact target size. Returns `None` on size overflow.
/// Bilinear operates per-channel including alpha (straight alpha); border
/// samples clamp to the edge.
#[must_use]
pub fn scale_rgba(
    source: &RgbaImage,
    width: u32,
    height: u32,
    filter: ScaleFilter,
) -> Option<RgbaImage> {
    if width == 0 || height == 0 || source.width == 0 || source.height == 0 {
        return None;
    }
    // Same decode budget as `check_size_limits`: a caller-chosen target cannot allocate past it.
    if u64::from(width) * u64::from(height) > crate::MAX_DECODE_PIXELS {
        return None;
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut pixels = vec![0u8; pixel_count];
    let shrinks = u64::from(source.width) * AREA_DOWNSCALE_THRESHOLD_DEN
        > u64::from(width) * AREA_DOWNSCALE_THRESHOLD_NUM
        || u64::from(source.height) * AREA_DOWNSCALE_THRESHOLD_DEN
            > u64::from(height) * AREA_DOWNSCALE_THRESHOLD_NUM;
    let filter = match filter {
        ScaleFilter::Bilinear if shrinks => ScaleFilter::Area,
        other => other,
    };
    match filter {
        ScaleFilter::Nearest => scale_nearest(source, width, height, &mut pixels),
        ScaleFilter::Bilinear => scale_bilinear(source, width, height, &mut pixels),
        ScaleFilter::Area => {
            if !scale_area_exact(source, width, height, &mut pixels) {
                scale_area(source, width, height, &mut pixels);
            }
        }
    }
    RgbaImage::from_rgba8(width, height, pixels)
}

fn scale_nearest(source: &RgbaImage, width: u32, height: u32, output: &mut [u8]) {
    let target_w = width as usize;
    let target_h = height as usize;
    let src_w = source.width as usize;
    let src_h = source.height as usize;
    // The mapping is one-dimensional per axis: compute each source index once, not per pixel.
    let columns: Vec<usize> = (0..target_w).map(|x| x * src_w / target_w).collect();
    let rows: Vec<usize> = (0..target_h).map(|y| y * src_h / target_h).collect();
    for (y, &source_y) in rows.iter().enumerate() {
        let row = &source.pixels[source_y * src_w * 4..][..src_w * 4];
        let out_row = &mut output[y * target_w * 4..][..target_w * 4];
        for (pixel, &source_x) in out_row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            pixel.copy_from_slice(&row[source_x * 4..source_x * 4 + 4]);
        }
    }
}

/// Source indices of one output position and the weight of the second in 1/256 steps.
fn bilinear_tap(destination: usize, ratio: f32, src_len: usize) -> (usize, usize, u32) {
    let at = (destination as f32 + 0.5) * ratio - 0.5;
    let first = at.floor().max(0.0) as usize;
    let weight = (at - first as f32).clamp(0.0, 1.0);
    (
        first,
        (first + 1).min(src_len - 1),
        (weight * 256.0).round() as u32,
    )
}

/// Two fixed-point passes with 8-bit weights, within 2 levels per byte of float bilinear. Each
/// source row is scaled horizontally once and kept while the following output rows still blend it.
fn scale_bilinear(source: &RgbaImage, width: u32, height: u32, output: &mut [u8]) {
    let target_w = width as usize;
    let target_h = height as usize;
    let src_w = source.width as usize;
    let src_h = source.height as usize;
    let x_ratio = src_w as f32 / target_w as f32;
    let y_ratio = src_h as f32 / target_h as f32;
    // The horizontal mapping is the same on every row.
    let columns: Vec<(usize, usize, u32)> = (0..target_w)
        .map(|x| {
            let (x0, x1, fx) = bilinear_tap(x, x_ratio, src_w);
            (x0 * 4, x1 * 4, fx)
        })
        .collect();
    // At most 255 * 256, so a horizontally scaled channel fits `u16`.
    let mut rows = [vec![0u16; target_w * 4], vec![0u16; target_w * 4]];
    let mut held = [usize::MAX; 2];
    for y in 0..target_h {
        let (y0, y1, fy) = bilinear_tap(y, y_ratio, src_h);
        // Neighbouring source rows differ in parity, so each keeps its own slot.
        for wanted in [y0, y1] {
            let slot = wanted & 1;
            if held[slot] == wanted {
                continue;
            }
            held[slot] = wanted;
            let row = &source.pixels[wanted * src_w * 4..][..src_w * 4];
            let scaled = rows[slot].as_chunks_mut::<4>().0;
            for (pixel, &(i0, i1, fx)) in scaled.iter_mut().zip(&columns) {
                for (channel, value) in pixel.iter_mut().enumerate() {
                    *value = (u32::from(row[i0 + channel]) * (256 - fx)
                        + u32::from(row[i1 + channel]) * fx) as u16;
                }
            }
        }
        let out_row = &mut output[y * target_w * 4..][..target_w * 4];
        for ((out, &a), &b) in out_row.iter_mut().zip(&rows[y0 & 1]).zip(&rows[y1 & 1]) {
            *out = ((u32::from(a) * (256 - fy) + u32::from(b) * fy + 32768) >> 16) as u8;
        }
    }
}

/// Appends the coverage weights of one destination index to `weights` and returns the first
/// covered source index. `TapTable` uses this to build every tap of an axis in one pass; the
/// source/destination ratio is solved once per axis and passed in, not divided per tap.
fn push_area_tap(ratio: f64, src_len: usize, destination: usize, weights: &mut Vec<f32>) -> usize {
    let start = destination as f64 * ratio;
    let end = (destination + 1) as f64 * ratio;
    let first = start.floor() as usize;
    let last = (end.ceil() as usize).min(src_len);
    let base = weights.len();
    weights.extend((first..last).map(|index| {
        let lo = start.max(index as f64);
        let hi = end.min((index + 1) as f64);
        (hi - lo).max(0.0) as f32
    }));
    let total: f32 = weights[base..].iter().sum();
    if total > 0.0 {
        for weight in &mut weights[base..] {
            *weight /= total;
        }
    }
    first
}

/// Every tap of one axis, packed into three flat buffers instead of one `Vec` per destination
/// index: a 4000-to-1000 downscale needs three allocations, not two thousand.
pub(crate) struct TapTable {
    first: Vec<usize>,
    /// Start of each destination's weights in `weights`; has `dst_len + 1` entries.
    offsets: Vec<u32>,
    weights: Vec<f32>,
}

impl TapTable {
    pub(crate) fn new(src_len: usize, dst_len: usize) -> Self {
        let mut first = Vec::with_capacity(dst_len);
        let mut offsets = Vec::with_capacity(dst_len + 1);
        let mut weights = Vec::with_capacity(dst_len * 2);
        let ratio = src_len as f64 / dst_len as f64;
        offsets.push(0);
        for destination in 0..dst_len {
            first.push(push_area_tap(ratio, src_len, destination, &mut weights));
            offsets.push(weights.len() as u32);
        }
        Self {
            first,
            offsets,
            weights,
        }
    }

    pub(crate) fn tap(&self, destination: usize) -> (usize, &[f32]) {
        let start = self.offsets[destination] as usize;
        let end = self.offsets[destination + 1] as usize;
        (self.first[destination], &self.weights[start..end])
    }
}

/// Fast path of [`scale_area`] for an opaque source shrunk by the same power-of-two factor (2 to
/// 16) on both axes: integer row sums give the same bytes as the float taps, which are exact there.
/// A factor of 16 keeps the largest sum plus rounding (16 * 16 * 255 + 128) inside `u16`.
fn scale_area_exact(source: &RgbaImage, width: u32, height: u32, output: &mut [u8]) -> bool {
    let (sw, sh) = (source.width as usize, source.height as usize);
    let (dw, dh) = (width as usize, height as usize);
    let factor = sw.checked_div(dw).unwrap_or(0);
    if !(2..=16).contains(&factor)
        || !factor.is_power_of_two()
        || sw != dw * factor
        || sh != dh * factor
        || !source.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255)
    {
        return false;
    }
    let shift = (factor * factor).trailing_zeros();
    let half = 1u16 << (shift - 1);
    let mut acc = vec![0u16; sw * 4];
    for (rows, line) in source
        .pixels
        .chunks_exact(sw * 4 * factor)
        .zip(output.chunks_exact_mut(dw * 4))
    {
        acc.fill(0);
        for row in rows.chunks_exact(sw * 4) {
            for (sum, &byte) in acc.iter_mut().zip(row) {
                *sum += u16::from(byte);
            }
        }
        for (pixel, block) in line
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(acc.chunks_exact(factor * 4))
        {
            for (channel, out) in pixel.iter_mut().enumerate() {
                let sum: u16 = block.iter().skip(channel).step_by(4).sum();
                *out = ((sum + half) >> shift) as u8;
            }
        }
    }
    true
}

pub(crate) fn scale_area(source: &RgbaImage, width: u32, height: u32, output: &mut [u8]) {
    let target_w = width as usize;
    let x_taps = TapTable::new(source.width as usize, target_w);
    let y_taps = TapTable::new(source.height as usize, height as usize);
    // Each row uses the same column taps.
    let columns: Vec<_> = (0..target_w).map(|x| x_taps.tap(x)).collect();
    for y in 0..height as usize {
        let row = y_taps.tap(y);
        let out_row = &mut output[y * target_w * 4..(y + 1) * target_w * 4];
        for (out, &column) in out_row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            *out = area_pixel(source, column, row);
        }
    }
}

/// Average premultiplied colour and coverage, returning straight RGBA. Transparent source pixels
/// contribute no colour, even when their stored RGB channels are nonzero.
#[inline]
pub(crate) fn area_pixel(
    source: &RgbaImage,
    column: (usize, &[f32]),
    row: (usize, &[f32]),
) -> [u8; 4] {
    let src_w = source.width as usize;
    let mut acc = [0f32; 4];
    let mut opaque = true;
    let mut row_base = (row.0 * src_w + column.0) * 4;
    for row_weight in row.1 {
        let mut index = row_base;
        for col_weight in column.1 {
            let pixel = &source.pixels[index..index + 4];
            let weight = row_weight * col_weight;
            let alpha = f32::from(pixel[3]);
            opaque &= pixel[3] == 255;
            let colour_weight = weight * (alpha / 255.0);
            for channel in 0..3 {
                acc[channel] += colour_weight * f32::from(pixel[channel]);
            }
            acc[3] += weight * alpha;
            index += 4;
        }
        row_base += src_w * 4;
    }
    let alpha = acc[3].round().clamp(0.0, 255.0) as u8;
    if alpha == 0 {
        return [0; 4];
    }
    let divisor = if opaque { 1.0 } else { acc[3] / 255.0 };
    [
        (acc[0] / divisor).round().clamp(0.0, 255.0) as u8,
        (acc[1] / divisor).round().clamp(0.0, 255.0) as u8,
        (acc[2] / divisor).round().clamp(0.0, 255.0) as u8,
        alpha,
    ]
}

/// Box-area downscale of packed opaque RGB8 straight into RGBA8 (alpha 255), without a full-size RGBA
/// copy of the source. Taps and accumulation order match `scale_area`, so for an opaque source the
/// result equals `scale_rgba(.., ScaleFilter::Area)` byte for byte. The caller fits the box first.
#[must_use]
pub fn scale_rgb_to_rgba_area(
    rgb: &[u8],
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
) -> Option<RgbaImage> {
    if width == 0 || height == 0 || source_width == 0 || source_height == 0 {
        return None;
    }
    let (src_w, src_h) = (source_width as usize, source_height as usize);
    let (target_w, target_h) = (width as usize, height as usize);
    if rgb.len() != src_w.checked_mul(src_h)?.checked_mul(3)? {
        return None;
    }
    if u64::from(width) * u64::from(height) > crate::MAX_DECODE_PIXELS {
        return None;
    }
    let pixel_count = target_w.checked_mul(target_h)?.checked_mul(4)?;
    let mut pixels = vec![0u8; pixel_count];
    let x_taps = TapTable::new(src_w, target_w);
    let y_taps = TapTable::new(src_h, target_h);
    // Same column taps as `scale_area`, looked up once for every row.
    let columns: Vec<(usize, &[f32])> = (0..target_w).map(|x| x_taps.tap(x)).collect();
    for y in 0..target_h {
        let (first_row, row_weights) = y_taps.tap(y);
        let out_row = &mut pixels[y * target_w * 4..(y + 1) * target_w * 4];
        for (out, &(first_col, col_weights)) in
            out_row.as_chunks_mut::<4>().0.iter_mut().zip(&columns)
        {
            let mut acc = [0f32; 3];
            let mut row_base = (first_row * src_w + first_col) * 3;
            for row_weight in row_weights {
                let mut index = row_base;
                for col_weight in col_weights {
                    let weight = row_weight * col_weight;
                    for (sum, &value) in acc.iter_mut().zip(&rgb[index..index + 3]) {
                        *sum += weight * f32::from(value);
                    }
                    index += 3;
                }
                row_base += src_w * 3;
            }
            for channel in 0..3 {
                out[channel] = acc[channel].round().clamp(0.0, 255.0) as u8;
            }
            out[3] = 255;
        }
    }
    RgbaImage::from_rgba8(width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One destination index's taps, for the coverage-weight contract tests below.
    fn area_tap(src_len: usize, dst_len: usize, destination: usize) -> (usize, Vec<f32>) {
        let mut weights = Vec::new();
        let ratio = src_len as f64 / dst_len as f64;
        let first = push_area_tap(ratio, src_len, destination, &mut weights);
        (first, weights)
    }

    fn fixture_rgba() -> RgbaImage {
        RgbaImage::from_rgba8(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 128]).unwrap()
    }

    #[test]
    fn scale_refuses_targets_past_decode_budget_without_allocating() {
        // 20_000 x 20_000 = 4e8 pixels, above the 1e8 budget; must return None before the allocation.
        assert!(scale_rgba(&fixture_rgba(), 20_000, 20_000, ScaleFilter::Area).is_none());
        assert!(scale_rgba(&fixture_rgba(), 4, 4, ScaleFilter::Area).is_some());
    }

    /// The per-pixel bilinear this module shipped before the column mapping was hoisted.
    fn bilinear_reference(source: &RgbaImage, width: u32, height: u32) -> Vec<u8> {
        let (target_w, target_h) = (width as usize, height as usize);
        let (src_w, src_h) = (source.width as usize, source.height as usize);
        let x_ratio = src_w as f32 / target_w as f32;
        let y_ratio = src_h as f32 / target_h as f32;
        let mut output = vec![0_u8; target_w * target_h * 4];
        for y in 0..target_h {
            let source_y = (y as f32 + 0.5) * y_ratio - 0.5;
            let y0 = source_y.floor().max(0.0) as usize;
            let y1 = (y0 + 1).min(src_h - 1);
            let fy = (source_y - y0 as f32).clamp(0.0, 1.0);
            for x in 0..target_w {
                let source_x = (x as f32 + 0.5) * x_ratio - 0.5;
                let x0 = source_x.floor().max(0.0) as usize;
                let x1 = (x0 + 1).min(src_w - 1);
                let fx = (source_x - x0 as f32).clamp(0.0, 1.0);
                let output_index = (y * target_w + x) * 4;
                let (p00, p10) = ((y0 * src_w + x0) * 4, (y0 * src_w + x1) * 4);
                let (p01, p11) = ((y1 * src_w + x0) * 4, (y1 * src_w + x1) * 4);
                for channel in 0..4 {
                    let a = f32::from(source.pixels[p00 + channel]);
                    let b = f32::from(source.pixels[p10 + channel]);
                    let c = f32::from(source.pixels[p01 + channel]);
                    let d = f32::from(source.pixels[p11 + channel]);
                    let value = a * (1.0 - fx) * (1.0 - fy)
                        + b * fx * (1.0 - fy)
                        + c * (1.0 - fx) * fy
                        + d * fx * fy;
                    output[output_index + channel] = value.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        output
    }

    #[test]
    fn fixed_point_bilinear_stays_within_two_levels_of_the_float_version() {
        let (sw, sh) = (37_u32, 23_u32);
        let mut seed = 0x2545_f491_u32;
        let pixels: Vec<u8> = (0..sw * sh * 4)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 8) as u8
            })
            .collect();
        let source = RgbaImage::from_rgba8(sw, sh, pixels).unwrap();
        // Upscale, the 1.33x shrink the lock wallpaper takes, equal size and a 1 px column.
        for (w, h) in [(80, 50), (28, 18), (37, 23), (1, 9), (9, 1), (50, 23)] {
            let mut fast = vec![0_u8; w as usize * h as usize * 4];
            scale_bilinear(&source, w, h, &mut fast);
            let worst = fast
                .iter()
                .zip(bilinear_reference(&source, w, h))
                .map(|(got, want)| got.abs_diff(want))
                .max();
            assert!(worst <= Some(2), "{w}x{h} differs by {worst:?}");
        }
    }

    #[test]
    fn nearest_matches_expected_mapping() {
        let scaled = scale_rgba(&fixture_rgba(), 2, 2, ScaleFilter::Nearest).unwrap();
        assert_eq!(
            scaled.pixels,
            vec![
                255, 0, 0, 255, 0, 255, 0, 128, 255, 0, 0, 255, 0, 255, 0, 128
            ]
        );
    }

    #[test]
    fn bilinear_uniform_stays_uniform() {
        let source = RgbaImage::from_rgba8(
            2,
            2,
            vec![
                10, 20, 30, 200, 10, 20, 30, 200, 10, 20, 30, 200, 10, 20, 30, 200,
            ],
        )
        .unwrap();
        let scaled = scale_rgba(&source, 4, 4, ScaleFilter::Bilinear).unwrap();
        assert!(
            scaled
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [10, 20, 30, 200])
        );
    }

    fn checker_4x4() -> RgbaImage {
        let mut pixels = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        RgbaImage::from_rgba8(4, 4, pixels).unwrap()
    }

    #[test]
    fn area_uniform_colour_stays_constant() {
        let source = RgbaImage::from_rgba8(5, 3, [7, 99, 201, 180].repeat(15)).unwrap();
        let scaled = scale_rgba(&source, 2, 1, ScaleFilter::Area).unwrap();
        assert!(
            scaled
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [7, 99, 201, 180])
        );
    }

    #[test]
    fn area_weights_colour_by_alpha() {
        let source = RgbaImage::from_rgba8(
            4,
            1,
            vec![255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 128, 255, 0, 255, 0],
        )
        .unwrap();
        let scaled = scale_rgba(&source, 2, 1, ScaleFilter::Area).unwrap();
        assert_eq!(scaled.pixels, [255, 0, 0, 128, 0, 255, 0, 64]);
    }

    #[test]
    fn area_clears_fully_transparent_colours() {
        let source = RgbaImage::from_rgba8(2, 1, vec![255, 0, 0, 0, 0, 0, 255, 0]).unwrap();
        assert_eq!(
            scale_rgba(&source, 1, 1, ScaleFilter::Area).unwrap().pixels,
            [0, 0, 0, 0]
        );
    }

    #[test]
    fn area_conserves_energy_on_checkerboard() {
        // A 2x2 box average of a checkerboard is 127.5 per block; nearest or
        // point sampling would instead return pure 0 or 255 and fail this.
        let scaled = scale_rgba(&checker_4x4(), 2, 2, ScaleFilter::Area).unwrap();
        let source_sum: u32 = checker_4x4()
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u32::from(p[0]))
            .sum();
        let output_sum: u32 = scaled
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u32::from(p[0]) * 4)
            .sum();
        assert!(source_sum.abs_diff(output_sum) <= 4 * 4);
        assert!(
            scaled
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| (127..=128).contains(&p[0]))
        );
    }

    #[test]
    fn area_does_not_overshoot_source_range() {
        let source =
            RgbaImage::from_rgba8(3, 1, vec![40, 0, 0, 255, 200, 0, 0, 255, 120, 0, 0, 255])
                .unwrap();
        let scaled = scale_rgba(&source, 1, 1, ScaleFilter::Area).unwrap();
        assert!((40..=200).contains(&scaled.pixels[0]));
        assert_eq!(scaled.pixels[0], 120);
    }

    #[test]
    fn area_tap_weights_cover_downscale_and_upscale_edges() {
        assert_eq!(area_tap(5, 2, 0), (0, vec![0.4, 0.4, 0.2]));
        assert_eq!(area_tap(5, 2, 1), (2, vec![0.2, 0.4, 0.4]));
        assert_eq!(area_tap(3, 5, 0), (0, vec![1.0]));
        let (first, weights) = area_tap(3, 5, 1);
        assert_eq!(first, 0);
        assert_eq!(weights.len(), 2);
        assert!((weights[0] - 2.0 / 3.0).abs() < f32::EPSILON);
        assert!((weights[1] - 1.0 / 3.0).abs() < f32::EPSILON);
        assert_eq!(area_tap(3, 5, 4), (2, vec![1.0]));
    }

    #[test]
    fn area_downscale_keeps_frozen_odd_ratio_pixels() {
        let source = RgbaImage::from_rgba8(
            5,
            1,
            vec![
                0, 40, 0, 255, 10, 30, 10, 255, 20, 20, 20, 255, 30, 10, 30, 255, 40, 0, 40, 255,
            ],
        )
        .unwrap();

        let scaled = scale_rgba(&source, 2, 1, ScaleFilter::Area).unwrap();

        assert_eq!(scaled.pixels, vec![8, 32, 8, 255, 32, 8, 32, 255]);
    }

    #[test]
    fn rgb_area_downscale_matches_rgba_area_on_opaque_pixels() {
        let (sw, sh) = (37_u32, 23_u32);
        let mut seed = 0x9e37_79b9_u32;
        let rgb: Vec<u8> = (0..sw * sh * 3)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 8) as u8
            })
            .collect();
        let rgba = RgbaImage::from_rgb8_opaque(sw, sh, &rgb).unwrap();
        for (w, h) in [(18, 14), (5, 7), (1, 1)] {
            let direct = scale_rgb_to_rgba_area(&rgb, sw, sh, w, h).unwrap();
            let expected = scale_rgba(&rgba, w, h, ScaleFilter::Area).unwrap();
            assert_eq!(direct, expected, "{w}x{h}");
        }
        assert!(scale_rgb_to_rgba_area(&rgb[1..], sw, sh, 5, 7).is_none());
    }

    #[test]
    fn bilinear_downscale_over_one_and_half_uses_area() {
        let source = checker_4x4();
        let bilinear = scale_rgba(&source, 2, 2, ScaleFilter::Bilinear).unwrap();
        let area = scale_rgba(&source, 2, 2, ScaleFilter::Area).unwrap();
        assert_eq!(bilinear.pixels, area.pixels);
    }

    #[test]
    #[ignore = "timing bench: run with --release --ignored --nocapture"]
    fn bench_area_vs_bilinear_256_to_64() {
        let source = RgbaImage::from_rgba8(
            256,
            256,
            (0..256 * 256 * 4).map(|i| (i % 251) as u8).collect(),
        )
        .unwrap();
        for filter in [ScaleFilter::Bilinear, ScaleFilter::Area] {
            let started = std::time::Instant::now();
            for _ in 0..200 {
                std::hint::black_box(scale_rgba(&source, 64, 64, filter).unwrap());
            }
            println!("{filter:?}: {:?} per 200 scales", started.elapsed());
        }
    }
}
