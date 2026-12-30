pub use flamewm_render_core::lower::{MAX_BLUR_RADIUS_PX, blur_radius_px};

/// Blur runs on a snapshot shrunk by this factor once the radius is large: the blur cost falls with
/// the pixel count, and the soft result is upscaled bilinearly. Below twice the factor the blur is
/// already cheap, so it stays at full resolution.
pub(crate) const BLUR_DOWNSCALE: u32 = 4;

/// Whether `radius` blurs the snapshot shrunk by [`BLUR_DOWNSCALE`]. Both entry points share this
/// test, so the owned and borrowed forms can never pick different paths.
fn blurs_downscaled(radius: f32) -> bool {
    radius >= 2.0 * BLUR_DOWNSCALE as f32
}

/// Opaque ARGB32 words (0xFFRRGGBB) for a straight RGBA8 snapshot, blurred per
/// [`blur_radius_px`]. Takes ownership so the blur runs in place without a copy.
/// Blur failure keeps the unblurred pixels.
#[must_use]
pub fn blurred_argb_words(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
    opacity_percent: u8,
    blur_percent: u8,
) -> Vec<u32> {
    if !snapshot_fits(width, height, rgba.len()) {
        // An empty snapshot has no pixels to blur; a short one would index past its end below.
        return Vec::new();
    }
    let radius = blur_radius_px(opacity_percent, blur_percent);
    if blurs_downscaled(radius) {
        // Large radii blur the shrunk snapshot on either painter. `blur_in_place_slice` offers the
        // small image to the GPU first, so the GPU moves a 1/16-size image, not the full one.
        let (mut small, small_w, small_h) = box_downscale(&rgba, width, height, BLUR_DOWNSCALE);
        // The original full-resolution input is no longer needed. Release it
        // before the costly blur/upsample rather than keeping both alive.
        drop(rgba);
        blur_in_place_slice(&mut small, small_w, small_h, radius / BLUR_DOWNSCALE as f32);
        return bilinear_argb_words(&small, small_w, small_h, width, height);
    }
    if radius > 0.0 && crate::accel::gpu_blur_rgba(&mut rgba, width, height, radius) {
        return opaque_argb_words(&rgba);
    }
    if radius > 0.0 {
        blur_in_place_slice(&mut rgba, width, height, radius);
    }
    opaque_argb_words(&rgba)
}

/// [`blurred_argb_words`] for a snapshot the caller keeps. Output is identical to the owned form.
/// The large-radius path only reads the input (the downscale borrows it), so it copies nothing.
/// The small-radius path blurs in place and therefore takes one private copy of the input.
#[must_use]
pub(crate) fn blurred_argb_words_borrowed(
    width: u32,
    height: u32,
    rgba: &[u8],
    opacity_percent: u8,
    blur_percent: u8,
) -> Vec<u32> {
    if !snapshot_fits(width, height, rgba.len()) {
        return Vec::new();
    }
    let radius = blur_radius_px(opacity_percent, blur_percent);
    if blurs_downscaled(radius) {
        let (mut small, small_w, small_h) = box_downscale(rgba, width, height, BLUR_DOWNSCALE);
        blur_in_place_slice(&mut small, small_w, small_h, radius / BLUR_DOWNSCALE as f32);
        return bilinear_argb_words(&small, small_w, small_h, width, height);
    }
    blurred_argb_words(width, height, rgba.to_vec(), opacity_percent, blur_percent)
}

/// True when `len` holds at least `width`x`height` RGBA8 pixels and both sides are non-zero.
/// Computed in `usize` so a hostile size cannot wrap a `u32` product into a false pass.
fn snapshot_fits(width: u32, height: u32, len: usize) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .is_some_and(|need| len >= need)
}

pub(super) fn opaque_argb_words(rgba: &[u8]) -> Vec<u32> {
    // This runs once per blurred backdrop per frame over a whole window-sized image. The exact-size
    // iterator sizes the buffer once and needs no per-word capacity check.
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| 0xff00_0000 | (u32::from_be_bytes(*p) >> 8))
        .collect()
}

/// Gaussian blur through the shared scratch buffers. A failure keeps the input pixels.
pub(crate) fn blur_in_place_slice(pixels: &mut [u8], width: u32, height: u32, radius: f32) {
    crate::accel::blur_rgba(pixels, width, height, radius);
}

