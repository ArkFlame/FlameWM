//! Decode, scale, composition and blur benchmarks (`scripts/bench-areas`).
//!
#![allow(
    clippy::type_complexity,
    clippy::needless_range_loop,
    clippy::chunks_exact_to_as_chunks
)] // bench scaffolding

use std::hint::black_box;

use crate::blur::{
    BlurScratch, Rect, frosted_backdrop_append, frosted_backdrop_with, gaussian_blur_rgba_with,
};
use crate::scale::{ScaleFilter, scale_rgba};
use crate::wallpaper::{WallpaperFit, compose_region};
use crate::{RgbaImage, rgba8_fully_opaque, unpremultiply_swapped_in_place};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn noise(len: usize) -> Vec<u8> {
    let mut seed = 0x2545_f491_u32;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as u8
        })
        .collect()
}

fn image(width: u32, height: u32, opaque: bool) -> RgbaImage {
    let mut pixels = noise(width as usize * height as usize * 4);
    if opaque {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    RgbaImage {
        width,
        height,
        pixels,
    }
}

/// Integer box filter for exact-ratio opaque downscales.
fn box_integer(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let (sw, dw) = (source.width as usize, source.width as usize / factor);
    let dh = source.height as usize / factor;
    let area = (factor * factor) as u32;
    let mut out = vec![0u8; dw * dh * 4];
    let mut acc = vec![0u32; dw * 4];
    for (y, row_out) in out.chunks_exact_mut(dw * 4).enumerate() {
        acc.fill(0);
        for row in y * factor..(y + 1) * factor {
            let line = &source.pixels[row * sw * 4..][..dw * factor * 4];
            for (cell, block) in acc
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(line.chunks_exact(factor * 4))
            {
                for pixel in block.as_chunks::<4>().0 {
                    for c in 0..4 {
                        cell[c] += u32::from(pixel[c]);
                    }
                }
            }
        }
        for (out, sum) in row_out.iter_mut().zip(&acc) {
            *out = ((sum + area / 2) / area) as u8;
        }
    }
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_area_downscale() {
    for (sw, sh, factor) in [(512u32, 512u32, 4u32), (1920, 1080, 4), (3840, 2160, 2)] {
        let source = image(sw, sh, true);
        let (dw, dh) = (sw / factor, sh / factor);
        let scale = (sw * sh) as usize;
        for (name, filter) in [
            ("current_area", ScaleFilter::Area),
            ("nearest", ScaleFilter::Nearest),
        ] {
            harness::bench("image_area_downscale", name, scale, || {
                black_box(scale_rgba(black_box(&source), dw, dh, filter));
            });
        }
        harness::bench("image_area_downscale", "integer_box", scale, || {
            black_box(box_integer(black_box(&source), factor as usize));
        });
        harness::bench("image_area_downscale", "halving_passes", scale, || {
            let mut level = source.clone();
            while level.width > dw {
                level = RgbaImage {
                    width: level.width / 2,
                    height: level.height / 2,
                    pixels: box_integer(&level, 2),
                };
            }
            black_box(level);
        });
    }
}

/// Bilinear upscale candidates: tight RGBA8 in, `width x height` out.
type Upscale = fn(&RgbaImage, usize, usize) -> Vec<u8>;

/// First and second source index plus the weight of the second, as `scale_bilinear` maps them.
fn tap(destination: usize, source: usize, target: usize) -> (usize, usize, f32) {
    let ratio = source as f32 / target as f32;
    let at = (destination as f32 + 0.5) * ratio - 0.5;
    let first = at.floor().max(0.0) as usize;
    (
        first,
        (first + 1).min(source - 1),
        (at - first as f32).clamp(0.0, 1.0),
    )
}

fn fixed_tap(destination: usize, source: usize, target: usize) -> (usize, usize, u32) {
    let (first, second, weight) = tap(destination, source, target);
    (first, second, (weight * 256.0).round() as u32)
}

fn source_row(source: &RgbaImage, y: usize) -> &[u8] {
    let stride = source.width as usize * 4;
    &source.pixels[y * stride..][..stride]
}

fn up_current(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    scale_rgba(source, width as u32, height as u32, ScaleFilter::Bilinear)
        .map_or_else(Vec::new, |image| image.pixels)
}

fn up_weights_per_pixel(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let (sw, sh) = (source.width as usize, source.height as usize);
    let mut out = vec![0u8; width * height * 4];
    for (y, line) in out.chunks_exact_mut(width * 4).enumerate() {
        for (x, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x0, x1, fx) = tap(x, sw, width);
            let (y0, y1, fy) = tap(y, sh, height);
            let (top, bottom) = (source_row(source, y0), source_row(source, y1));
            for c in 0..4 {
                let value = f32::from(top[x0 * 4 + c]) * (1.0 - fx) * (1.0 - fy)
                    + f32::from(top[x1 * 4 + c]) * fx * (1.0 - fy)
                    + f32::from(bottom[x0 * 4 + c]) * (1.0 - fx) * fy
                    + f32::from(bottom[x1 * 4 + c]) * fx * fy;
                pixel[c] = value.round() as u8;
            }
        }
    }
    out
}

fn up_float_lerp(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let columns: Vec<_> = (0..width)
        .map(|x| tap(x, source.width as usize, width))
        .collect();
    let mut out = vec![0u8; width * height * 4];
    for (y, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let (y0, y1, fy) = tap(y, source.height as usize, height);
        let (top, bottom) = (source_row(source, y0), source_row(source, y1));
        for (pixel, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for c in 0..4 {
                let a = f32::from(top[x0 * 4 + c]);
                let b = f32::from(top[x1 * 4 + c]);
                let d = f32::from(bottom[x0 * 4 + c]);
                let e = f32::from(bottom[x1 * 4 + c]);
                let upper = a + (b - a) * fx;
                let lower = d + (e - d) * fx;
                pixel[c] = (upper + (lower - upper) * fy + 0.5) as u8;
            }
        }
    }
    out
}

/// Fixed-point rows `first..` of the output, four source taps per channel.
fn fixed_rows(source: &RgbaImage, width: usize, height: usize, first: usize, out: &mut [u8]) {
    let columns: Vec<_> = (0..width)
        .map(|x| fixed_tap(x, source.width as usize, width))
        .collect();
    for (index, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let (y0, y1, fy) = fixed_tap(first + index, source.height as usize, height);
        let (top, bottom) = (source_row(source, y0), source_row(source, y1));
        for (pixel, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for c in 0..4 {
                let upper =
                    u32::from(top[x0 * 4 + c]) * (256 - fx) + u32::from(top[x1 * 4 + c]) * fx;
                let lower =
                    u32::from(bottom[x0 * 4 + c]) * (256 - fx) + u32::from(bottom[x1 * 4 + c]) * fx;
                pixel[c] = ((upper * (256 - fy) + lower * fy + 32768) >> 16) as u8;
            }
        }
    }
}

fn up_fixed8(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    fixed_rows(source, width, height, 0, &mut out);
    out
}

fn up_fixed8_threads4(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    let rows = height.div_ceil(4);
    std::thread::scope(|scope| {
        for (index, part) in out.chunks_mut(rows * width * 4).enumerate() {
            scope.spawn(move || fixed_rows(source, width, height, index * rows, part));
        }
    });
    out
}

/// Horizontal pass kept as `value * 256` rows; two are cached because upscaling reuses them.
fn up_two_pass_cached(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let columns: Vec<_> = (0..width)
        .map(|x| fixed_tap(x, source.width as usize, width))
        .collect();
    let horizontal = |y: usize, into: &mut [u16]| {
        let row = source_row(source, y);
        for (pixel, &(x0, x1, fx)) in into.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for c in 0..4 {
                pixel[c] = (u32::from(row[x0 * 4 + c]) * (256 - fx)
                    + u32::from(row[x1 * 4 + c]) * fx) as u16;
            }
        }
    };
    let mut rows = [vec![0u16; width * 4], vec![0u16; width * 4]];
    let mut held = [usize::MAX; 2];
    let mut out = vec![0u8; width * height * 4];
    for (y, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let (y0, y1, fy) = fixed_tap(y, source.height as usize, height);
        // Neighbouring source rows differ in parity, so each keeps its own slot.
        for wanted in [y0, y1] {
            let slot = wanted & 1;
            if held[slot] != wanted {
                horizontal(wanted, &mut rows[slot]);
                held[slot] = wanted;
            }
        }
        for ((out, &a), &b) in line.iter_mut().zip(&rows[y0 & 1]).zip(&rows[y1 & 1]) {
            *out = ((u32::from(a) * (256 - fy) + u32::from(b) * fy + 32768) >> 16) as u8;
        }
    }
    out
}

