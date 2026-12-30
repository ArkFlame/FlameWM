//! Integer blur of fully opaque regions, such as a desktop capture.
//!
//! With alpha 255 everywhere, premultiplying is the identity, so the three box passes run on
//! 8.7 fixed-point `u16` samples with `u32` running sums. Output is within 1 per byte of the float
//! pipeline. Integer sums are exact, so a tile blurred on its own equals the whole-image blur cut to
//! that tile. Only the full-resolution tier is handled; every other input takes the float pipeline.
//!
//! Measured on one 84x84 padded tile at radius 4.8 (i5-11400H, `rustc -O`): 105 us against 176 us
//! for the float pipeline. At `opt-level=1` the two are level.

use super::kernel::{blur_factor, box_radii, clamp_index};
use super::{BlurScratch, MAX_BLUR_RADIUS, MIN_BLUR_RADIUS, Rect, frosted_backdrop_with};
use crate::RgbaImage;

/// Fraction bits of a stored sample: 255 << 7 still fits `u16`.
const SAMPLE_BITS: u32 = 7;
/// Fraction bits of the window reciprocal. A sum times the reciprocal stays below `u32::MAX`.
const RECIPROCAL_BITS: u32 = 17;
const HALF: u32 = 1 << (RECIPROCAL_BITS - 1);

/// Integer work buffers, kept in [`BlurScratch`].
#[derive(Debug, Default)]
pub(super) struct OpaqueScratch {
    grid: Vec<u16>,
    line: Vec<u16>,
    ring: Vec<u16>,
    sums: Vec<u32>,
}

impl OpaqueScratch {
    pub(super) fn retained_bytes(&self) -> usize {
        (self.grid.capacity() + self.line.capacity() + self.ring.capacity())
            .saturating_mul(std::mem::size_of::<u16>())
            .saturating_add(self.sums.capacity() * std::mem::size_of::<u32>())
    }
}

/// Appends the blur of `crop` from `src` to `out`, as `crop.width * crop.height` straight RGBA8
/// pixels (at least 1x1). Same sampling and radius rules as [`frosted_backdrop_with`] without a
/// tint; an opaque region at a full-resolution radius is blurred in integers and may differ from it
/// by 1 per byte.
pub fn frosted_backdrop_append(
    scratch: &mut BlurScratch,
    src: &RgbaImage,
    crop: Rect,
    radius_px: f32,
    out: &mut Vec<u8>,
) {
    let radius = radius_px.clamp(0.0, MAX_BLUR_RADIUS);
    let full_resolution = radius >= MIN_BLUR_RADIUS && blur_factor(radius) == 1;
    if full_resolution && append_opaque(&mut scratch.opaque, src, crop, radius, out) {
        return;
    }
    out.extend_from_slice(&frosted_backdrop_with(scratch, src, crop, radius_px, None).pixels);
}

/// Returns `false`, leaving `out` untouched, when the padded region is not fully opaque or cannot
/// be sized.
fn append_opaque(
    scratch: &mut OpaqueScratch,
    src: &RgbaImage,
    crop: Rect,
    radius: f32,
    out: &mut Vec<u8>,
) -> bool {
    let (src_w, src_h) = (src.width as usize, src.height as usize);
    if src_w == 0 || src_h == 0 {
        return false;
    }
    let pad = (2.0 * radius).ceil() as usize;
    let cw = crop.width.max(1) as usize;
    let ch = crop.height.max(1) as usize;
    let (pw, ph) = (cw + 2 * pad, ch + 2 * pad);
    let Some(len) = pw.checked_mul(ph).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    let x_origin = i64::from(crop.x) - pad as i64;
    let y_origin = i64::from(crop.y) - pad as i64;
    let max_x = i64::from(src.width) - 1;
    let max_y = i64::from(src.height) - 1;
    scratch.grid.resize(len, 0);
    let mut alpha = u8::MAX;
    for (y, row) in scratch.grid.chunks_exact_mut(pw * 4).enumerate() {
        let sy = (y_origin + y as i64).clamp(0, max_y) as usize;
        let source = &src.pixels[sy * src_w * 4..(sy + 1) * src_w * 4];
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sx = (x_origin + x as i64).clamp(0, max_x) as usize;
            let sample = &source[sx * 4..sx * 4 + 4];
            alpha &= sample[3];
            for c in 0..4 {
                pixel[c] = u16::from(sample[c]) << SAMPLE_BITS;
            }
        }
        if alpha != u8::MAX {
            return false;
        }
    }
    for r in box_radii(radius / 2.0) {
        if r == 0 {
            continue;
        }
        horizontal(&mut scratch.grid, &mut scratch.line, pw, r);
        vertical(
            &mut scratch.grid,
            &mut scratch.ring,
            &mut scratch.sums,
            (pw, ph),
            r,
        );
    }
    out.reserve(cw * ch * 4);
    let round = 1 << (SAMPLE_BITS - 1);
    for row in scratch.grid.chunks_exact(pw * 4).skip(pad).take(ch) {
        out.extend(
            row[pad * 4..(pad + cw) * 4]
                .iter()
                .map(|&sample| ((sample + round) >> SAMPLE_BITS).min(255) as u8),
        );
    }
    true
}

fn reciprocal(window: usize) -> u32 {
    let window = window as u32;
    ((1 << RECIPROCAL_BITS) + window / 2) / window
}