/// Averages `factor` by `factor` blocks (edge blocks average what is inside the image).
pub(super) fn box_downscale(
    rgba: &[u8],
    width: u32,
    height: u32,
    factor: u32,
) -> (Vec<u8>, u32, u32) {
    let (w, h, f) = (width as usize, height as usize, (factor as usize).max(1));
    let (small_w, small_h) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; small_w * small_h * 4];
    for (sy, out_row) in out.chunks_exact_mut(small_w * 4).enumerate() {
        let (y0, y1) = (sy * f, ((sy + 1) * f).min(h));
        for (sx, dst) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x0, x1) = (sx * f, ((sx + 1) * f).min(w));
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                for px in rgba[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
                    sum[0] += u32::from(px[0]);
                    sum[1] += u32::from(px[1]);
                    sum[2] += u32::from(px[2]);
                    sum[3] += u32::from(px[3]);
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            if count.is_power_of_two() {
                // Every full block of a power-of-two factor: a shift replaces four divisions.
                let shift = count.trailing_zeros();
                for (out_px, total) in dst.iter_mut().zip(sum) {
                    *out_px = (total >> shift) as u8;
                }
            } else {
                for (out_px, total) in dst.iter_mut().zip(sum) {
                    *out_px = (total / count) as u8;
                }
            }
        }
    }
    (out, small_w as u32, small_h as u32)
}

/// Bilinear taps `(lower index, upper index, weight of the upper tap out of 256)` mapping each of
/// `out` target coordinates onto a source of `len` samples.
pub(super) fn bilinear_taps(len: u32, out: u32) -> Vec<(usize, usize, u32)> {
    (0..out).map(|i| bilinear_tap(len, out, i)).collect()
}

/// The [`bilinear_taps`] entry for target coordinate `i`.
#[inline]
pub(super) fn bilinear_tap(len: u32, out: u32, i: u32) -> (usize, usize, u32) {
    let scale = len as f32 / out as f32;
    let f = ((i as f32 + 0.5) * scale - 0.5).clamp(0.0, (len - 1) as f32);
    let lo = f.floor();
    let hi = (lo as u32 + 1).min(len - 1);
    (lo as usize, hi as usize, ((f - lo) * 256.0).round() as u32)
}

/// One source row blended horizontally at every column tap, unrounded (`channel * 256`), so the
/// vertical blend in [`BlurredCanvas::crop`] yields exactly the words of [`bilinear_word`].
pub(super) fn horizontal_line(row: &[u8], cols: &[(usize, usize, u32)], line: &mut [u32]) {
    for (&(a, b, wx), out) in cols.iter().zip(line.as_chunks_mut::<3>().0.iter_mut()) {
        let (a_off, b_off) = (a * 4, b * 4);
        for (channel, value) in out.iter_mut().enumerate() {
            *value =
                u32::from(row[a_off + channel]) * (256 - wx) + u32::from(row[b_off + channel]) * wx;
        }
    }
}

/// Bilinear upscale of a small RGBA image to opaque ARGB32 words for a `width` x `height` target.
/// Weights are 8-bit fixed point and the taps are computed once per column and per row.
pub(super) fn bilinear_argb_words(
    small: &[u8],
    small_w: u32,
    small_h: u32,
    width: u32,
    height: u32,
) -> Vec<u32> {
    let (cols, rows) = (
        bilinear_taps(small_w, width),
        bilinear_taps(small_h, height),
    );
    let stride = small_w as usize * 4;
    let line_len = width as usize * 3;
    // Each small row's horizontal blend is shared by every output row that taps it, so it is
    // computed once per small row. Neighbouring taps differ by at most one row, so two retained
    // line buffers, keyed by their source row, replace the one allocation per small row the old
    // table held. The integers match `bilinear_word` exactly.
    let mut lines: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
    let mut line_rows: [Option<u32>; 2] = [None, None];
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for &(r0, r1, wy) in &rows {
        for row in [r0, r1] {
            let row = row as u32;
            let slot = (row & 1) as usize;
            if line_rows[slot] != Some(row) {
                let line = &mut lines[slot];
                // `horizontal_line` writes every element, so only a size change fills anything.
                line.resize(line_len, 0);
                let start = row as usize * stride;
                horizontal_line(&small[start..start + stride], &cols, line);
                line_rows[slot] = Some(row);
            }
        }
        let top = &lines[(r0 & 1) as usize];
        let bottom = &lines[(r1 & 1) as usize];
        words.extend(
            top.as_chunks::<3>()
                .0
                .iter()
                .zip(bottom.as_chunks::<3>().0.iter())
                .map(|(t, b)| {
                    let blend = |channel: usize| {
                        (t[channel] * (256 - wy) + b[channel] * wy + (1 << 15)) >> 16
                    };
                    0xff00_0000 | (blend(0) << 16) | (blend(1) << 8) | blend(2)
                }),
        );
    }
    words
}