/// Vertical blend of the two source rows first, then the horizontal taps.
fn up_vertical_first(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let columns: Vec<_> = (0..width)
        .map(|x| fixed_tap(x, source.width as usize, width))
        .collect();
    let mut blended = vec![0u16; source.width as usize * 4];
    let mut out = vec![0u8; width * height * 4];
    for (y, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let (y0, y1, fy) = fixed_tap(y, source.height as usize, height);
        for ((value, &a), &b) in blended
            .iter_mut()
            .zip(source_row(source, y0))
            .zip(source_row(source, y1))
        {
            *value = (u32::from(a) * (256 - fy) + u32::from(b) * fy) as u16;
        }
        for (pixel, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for c in 0..4 {
                let value = u32::from(blended[x0 * 4 + c]) * (256 - fx)
                    + u32::from(blended[x1 * 4 + c]) * fx;
                pixel[c] = ((value + 32768) >> 16) as u8;
            }
        }
    }
    out
}

/// Two channels per 16-bit lane pair, rounding after each axis.
fn up_swar(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    const LOW: u32 = 0x00ff_00ff;
    let lerp = |a: u32, b: u32, w: u32| {
        let even = (((a & LOW) * (256 - w) + (b & LOW) * w + 0x0080_0080) >> 8) & LOW;
        let odd = (((a >> 8) & LOW) * (256 - w) + ((b >> 8) & LOW) * w + 0x0080_0080) & !LOW;
        even | odd
    };
    let columns: Vec<_> = (0..width)
        .map(|x| fixed_tap(x, source.width as usize, width))
        .collect();
    let mut out = vec![0u8; width * height * 4];
    for (y, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let (y0, y1, fy) = fixed_tap(y, source.height as usize, height);
        let top = source_row(source, y0).as_chunks::<4>().0;
        let bottom = source_row(source, y1).as_chunks::<4>().0;
        for (pixel, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let word = |p: [u8; 4]| u32::from_le_bytes(p);
            let upper = lerp(word(top[x0]), word(top[x1]), fx);
            let lower = lerp(word(bottom[x0]), word(bottom[x1]), fx);
            *pixel = lerp(upper, lower, fy).to_le_bytes();
        }
    }
    out
}

/// Products of every weight and byte looked up instead of multiplied.
fn up_weight_lut(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    static PRODUCTS: std::sync::LazyLock<Vec<u32>> = std::sync::LazyLock::new(|| {
        (0..=256_u32)
            .flat_map(|w| (0..256_u32).map(move |v| w * v))
            .collect()
    });
    let table: &[u32] = &PRODUCTS;
    let row_of = |w: u32| &table[w as usize * 256..][..256];
    let columns: Vec<_> = (0..width)
        .map(|x| fixed_tap(x, source.width as usize, width))
        .collect();
    let mut out = vec![0u8; width * height * 4];
    for (y, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let (y0, y1, fy) = fixed_tap(y, source.height as usize, height);
        let (top, bottom) = (source_row(source, y0), source_row(source, y1));
        for (pixel, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let (left, right) = (row_of(256 - fx), row_of(fx));
            for c in 0..4 {
                let upper =
                    left[usize::from(top[x0 * 4 + c])] + right[usize::from(top[x1 * 4 + c])];
                let lower =
                    left[usize::from(bottom[x0 * 4 + c])] + right[usize::from(bottom[x1 * 4 + c])];
                pixel[c] = ((upper * (256 - fy) + lower * fy + 32768) >> 16) as u8;
            }
        }
    }
    out
}

