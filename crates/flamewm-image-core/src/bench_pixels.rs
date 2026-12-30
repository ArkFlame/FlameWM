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

#[test]
#[ignore = "benchmark"]
fn bench_upscale() {
    for (sw, sh, dw, dh) in [(48u32, 48u32, 64u32, 64u32), (1920, 1080, 2560, 1440)] {
        let source = image(sw, sh, true);
        let scale = (dw * dh) as usize;
        for (name, filter) in [
            ("current_bilinear", ScaleFilter::Bilinear),
            ("nearest", ScaleFilter::Nearest),
        ] {
            harness::bench("image_upscale", name, scale, || {
                black_box(scale_rgba(black_box(&source), dw, dh, filter));
            });
        }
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
