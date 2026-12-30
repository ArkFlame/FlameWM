//! Decode, scale, composition and blur benchmarks (`scripts/bench-areas`).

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