fn up_float_threads4(source: &RgbaImage, width: usize, height: usize) -> Vec<u8> {
    let columns: Vec<_> = (0..width)
        .map(|x| tap(x, source.width as usize, width))
        .collect();
    let columns = &columns;
    let mut out = vec![0u8; width * height * 4];
    let rows = height.div_ceil(4);
    std::thread::scope(|scope| {
        for (index, part) in out.chunks_mut(rows * width * 4).enumerate() {
            scope.spawn(move || {
                for (offset, line) in part.chunks_exact_mut(width * 4).enumerate() {
                    let y = index * rows + offset;
                    let (y0, y1, fy) = tap(y, source.height as usize, height);
                    let (top, bottom) = (source_row(source, y0), source_row(source, y1));
                    for (pixel, &(x0, x1, fx)) in
                        line.as_chunks_mut::<4>().0.iter_mut().zip(columns)
                    {
                        for c in 0..4 {
                            let value = f32::from(top[x0 * 4 + c]) * (1.0 - fx) * (1.0 - fy)
                                + f32::from(top[x1 * 4 + c]) * fx * (1.0 - fy)
                                + f32::from(bottom[x0 * 4 + c]) * (1.0 - fx) * fy
                                + f32::from(bottom[x1 * 4 + c]) * fx * fy;
                            pixel[c] = value.round() as u8;
                        }
                    }
                }
            });
        }
    });
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_upscale() {
    // The number is the largest per-byte difference from the float reference a candidate may show.
    let variants: [(&str, Upscale, u8); 10] = [
        ("current", up_current, 2),
        // The float implementation production used before, and the reference.
        ("float_four_weights", up_weights_per_pixel, 0),
        ("float_lerp", up_float_lerp, 1),
        ("float_threads4", up_float_threads4, 0),
        ("fixed8", up_fixed8, 2),
        ("fixed8_threads4", up_fixed8_threads4, 2),
        ("fixed8_two_pass_cached", up_two_pass_cached, 2),
        ("fixed8_vertical_first", up_vertical_first, 2),
        ("fixed8_swar", up_swar, 3),
        ("fixed8_weight_lut", up_weight_lut, 2),
    ];
    // 125%: 1536x864 to 1920x1080 and 2048x1152 to 2560x1440, plus a small icon.
    for (sw, sh) in [(48u32, 48u32), (1536, 864), (2048, 1152)] {
        let (dw, dh) = (sw as usize * 5 / 4, sh as usize * 5 / 4);
        let source = image(sw, sh, true);
        let expected = up_weights_per_pixel(&source, dw, dh);
        for (name, scale_up, tolerance) in variants {
            let got = scale_up(&source, dw, dh);
            assert_eq!(got.len(), expected.len(), "{name}");
            let worst = got.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(tolerance), "{name} differs by {worst:?}");
            harness::bench("image_upscale_125", name, dw * dh, || {
                black_box(scale_up(black_box(&source), dw, dh));
            });
        }
        harness::bench(
            "image_upscale_125",
            "nearest_quality_bound",
            dw * dh,
            || {
                black_box(scale_rgba(
                    black_box(&source),
                    dw as u32,
                    dh as u32,
                    ScaleFilter::Nearest,
                ));
            },
        );
    }
}

fn unpremultiply_table(pixels: &mut [u8], table: &[u8]) {
    for rgba in pixels.as_chunks_mut::<4>().0 {
        let base = usize::from(rgba[3]) * 256;
        for c in 0..3 {
            rgba[c] = table[base + usize::from(rgba[c])];
        }
    }
}