/// Horizontal box pass of radius `r >= 1` over each `w`-pixel row, four channels per step.
fn horizontal(buf: &mut [u16], line: &mut Vec<u16>, w: usize, r: usize) {
    let stride = w * 4;
    let window = 2 * r + 1;
    let scale = reciprocal(window);
    // The row edge-padded by `r` on both sides, plus the pixel the last slide reads.
    line.resize(stride + window * 4, 0);
    for row in buf.chunks_exact_mut(stride) {
        let (head, rest) = line.split_at_mut(r * 4);
        let (body, tail) = rest.split_at_mut(stride);
        body.copy_from_slice(row);
        for pixel in head.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&row[..4]);
        }
        for pixel in tail.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&row[stride - 4..]);
        }
        let pixels = line.as_chunks::<4>().0;
        let mut sum = [0u32; 4];
        for pixel in &pixels[..window] {
            for c in 0..4 {
                sum[c] += u32::from(pixel[c]);
            }
        }
        for ((out, add), sub) in row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&pixels[window..])
            .zip(pixels)
        {
            for c in 0..4 {
                out[c] = ((sum[c] * scale + HALF) >> RECIPROCAL_BITS) as u16;
                sum[c] = sum[c] + u32::from(add[c]) - u32::from(sub[c]);
            }
        }
    }
}

/// Vertical box pass of radius `r >= 1`, one whole row at a time, keeping the last `r + 1` original
/// rows in `ring` as they are overwritten.
fn vertical(
    buf: &mut [u16],
    ring: &mut Vec<u16>,
    sums: &mut Vec<u32>,
    (w, h): (usize, usize),
    r: usize,
) {
    let stride = w * 4;
    let scale = reciprocal(2 * r + 1);
    let radius = r as isize;
    let last = h as isize - 1;
    let slots = r + 1;
    ring.resize(slots * stride, 0);
    sums.clear();
    sums.resize(stride, 0);
    for k in -radius..=radius {
        let start = clamp_index(k, last) * stride;
        for (sum, &sample) in sums.iter_mut().zip(&buf[start..start + stride]) {
            *sum += u32::from(sample);
        }
    }
    for y in 0..h {
        let slot = (y % slots) * stride;
        ring[slot..slot + stride].copy_from_slice(&buf[y * stride..(y + 1) * stride]);
        let add_row = clamp_index(y as isize + radius + 1, last);
        let sub_row = clamp_index(y as isize - radius, last);
        let sub = &ring[(sub_row % slots) * stride..][..stride];
        let (_, rest) = buf.split_at_mut(y * stride);
        let (row, rest) = rest.split_at_mut(stride);
        let add = if add_row > y {
            &rest[(add_row - y - 1) * stride..][..stride]
        } else {
            &ring[(add_row % slots) * stride..][..stride]
        };
        for (((out, sum), &add), &sub) in row.iter_mut().zip(sums.iter_mut()).zip(add).zip(sub) {
            let total = *sum;
            *out = ((total * scale + HALF) >> RECIPROCAL_BITS) as u16;
            *sum = total + u32::from(add) - u32::from(sub);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(width: u32, height: u32, opaque: bool) -> RgbaImage {
        let mut seed = 0x9e37_79b9_u32;
        let mut pixels: Vec<u8> = (0..width * height * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        if opaque {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[3] = u8::MAX;
            }
        }
        RgbaImage {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn opaque_blur_is_within_one_of_the_float_blur_and_others_are_identical() {
        let mut scratch = BlurScratch::new();
        for opaque in [true, false] {
            let src = noise(41, 23, opaque);
            for radius in [0.0, 0.6, 2.5, 4.8, 6.0, 9.0, 24.0] {
                for crop in [(0, 0, 41, 23), (-5, 3, 25, 13), (30, -7, 11, 31)] {
                    let crop = Rect {
                        x: crop.0,
                        y: crop.1,
                        width: crop.2,
                        height: crop.3,
                    };
                    let float = frosted_backdrop_with(&mut scratch, &src, crop, radius, None);
                    let mut got = vec![7];
                    frosted_backdrop_append(&mut scratch, &src, crop, radius, &mut got);
                    assert_eq!(got.len(), float.pixels.len() + 1);
                    let limit = u8::from(opaque);
                    assert!(
                        got[1..]
                            .iter()
                            .zip(&float.pixels)
                            .all(|(a, b)| a.abs_diff(*b) <= limit),
                        "opaque {opaque} radius {radius} crop {crop:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_opaque_tile_equals_the_whole_blur_cut_to_the_tile() {
        let src = noise(37, 23, true);
        let mut scratch = BlurScratch::new();
        let mut blur = |x: usize, y: usize, width: usize, height: usize| {
            let mut out = Vec::new();
            let crop = Rect {
                x: x as i32,
                y: y as i32,
                width: width as u32,
                height: height as u32,
            };
            frosted_backdrop_append(&mut scratch, &src, crop, 4.8, &mut out);
            out
        };
        let whole = blur(0, 0, 37, 23);
        let tile = blur(16, 16, 16, 7);
        for row in 0..7 {
            assert_eq!(
                tile[row * 16 * 4..][..16 * 4],
                whole[((16 + row) * 37 + 16) * 4..][..16 * 4]
            );
        }
    }
}