#[cfg(test)]
mod bench_blur;

#[cfg(test)]
mod tests {
    use super::*;

    /// The pre-optimisation per-pixel bilinear word, kept as the reference the tiled code must match.
    fn bilinear_word_reference(
        top_row: &[u8],
        bottom_row: &[u8],
        col: (usize, usize, u32),
        wy: u32,
    ) -> u32 {
        let (a, b, wx) = (col.0 * 4, col.1 * 4, col.2);
        let mut word = 0xff00_0000u32;
        for channel in 0..3usize {
            let top =
                u32::from(top_row[a + channel]) * (256 - wx) + u32::from(top_row[b + channel]) * wx;
            let bottom = u32::from(bottom_row[a + channel]) * (256 - wx)
                + u32::from(bottom_row[b + channel]) * wx;
            let value = (top * (256 - wy) + bottom * wy + (1 << 15)) >> 16;
            word |= value << (16 - 8 * channel);
        }
        word
    }

    /// The pre-optimisation box downscale (per-pixel channel loop), kept as the reference.
    fn box_downscale_reference(
        rgba: &[u8],
        width: u32,
        height: u32,
        factor: u32,
    ) -> (Vec<u8>, u32, u32) {
        let (small_w, small_h) = (width.div_ceil(factor), height.div_ceil(factor));
        let mut out = vec![0u8; (small_w * small_h * 4) as usize];
        for sy in 0..small_h {
            for sx in 0..small_w {
                let mut sum = [0u32; 4];
                let mut count = 0u32;
                for y in sy * factor..((sy + 1) * factor).min(height) {
                    for x in sx * factor..((sx + 1) * factor).min(width) {
                        let i = ((y * width + x) * 4) as usize;
                        for (channel, total) in sum.iter_mut().enumerate() {
                            *total += u32::from(rgba[i + channel]);
                        }
                        count += 1;
                    }
                }
                let o = ((sy * small_w + sx) * 4) as usize;
                for (channel, total) in sum.iter().enumerate() {
                    out[o + channel] = (total / count) as u8;
                }
            }
        }
        (out, small_w, small_h)
    }

    fn bilinear_argb_words_reference(
        small: &[u8],
        small_w: u32,
        small_h: u32,
        width: u32,
        height: u32,
    ) -> Vec<u32> {
        let (cols, rows) = (
            bilinear_taps(small_w, width),
            bilinear_taps(small_h, height),
        );
        let stride = small_w as usize * 4;
        let mut words = Vec::with_capacity((width * height) as usize);
        for &(r0, r1, wy) in &rows {
            let (top_row, bottom_row) = (&small[r0 * stride..], &small[r1 * stride..]);
            words.extend(
                cols.iter()
                    .map(|&col| bilinear_word_reference(top_row, bottom_row, col, wy)),
            );
        }
        words
    }