fn unpremultiply_magic(pixels: &mut [u8], magic: &[u64; 256]) {
    for rgba in pixels.as_chunks_mut::<4>().0 {
        let a = u64::from(rgba[3]);
        if a == 0 {
            rgba.copy_from_slice(&[0, 0, 0, 0]);
        } else if a != 255 {
            let m = magic[a as usize];
            for c in 0..3 {
                rgba[c] = (((u64::from(rgba[c]) * 255 + a / 2) * m) >> 24).min(255) as u8;
            }
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_unpremultiply() {
    let mut table = vec![0u8; 256 * 256];
    let mut magic = [0u64; 256];
    for a in 1..256usize {
        magic[a] = (1u64 << 24).div_ceil(a as u64);
        for c in 0..256usize {
            table[a * 256 + c] = ((c * 255 + a / 2) / a).min(255) as u8;
        }
    }
    for side in [64u32, 1024] {
        for (area, mostly_solid) in [("unpremultiply_mixed", false), ("unpremultiply_icon", true)] {
            let mut source = noise(side as usize * side as usize * 4);
            if mostly_solid {
                for (index, pixel) in source.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    if index % 16 != 0 {
                        pixel[3] = if (index / 64) % 2 == 0 { 0 } else { 255 };
                    }
                }
            }
            let mut work = source.clone();
            let scale = (side * side) as usize;
            harness::bench(area, "current", scale, || {
                work.copy_from_slice(&source);
                unpremultiply_swapped_in_place(black_box(&mut work));
            });
            harness::bench(area, "table_64k", scale, || {
                work.copy_from_slice(&source);
                unpremultiply_table(black_box(&mut work), &table);
            });
            harness::bench(area, "reciprocal", scale, || {
                work.copy_from_slice(&source);
                unpremultiply_magic(black_box(&mut work), &magic);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_rgb_to_rgba() {
    for (w, h) in [(256u32, 256u32), (3840, 2160)] {
        let rgb = noise(w as usize * h as usize * 3);
        let scale = (w * h) as usize;
        harness::bench("rgb_to_rgba", "current", scale, || {
            black_box(RgbaImage::from_rgb8_opaque(w, h, black_box(&rgb)));
        });
        harness::bench("rgb_to_rgba", "zero_then_zip", scale, || {
            let mut out = vec![0u8; scale * 4];
            for (dst, src) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgb.as_chunks::<3>().0)
            {
                *dst = [src[0], src[1], src[2], 255];
            }
            black_box(out);
        });
        harness::bench("rgb_to_rgba", "extend_from_slice", scale, || {
            let mut out = Vec::with_capacity(scale * 4);
            for src in rgb.as_chunks::<3>().0 {
                out.extend_from_slice(&[src[0], src[1], src[2], 255]);
            }
            black_box(out);
        });
        harness::bench("rgb_to_rgba", "u32_overlap_load", scale, || {
            let mut out = vec![0u8; scale * 4];
            let body = scale - 1;
            for (index, dst) in out.as_chunks_mut::<4>().0.iter_mut().take(body).enumerate() {
                let at = index * 3;
                let word = u32::from_le_bytes([rgb[at], rgb[at + 1], rgb[at + 2], rgb[at + 3]]);
                *dst = (word | 0xff00_0000).to_le_bytes();
            }
            let tail = &rgb[body * 3..];
            out[body * 4..].copy_from_slice(&[tail[0], tail[1], tail[2], 255]);
            black_box(out);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_opaque_check() {
    for (w, h) in [(64u32, 64u32), (1920, 1080), (3840, 2160)] {
        let source = image(w, h, true);
        let scale = (w * h) as usize;
        harness::bench("opaque_check", "current_chunk64", scale, || {
            black_box(rgba8_fully_opaque(black_box(&source.pixels)));
        });
        harness::bench("opaque_check", "old_per_pixel_all", scale, || {
            let pixels = black_box(&source.pixels);
            black_box(pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        });
        harness::bench("opaque_check", "full_fold", scale, || {
            let pixels = black_box(&source.pixels);
            black_box(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .fold(255u8, |a, p| a & p[3])
                    == 255,
            );
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_wallpaper_compose() {
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let natural = image(w, h, true);
        let scale = (w * h) as usize;
        let rect = (0, 0, w, h);
        for (name, fit) in [
            ("current_1to1_fill", WallpaperFit::Fill),
            ("current_1to1_tile", WallpaperFit::Tile),
        ] {
            harness::bench("wallpaper_compose", name, scale, || {
                black_box(compose_region(black_box(&natural), w, h, fit, rect));
            });
        }
        harness::bench("wallpaper_compose", "row_copy_1to1", scale, || {
            let mut out = Vec::with_capacity(scale * 4);
            for row in natural.pixels.chunks_exact(w as usize * 4) {
                out.extend_from_slice(row);
            }
            black_box(out);
        });
        let small = image(w / 2, h / 2, true);
        harness::bench("wallpaper_compose", "current_scaled_fill", scale, || {
            black_box(compose_region(
                black_box(&small),
                w,
                h,
                WallpaperFit::Fill,
                rect,
            ));
        });
        harness::bench("wallpaper_compose", "scale_rgba_bilinear", scale, || {
            black_box(scale_rgba(black_box(&small), w, h, ScaleFilter::Bilinear));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_blur() {
    for (w, h) in [(320u32, 240u32), (1920, 1080)] {
        let source = image(w, h, true);
        let mut work = source.pixels.clone();
        let scale = (w * h) as usize;
        for (name, radius) in [
            ("current_r4_full", 4.0),
            ("current_r10_half", 10.0),
            ("current_r32_quarter", 32.0),
        ] {
            let mut scratch = BlurScratch::new();
            harness::bench("blur", name, scale, || {
                work.copy_from_slice(&source.pixels);
                black_box(gaussian_blur_rgba_with(&mut scratch, &mut work, w, h, radius).ok());
            });
        }
        harness::bench("blur", "r32_fresh_scratch", scale, || {
            work.copy_from_slice(&source.pixels);
            black_box(gaussian_blur_rgba_with(&mut BlurScratch::new(), &mut work, w, h, 32.0).ok());
        });
        let mut scratch = BlurScratch::new();
        harness::bench(
            "blur",
            "r32_nearest_quarter_then_full_kernel",
            scale,
            || {
                let small = scale_rgba(&source, w / 4, h / 4, ScaleFilter::Nearest);
                if let Some(mut small) = small {
                    black_box(
                        gaussian_blur_rgba_with(&mut scratch, &mut small.pixels, w / 4, h / 4, 6.0)
                            .ok(),
                    );
                    black_box(scale_rgba(&small, w, h, ScaleFilter::Bilinear));
                }
            },
        );
        let crop = Rect {
            x: 16,
            y: 16,
            width: 320,
            height: 48,
        };
        let mut scratch = BlurScratch::new();
        harness::bench("frosted_backdrop", "current_reused_scratch", scale, || {
            black_box(frosted_backdrop_with(
                &mut scratch,
                black_box(&source),
                crop,
                24.0,
                Some([0, 0, 0, 96]),
            ));
        });
        harness::bench("frosted_backdrop", "fresh_scratch", scale, || {
            black_box(frosted_backdrop_with(
                &mut BlurScratch::new(),
                black_box(&source),
                crop,
                24.0,
                Some([0, 0, 0, 96]),
            ));
        });
        // The compositor's desktop tile: opaque source, full-resolution radius.
        let mut opaque = source.clone();
        for pixel in opaque.pixels.as_chunks_mut::<4>().0 {
            pixel[3] = u8::MAX;
        }
        let tile = Rect {
            x: 16,
            y: 16,
            width: 64,
            height: 64,
        };
        let mut out = Vec::new();
        harness::bench("backdrop_tile", "float", scale, || {
            black_box(frosted_backdrop_with(
                &mut scratch,
                black_box(&opaque),
                tile,
                4.8,
                None,
            ));
        });
        harness::bench("backdrop_tile", "integer_opaque", scale, || {
            out.clear();
            frosted_backdrop_append(&mut scratch, black_box(&opaque), tile, 4.8, &mut out);
            black_box(&out);
        });
    }
}

/// Exact-ratio area downscale of an opaque image: `(source, factor)` to tight RGBA8.
type Shrink = fn(&RgbaImage, usize) -> Vec<u8>;

fn down_current(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let f = factor as u32;
    scale_rgba(
        source,
        source.width / f,
        source.height / f,
        ScaleFilter::Area,
    )
    .map_or_else(Vec::new, |image| image.pixels)
}

fn down_float_taps(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let (w, h) = (source.width / factor as u32, source.height / factor as u32);
    let mut out = vec![0u8; down_len(source, factor)];
    crate::scale::scale_area(source, w, h, &mut out);
    out
}

/// Per output pixel, rows `first..` of the output.
fn down_rows(source: &RgbaImage, factor: usize, first: usize, out: &mut [u8]) {
    let sw = source.width as usize;
    let dw = sw / factor;
    let area = (factor * factor) as u32;
    for (index, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % dw, first + index / dw);
        let mut sum = [0u32; 4];
        for row in y * factor..(y + 1) * factor {
            let block = &source.pixels[(row * sw + x * factor) * 4..][..factor * 4];
            for p in block.as_chunks::<4>().0 {
                for c in 0..4 {
                    sum[c] += u32::from(p[c]);
                }
            }
        }
        *pixel = sum.map(|s| ((s + area / 2) / area) as u8);
    }
}

fn down_len(source: &RgbaImage, factor: usize) -> usize {
    (source.width as usize / factor) * (source.height as usize / factor) * 4
}

fn down_per_pixel(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let mut out = vec![0u8; down_len(source, factor)];
    down_rows(source, factor, 0, &mut out);
    out
}

fn down_threads4(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let mut out = vec![0u8; down_len(source, factor)];
    let dw = source.width as usize / factor;
    let rows = (source.height as usize / factor).div_ceil(4);
    std::thread::scope(|scope| {
        for (index, part) in out.chunks_mut(rows * dw * 4).enumerate() {
            scope.spawn(move || down_rows(source, factor, index * rows, part));
        }
    });
    out
}

fn down_u64_lanes(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let sw = source.width as usize;
    let dw = sw / factor;
    let area = (factor * factor) as u64;
    let mut out = vec![0u8; down_len(source, factor)];
    for (index, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % dw, index / dw);
        let mut sum = 0u64;
        for row in y * factor..(y + 1) * factor {
            let block = &source.pixels[(row * sw + x * factor) * 4..][..factor * 4];
            for p in block.as_chunks::<4>().0 {
                let w = u64::from(u32::from_le_bytes(*p));
                sum +=
                    (w & 0xff) | ((w & 0xff00) << 8) | ((w & 0xff_0000) << 16) | ((w >> 24) << 48);
            }
        }
        *pixel = std::array::from_fn(|c| ((((sum >> (16 * c)) & 0xffff) + area / 2) / area) as u8);
    }
    out
}

fn down_row_u16(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let sw = source.width as usize;
    let dw = sw / factor;
    let shift = (factor * factor).trailing_zeros();
    let half = 1u16 << (shift - 1);
    let mut out = vec![0u8; down_len(source, factor)];
    let mut acc = vec![0u16; sw * 4];
    for (y, line) in out.chunks_exact_mut(dw * 4).enumerate() {
        acc.fill(0);
        for row in y * factor..(y + 1) * factor {
            for (a, &b) in acc.iter_mut().zip(&source.pixels[row * sw * 4..][..sw * 4]) {
                *a += u16::from(b);
            }
        }
        for (pixel, block) in line
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(acc.chunks_exact(factor * 4))
        {
            for c in 0..4 {
                let sum: u16 = block.iter().skip(c).step_by(4).sum();
                pixel[c] = ((sum + half) >> shift) as u8;
            }
        }
    }
    out
}

fn down_two_pass(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let (sw, sh) = (source.width as usize, source.height as usize);
    let (dw, dh) = (sw / factor, sh / factor);
    let area = (factor * factor) as u32;
    let mut narrow = Vec::with_capacity(dw * sh * 4);
    for line in source.pixels.chunks_exact(sw * 4) {
        for block in line.chunks_exact(factor * 4) {
            for c in 0..4 {
                narrow.push(
                    block
                        .iter()
                        .skip(c)
                        .step_by(4)
                        .map(|&v| u32::from(v))
                        .sum::<u32>(),
                );
            }
        }
    }
    let mut out = vec![0u8; dw * dh * 4];
    for (index, byte) in out.iter_mut().enumerate() {
        let (y, x) = (index / (dw * 4), index % (dw * 4));
        let sum: u32 = (y * factor..(y + 1) * factor)
            .map(|row| narrow[row * dw * 4 + x])
            .sum();
        *byte = ((sum + area / 2) / area) as u8;
    }
    out
}

fn down_integral(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let (sw, sh) = (source.width as usize, source.height as usize);
    let (dw, dh) = (sw / factor, sh / factor);
    let area = (factor * factor) as u32;
    let stride = (sw + 1) * 4;
    let mut table = vec![0u32; stride * (sh + 1)];
    for y in 0..sh {
        let mut run = [0u32; 4];
        for x in 0..sw {
            for c in 0..4 {
                run[c] = run[c].wrapping_add(u32::from(source.pixels[(y * sw + x) * 4 + c]));
                table[(y + 1) * stride + (x + 1) * 4 + c] =
                    table[y * stride + (x + 1) * 4 + c].wrapping_add(run[c]);
            }
        }
    }
    let mut out = vec![0u8; dw * dh * 4];
    for (index, byte) in out.iter_mut().enumerate() {
        let (y, x, c) = (index / (dw * 4), index % (dw * 4) / 4, index % 4);
        let at = |row: usize, col: usize| table[row * factor * stride + col * factor * 4 + c];
        let sum = at(y + 1, x + 1)
            .wrapping_sub(at(y, x + 1))
            .wrapping_sub(at(y + 1, x))
            .wrapping_add(at(y, x));
        *byte = ((sum + area / 2) / area) as u8;
    }
    out
}

fn down_area_pixel(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let dw = source.width as usize / factor;
    let weights = vec![1.0 / factor as f32; factor];
    let mut out = vec![0u8; down_len(source, factor)];
    for (index, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *pixel = crate::scale::area_pixel(
            source,
            (index % dw * factor, &weights),
            (index / dw * factor, &weights),
        );
    }
    out
}

fn down_float_box(source: &RgbaImage, factor: usize) -> Vec<u8> {
    let sw = source.width as usize;
    let dw = sw / factor;
    let inverse = 1.0 / (factor * factor) as f32;
    let mut out = vec![0u8; down_len(source, factor)];
    for (index, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % dw, index / dw);
        let mut sum = [0f32; 4];
        for row in y * factor..(y + 1) * factor {
            let block = &source.pixels[(row * sw + x * factor) * 4..][..factor * 4];
            for p in block.as_chunks::<4>().0 {
                for c in 0..4 {
                    sum[c] += f32::from(p[c]);
                }
            }
        }
        *pixel = sum.map(|s| (s * inverse).round() as u8);
    }
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_area_downscale_variants() {
    let variants: [(&str, Shrink); 11] = [
        ("current", down_current),
        ("float_taps", down_float_taps),
        ("integer_box", box_integer),
        ("per_pixel_box", down_per_pixel),
        ("threads4_box", down_threads4),
        ("u64_lanes", down_u64_lanes),
        ("row_accumulate_u16", down_row_u16),
        ("two_pass_sums", down_two_pass),
        ("integral_image", down_integral),
        ("area_pixel_fixed_weights", down_area_pixel),
        ("float_box", down_float_box),
    ];
    for (sw, sh, factor) in [(512u32, 512u32, 4usize), (1920, 1080, 4), (3840, 2160, 2)] {
        let source = image(sw, sh, true);
        let expected = down_current(&source, factor);
        for (name, shrink) in variants {
            assert!(shrink(&source, factor) == expected, "{name} {sw}x{sh}");
            harness::bench("image_area_downscale", name, (sw * sh) as usize, || {
                black_box(shrink(black_box(&source), factor));
            });
        }
    }
}

type Expand = fn(&[u8], u32, u32) -> Vec<u8>;

fn rgb_current(rgb: &[u8], w: u32, h: u32) -> Vec<u8> {
    RgbaImage::from_rgb8_opaque(w, h, rgb).map_or_else(Vec::new, |image| image.pixels)
}

fn rgb_zip(src: &[u8], dst: &mut [u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<3>().0)
    {
        *d = [s[0], s[1], s[2], 255];
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_rgb_to_rgba_variants() {
    let variants: [(&str, Expand); 10] = [
        ("current", rgb_current),
        ("zero_then_zip", |rgb, _, _| {
            let mut out = vec![0u8; rgb.len() / 3 * 4];
            rgb_zip(rgb, &mut out);
            out
        }),
        ("extend_from_slice", |rgb, _, _| {
            let mut out = Vec::with_capacity(rgb.len() / 3 * 4);
            for s in rgb.as_chunks::<3>().0 {
                out.extend_from_slice(&[s[0], s[1], s[2], 255]);
            }
            out
        }),
        ("push_per_byte", |rgb, _, _| {
            let mut out = Vec::with_capacity(rgb.len() / 3 * 4);
            for s in rgb.as_chunks::<3>().0 {
                for &byte in s {
                    out.push(byte);
                }
                out.push(255);
            }
            out
        }),
        ("opaque_fill_then_rgb", |rgb, _, _| {
            let mut out = vec![255u8; rgb.len() / 3 * 4];
            for (d, s) in out.chunks_exact_mut(4).zip(rgb.chunks_exact(3)) {
                d[..3].copy_from_slice(s);
            }
            out
        }),
        ("index_math", |rgb, _, _| {
            (0..rgb.len() / 3 * 4)
                .map(|i| {
                    if i % 4 == 3 {
                        255
                    } else {
                        rgb[i / 4 * 3 + i % 4]
                    }
                })
                .collect()
        }),
        ("three_words_to_four", |rgb, _, _| {
            let mut out = vec![0u8; rgb.len() / 3 * 4];
            let (blocks, tail) = rgb.as_chunks::<12>();
            let (head, rest) = out.split_at_mut(blocks.len() * 16);
            for (d, s) in head.as_chunks_mut::<16>().0.iter_mut().zip(blocks) {
                let word = |at: usize| u32::from_le_bytes([s[at], s[at + 1], s[at + 2], s[at + 3]]);
                let (a, b, c) = (word(0), word(4), word(8));
                let pixels = [a, (a >> 24) | (b << 8), (b >> 16) | (c << 16), c >> 8];
                for (o, p) in d.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
                    *o = (p | 0xff00_0000).to_le_bytes();
                }
            }
            rgb_zip(tail, rest);
            out
        }),
        ("expand_in_place", |rgb, _, _| {
            let count = rgb.len() / 3;
            let mut out = Vec::with_capacity(count * 4);
            out.extend_from_slice(rgb);
            out.resize(count * 4, 0);
            crate::expand_rgb_to_rgba_in_place(&mut out, count);
            out
        }),
        ("threads4", |rgb, _, _| {
            let mut out = vec![0u8; rgb.len() / 3 * 4];
            let part = (rgb.len() / 3).div_ceil(4).max(1);
            std::thread::scope(|scope| {
                for (d, s) in out.chunks_mut(part * 4).zip(rgb.chunks(part * 3)) {
                    scope.spawn(move || rgb_zip(s, d));
                }
            });
            out
        }),
        ("block64_stack", |rgb, _, _| {
            let mut out = Vec::with_capacity(rgb.len() / 3 * 4);
            for block in rgb.chunks(64 * 3) {
                let mut local = [0u8; 256];
                rgb_zip(block, &mut local);
                out.extend_from_slice(&local[..block.len() / 3 * 4]);
            }
            out
        }),
    ];
    for (w, h) in [(256u32, 256u32), (3840, 2160)] {
        let rgb = noise(w as usize * h as usize * 3);
        let expected = rgb_current(&rgb, w, h);
        for (name, expand) in variants {
            assert!(expand(&rgb, w, h) == expected, "{name} {w}x{h}");
            harness::bench("rgb_to_rgba", name, (w * h) as usize, || {
                black_box(expand(black_box(&rgb), w, h));
            });
        }
    }
}

type Unpremultiply = fn(&mut [u8]);

fn un_each(pixels: &mut [u8], f: impl Fn(u8, u8) -> u8) {
    for p in pixels.as_chunks_mut::<4>().0 {
        let a = p[3];
        for c in &mut p[..3] {
            *c = f(*c, a);
        }
    }
}

fn un_divide(c: u8, a: u8) -> u8 {
    (u32::from(c) * 255 + u32::from(a) / 2)
        .checked_div(u32::from(a))
        .map_or(0, |v| v.min(255) as u8)
}

fn un_table() -> &'static [u8] {
    static TABLE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        (0..=255u8)
            .flat_map(|a| (0..=255u8).map(move |c| un_divide(c, a)))
            .collect()
    });
    &TABLE
}

fn un_magic() -> &'static [u64; 256] {
    static MAGIC: std::sync::LazyLock<[u64; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|a| {
            if a == 0 {
                0
            } else {
                (1u64 << 24).div_ceil(a as u64)
            }
        })
    });
    &MAGIC
}

fn un_opaque_blocks(pixels: &mut [u8]) {
    for block in pixels.chunks_mut(64) {
        if !rgba8_fully_opaque(block) {
            unpremultiply_swapped_in_place(block);
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_unpremultiply_variants() {
    let variants: [(&str, Unpremultiply); 11] = [
        ("current", unpremultiply_swapped_in_place),
        ("divide", |px| un_each(px, un_divide)),
        ("table_64k_flat", |px| {
            unpremultiply_table(px, un_table());
        }),
        ("reciprocal_magic", |px| unpremultiply_magic(px, un_magic())),
        ("opaque_block_skip", un_opaque_blocks),
        ("row_cached_by_alpha", |px| {
            let table = un_table();
            let (mut last, mut row) = (0u8, &table[..256]);
            for p in px.as_chunks_mut::<4>().0 {
                if p[3] != last {
                    last = p[3];
                    row = &table[usize::from(last) * 256..][..256];
                }
                for c in &mut p[..3] {
                    *c = row[usize::from(*c)];
                }
            }
        }),
        ("u32_word", |px| {
            let table = un_table();
            for p in px.as_chunks_mut::<4>().0 {
                let word = u32::from_le_bytes(*p);
                let a = word >> 24;
                if a != 255 {
                    let row = &table[a as usize * 256..][..256];
                    let at = |shift: u32| u32::from(row[(word >> shift) as u8 as usize]) << shift;
                    *p = (at(0) | at(8) | at(16) | (a << 24)).to_le_bytes();
                }
            }
        }),
        ("alpha_runs", |px| {
            let pixels = px.as_chunks_mut::<4>().0;
            let mut start = 0;
            while start < pixels.len() {
                let a = pixels[start][3];
                let end = pixels[start..]
                    .iter()
                    .position(|p| p[3] != a)
                    .map_or(pixels.len(), |n| start + n);
                if a == 0 {
                    pixels[start..end].fill([0; 4]);
                } else if a != 255 {
                    unpremultiply_swapped_in_place(pixels[start..end].as_flattened_mut());
                }
                start = end;
            }
        }),
        ("zero_and_opaque_branches", |px| {
            for p in px.as_chunks_mut::<4>().0 {
                match p[3] {
                    0 => *p = [0; 4],
                    255 => {}
                    a => {
                        for c in &mut p[..3] {
                            *c = un_divide(*c, a);
                        }
                    }
                }
            }
        }),
        ("threads4", |px| {
            let part = (px.len() / 4).div_ceil(4).max(1) * 4;
            std::thread::scope(|scope| {
                for chunk in px.chunks_mut(part) {
                    scope.spawn(move || unpremultiply_swapped_in_place(chunk));
                }
            });
        }),
        ("block_local_copy", |px| {
            for block in px.chunks_mut(256) {
                let mut local = [0u8; 256];
                local[..block.len()].copy_from_slice(block);
                unpremultiply_swapped_in_place(&mut local);
                block.copy_from_slice(&local[..block.len()]);
            }
        }),
    ];
    for side in [64u32, 1024] {
        for (area, mostly_solid) in [("unpremultiply_mixed", false), ("unpremultiply_icon", true)] {
            let mut source = noise(side as usize * side as usize * 4);
            if mostly_solid {
                for (index, pixel) in source.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    if index % 16 != 0 {
                        pixel[3] = if (index / 64) % 2 == 0 { 0 } else { 255 };
                    }
                }
            }
            let mut expected = source.clone();
            unpremultiply_swapped_in_place(&mut expected);
            let mut work = source.clone();
            for (name, run) in variants {
                work.copy_from_slice(&source);
                run(&mut work);
                assert!(work == expected, "{name} {area} {side}");
                harness::bench(area, name, (side * side) as usize, || {
                    work.copy_from_slice(&source);
                    run(black_box(&mut work));
                });
            }
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_opaque_check_variants() {
    let variants: [(&str, fn(&[u8]) -> bool); 11] = [
        ("current", rgba8_fully_opaque),
        ("per_pixel_all", |p| {
            p.as_chunks::<4>().0.iter().all(|p| p[3] == 255)
        }),
        ("full_fold", |p| {
            p.as_chunks::<4>().0.iter().fold(255u8, |a, p| a & p[3]) == 255
        }),
        ("step_by", |p| {
            p.iter().skip(3).step_by(4).all(|&a| a == 255)
        }),
        ("min_alpha", |p| {
            p.iter().skip(3).step_by(4).copied().min().unwrap_or(255) == 255
        }),
        ("u32_and", |p| {
            p.as_chunks::<4>()
                .0
                .iter()
                .fold(u32::MAX, |a, p| a & u32::from_le_bytes(*p))
                >> 24
                == 255
        }),
        ("u64_blocks", |p| {
            const MASK: u64 = 0xff00_0000_ff00_0000;
            let (words, tail) = p.as_chunks::<8>();
            words.iter().all(|w| u64::from_le_bytes(*w) & MASK == MASK)
                && tail.iter().skip(3).step_by(4).all(|&a| a == 255)
        }),
        ("u128_blocks", |p| {
            const MASK: u128 = 0xff00_0000_ff00_0000_ff00_0000_ff00_0000;
            let (words, tail) = p.as_chunks::<16>();
            words.iter().all(|w| u128::from_le_bytes(*w) & MASK == MASK)
                && tail.iter().skip(3).step_by(4).all(|&a| a == 255)
        }),
        ("chunk4096_current", |p| {
            p.chunks(4096).all(rgba8_fully_opaque)
        }),
        ("reverse_scan", |p| {
            p.as_chunks::<4>().0.iter().rev().all(|p| p[3] == 255)
        }),
        ("threads4", |p| {
            let part = (p.len() / 4).div_ceil(4).max(1) * 4;
            std::thread::scope(|scope| {
                let handles: Vec<_> = p
                    .chunks(part)
                    .map(|chunk| scope.spawn(move || rgba8_fully_opaque(chunk)))
                    .collect();
                handles.into_iter().all(|h| h.join().unwrap_or(false))
            })
        }),
    ];
    for (w, h) in [(64u32, 64u32), (1920, 1080), (3840, 2160)] {
        let source = image(w, h, true);
        let mut holed = source.pixels.clone();
        let middle = holed.len() / 2 + 3;
        holed[middle] = 0;
        for (name, check) in variants {
            assert!(check(&source.pixels) && !check(&holed), "{name} {w}x{h}");
            harness::bench("opaque_check", name, (w * h) as usize, || {
                black_box(check(black_box(&source.pixels)));
            });
        }
    }
}

type Compose = fn(&RgbaImage) -> Vec<u8>;

fn composed(natural: &RgbaImage, fit: WallpaperFit) -> Vec<u8> {
    let (w, h) = (natural.width, natural.height);
    compose_region(natural, w, h, fit, (0, 0, w, h)).map_or_else(Vec::new, |image| image.pixels)
}

/// 1:1 composition of an opaque source, which every fit maps to a plain copy.
#[test]
#[ignore = "benchmark"]
fn bench_wallpaper_compose_variants() {
    let variants: [(&str, Compose); 11] = [
        ("current", |n| composed(n, WallpaperFit::Fill)),
        ("compose_tile", |n| composed(n, WallpaperFit::Tile)),
        ("buffer_clone", |n| n.pixels.clone()),
        ("row_extend", |n| {
            let mut out = Vec::with_capacity(n.pixels.len());
            for row in n.pixels.chunks_exact(n.width as usize * 4) {
                out.extend_from_slice(row);
            }
            out
        }),
        ("zeroed_row_copy", |n| {
            let mut out = vec![0u8; n.pixels.len()];
            let stride = n.width as usize * 4;
            for (d, s) in out
                .chunks_exact_mut(stride)
                .zip(n.pixels.chunks_exact(stride))
            {
                d.copy_from_slice(s);
            }
            out
        }),
        ("pixel_extend", |n| {
            let mut out = Vec::with_capacity(n.pixels.len());
            for pixel in n.pixels.as_chunks::<4>().0 {
                out.extend_from_slice(pixel);
            }
            out
        }),
        ("row_copy_clear_transparent", |n| {
            let mut out = n.pixels.clone();
            for pixel in out.as_chunks_mut::<4>().0 {
                if pixel[3] == 0 {
                    *pixel = [0; 4];
                }
            }
            out
        }),
        ("chunk64k_extend", |n| {
            let mut out = Vec::with_capacity(n.pixels.len());
            for chunk in n.pixels.chunks(65536) {
                out.extend_from_slice(chunk);
            }
            out
        }),
        ("threads4_copy", |n| {
            let mut out = vec![0u8; n.pixels.len()];
            let part = n.pixels.len().div_ceil(4);
            std::thread::scope(|scope| {
                for (d, s) in out.chunks_mut(part).zip(n.pixels.chunks(part)) {
                    scope.spawn(move || d.copy_from_slice(s));
                }
            });
            out
        }),
        ("compose_into_canvas", |n| {
            let (w, h) = (n.width, n.height);
            let mut canvas = RgbaImage {
                width: w,
                height: h,
                pixels: vec![0u8; n.pixels.len()],
            };
            let _ = crate::wallpaper::compose_region_into(
                n,
                w,
                h,
                WallpaperFit::Fill,
                (0, 0, w, h),
                &mut canvas,
                (0, 0),
            );
            canvas.pixels
        }),
        ("compose_16_bands", |n| {
            let (w, h) = (n.width, n.height);
            let band = h.div_ceil(16);
            let mut out = Vec::with_capacity(n.pixels.len());
            for y in (0..h).step_by(band as usize) {
                let rect = (0, y as i32, w, band.min(h - y));
                if let Some(part) = compose_region(n, w, h, WallpaperFit::Fill, rect) {
                    out.extend_from_slice(&part.pixels);
                }
            }
            out
        }),
    ];
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let natural = image(w, h, true);
        for (name, compose) in variants {
            assert!(compose(&natural) == natural.pixels, "{name} {w}x{h}");
            harness::bench("wallpaper_compose", name, (w * h) as usize, || {
                black_box(compose(black_box(&natural)));
            });
        }
    }
}
