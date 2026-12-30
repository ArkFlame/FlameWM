//! Benchmarks for the CPU stages around the backdrop blur: downscale, upscale, word packing.

use std::hint::black_box;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// A taskbar-sized strip, a start-menu-sized panel and a full 1440p surface.
const SIZES: [(u32, u32); 3] = [(1920, 48), (640, 720), (2560, 1440)];

fn image(width: u32, height: u32) -> Vec<u8> {
    (0..width as usize * height as usize * 4)
        .map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8)
        .collect()
}

/// The previous downscale: four divisions per output pixel.
fn downscale_divide(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; sw * sh * 4];
    for (sy, out_row) in out.chunks_exact_mut(sw * 4).enumerate() {
        let (y0, y1) = (sy * f, ((sy + 1) * f).min(h));
        for (sx, dst) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x0, x1) = (sx * f, ((sx + 1) * f).min(w));
            let mut sum = [0u32; 4];
            for y in y0..y1 {
                for px in rgba[(y * w + x0) * 4..(y * w + x1) * 4].as_chunks::<4>().0 {
                    for (total, value) in sum.iter_mut().zip(px) {
                        *total += u32::from(*value);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            for (out_px, total) in dst.iter_mut().zip(sum) {
                *out_px = (total / count) as u8;
            }
        }
    }
    out
}

/// Sums each source row into one accumulator line, then divides once per output row.
fn downscale_row_accumulate(rgba: &[u8], w: usize, h: usize, f: usize) -> Vec<u8> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0u8; sw * sh * 4];
    let mut sums = vec![0u32; sw * 4];
    for (sy, out_row) in out.chunks_exact_mut(sw * 4).enumerate() {
        let (y0, y1) = (sy * f, ((sy + 1) * f).min(h));
        sums.fill(0);
        for row in rgba[y0 * w * 4..y1 * w * 4].chunks_exact(w * 4) {
            for (slot, block) in sums
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(row.chunks(f * 4))
            {
                for px in block.as_chunks::<4>().0 {
                    for (total, value) in slot.iter_mut().zip(px) {
                        *total += u32::from(*value);
                    }
                }
            }
        }
        for (sx, (dst, slot)) in out_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(sums.as_chunks::<4>().0)
            .enumerate()
        {
            let count = ((y1 - y0) * (((sx + 1) * f).min(w) - sx * f)) as u32;
            for (out_px, total) in dst.iter_mut().zip(slot) {
                *out_px = (total / count) as u8;
            }
        }
    }
    out
}

/// Upscale with no retained lines: every output pixel blends its four source pixels.
fn upscale_per_pixel(small: &[u8], sw: u32, sh: u32, width: u32, height: u32) -> Vec<u32> {
    let cols = bilinear_taps(sw, width);
    let stride = sw as usize * 4;
    let mut words = Vec::with_capacity(width as usize * height as usize);
    for (r0, r1, wy) in bilinear_taps(sh, height) {
        let top = &small[r0 * stride..(r0 + 1) * stride];
        let bottom = &small[r1 * stride..(r1 + 1) * stride];
        words.extend(cols.iter().map(|&(a, b, wx)| {
            let blend = |channel: usize| {
                let t = u32::from(top[a * 4 + channel]) * (256 - wx)
                    + u32::from(top[b * 4 + channel]) * wx;
                let u = u32::from(bottom[a * 4 + channel]) * (256 - wx)
                    + u32::from(bottom[b * 4 + channel]) * wx;
                (t * (256 - wy) + u * wy + (1 << 15)) >> 16
            };
            0xff00_0000 | (blend(0) << 16) | (blend(1) << 8) | blend(2)
        }));
    }
    words
}

/// The previous word packing: push into a pre-sized buffer.
fn words_push(rgba: &[u8]) -> Vec<u32> {
    let mut words = Vec::with_capacity(rgba.len() / 4);
    for p in rgba.as_chunks::<4>().0 {
        words
            .push(0xff00_0000 | (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]));
    }
    words
}

fn words_from_be(rgba: &[u8]) -> Vec<u32> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|p| 0xff00_0000 | (u32::from_be_bytes(*p) >> 8))
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_blur_downscale() {
    let f = BLUR_DOWNSCALE as usize;
    for (w, h) in SIZES {
        let rgba = image(w, h);
        let (wu, hu) = (w as usize, h as usize);
        let scale = wu * hu;
        harness::bench("blur_downscale", "current", scale, || {
            black_box(box_downscale(black_box(&rgba), w, h, BLUR_DOWNSCALE));
        });
        harness::bench("blur_downscale", "divide", scale, || {
            black_box(downscale_divide(black_box(&rgba), wu, hu, f));
        });
        harness::bench("blur_downscale", "row_accumulate", scale, || {
            black_box(downscale_row_accumulate(black_box(&rgba), wu, hu, f));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blur_upscale() {
    for (w, h) in SIZES {
        let (small, sw, sh) = box_downscale(&image(w, h), w, h, BLUR_DOWNSCALE);
        let scale = w as usize * h as usize;
        harness::bench("blur_upscale", "current", scale, || {
            black_box(bilinear_argb_words(black_box(&small), sw, sh, w, h));
        });
        harness::bench("blur_upscale", "per_pixel", scale, || {
            black_box(upscale_per_pixel(black_box(&small), sw, sh, w, h));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blur_words() {
    for (w, h) in SIZES {
        let rgba = image(w, h);
        let scale = w as usize * h as usize;
        harness::bench("blur_words", "current", scale, || {
            black_box(opaque_argb_words(black_box(&rgba)));
        });
        harness::bench("blur_words", "push", scale, || {
            black_box(words_push(black_box(&rgba)));
        });
        harness::bench("blur_words", "from_be_bytes", scale, || {
            black_box(words_from_be(black_box(&rgba)));
        });
    }
}