    /// Deterministic synthetic snapshot with hard edges and a gradient, so every tap matters.
    fn synthetic_rgba(width: u32, height: u32, seed: u32) -> Vec<u8> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let noise = (state >> 16) as u8 / 16;
                let edge = if (x / 37 + y / 23) % 2 == 0 { 200 } else { 40 };
                out.extend_from_slice(&[
                    (edge as u32 + u32::from(noise) + x) as u8,
                    (x * 255 / width.max(1)) as u8,
                    (y * 255 / height.max(1)) as u8,
                    255,
                ]);
            }
        }
        out
    }

    fn max_channel_diff(a: &[u32], b: &[u32]) -> u32 {
        a.iter()
            .zip(b)
            .flat_map(|(x, y)| {
                (0..3).map(move |c| {
                    let (xc, yc) = ((x >> (8 * c)) & 0xff, (y >> (8 * c)) & 0xff);
                    xc.abs_diff(yc)
                })
            })
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn box_downscale_matches_the_reference_exactly() {
        for (width, height) in [(301u32, 133u32), (64, 64), (5, 3), (1, 1)] {
            let rgba = synthetic_rgba(width, height, width ^ height);
            let fast = box_downscale(&rgba, width, height, BLUR_DOWNSCALE);
            let reference = box_downscale_reference(&rgba, width, height, BLUR_DOWNSCALE);
            assert_eq!(fast, reference, "{width}x{height}");
        }
    }

    #[test]
    fn bilinear_upscale_matches_the_reference_within_two_levels() {
        let (small_w, small_h) = (76u32, 34u32);
        let small = synthetic_rgba(small_w, small_h, 7);
        for (width, height) in [(301u32, 133u32), (300, 132), (5, 4)] {
            let fast = bilinear_argb_words(&small, small_w, small_h, width, height);
            let reference = bilinear_argb_words_reference(&small, small_w, small_h, width, height);
            assert!(max_channel_diff(&fast, &reference) <= 2, "{width}x{height}");
        }
    }

    /// New blur path against the old pipeline (reference downscale, the same kernel, reference
    /// upscale) on a synthetic image. Both use the shared kernel, so the difference is the
    /// tiling only and must stay within 2 levels per channel.
    #[test]
    fn blurred_argb_words_matches_the_reference_pipeline() {
        let (width, height) = (301u32, 213u32);
        let rgba = synthetic_rgba(width, height, 3);
        let radius = blur_radius_px(0, 100);
        assert!(
            radius >= 2.0 * BLUR_DOWNSCALE as f32,
            "the downscaled path must run"
        );
        let fast = blurred_argb_words(width, height, rgba.clone(), 0, 100);
        let (mut small, small_w, small_h) =
            box_downscale_reference(&rgba, width, height, BLUR_DOWNSCALE);
        blur_in_place_slice(&mut small, small_w, small_h, radius / BLUR_DOWNSCALE as f32);
        let reference = bilinear_argb_words_reference(&small, small_w, small_h, width, height);
        assert!(max_channel_diff(&fast, &reference) <= 2);
    }

    /// The borrowed form must equal the owned form on every branch: empty snapshot, zero radius,
    /// the small-radius copy path and the downscaled path, with odd sizes for the edge blocks.
    #[test]
    fn short_or_empty_snapshot_returns_no_words_instead_of_panicking() {
        assert!(blurred_argb_words(4, 4, vec![0u8; 10], 100, 100).is_empty());
        assert!(blurred_argb_words_borrowed(4, 4, &[0u8; 10], 100, 100).is_empty());
        assert_eq!(blurred_argb_words(0, 4, Vec::new(), 100, 100).len(), 0);
        assert!(!snapshot_fits(u32::MAX, u32::MAX, 16));
        assert_eq!(blurred_argb_words(2, 2, vec![9u8; 16], 100, 0).len(), 4);
    }

    #[test]
    fn borrowed_blur_matches_owned_blur() {
        for (width, height, blur) in [
            (0u32, 5u32, 50u8),
            (5, 0, 50),
            (17, 9, 0),
            (17, 9, 3),
            (301, 213, 100),
            (303, 131, 60),
        ] {
            let rgba = synthetic_rgba(width, height, width ^ height ^ u32::from(blur));
            let owned = blurred_argb_words(width, height, rgba.clone(), 0, blur);
            let borrowed = blurred_argb_words_borrowed(width, height, &rgba, 0, blur);
            assert_eq!(owned, borrowed, "{width}x{height} blur {blur}");
        }
    }
}

#[cfg(test)]
mod word_tests {
    use super::opaque_argb_words;

    #[test]
    fn words_drop_alpha_and_ignore_a_partial_tail() {
        let rgba = [0x11, 0x22, 0x33, 0x00, 0xfe, 0xdc, 0xba, 0x7f, 0x01, 0x02];
        assert_eq!(opaque_argb_words(&rgba), [0xff11_2233, 0xfffe_dcba]);
    }
}
