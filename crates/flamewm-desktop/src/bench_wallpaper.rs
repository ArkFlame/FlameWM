use std::hint::black_box;
use std::sync::Arc;

use super::*;
use crate::entry::wallpaper_mean::raster_mean;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_wallpaper_compose() {
    let natural = RgbaImage {
        width: 640,
        height: 360,
        pixels: vec![0x7f; 640 * 360 * 4],
    };
    for (width, height) in [(640_u32, 360_u32), (1920, 1080)] {
        let w = width as i32;
        let h = height as i32;
        let monitors = [Rect::new(0, 0, w, h), Rect::new(w, 0, w, h)];
        let target = (width * 2, height);
        harness::bench(
            "wallpaper-compose",
            "current-two-monitors",
            width as usize,
            || {
                black_box(compose_per_monitor(
                    &natural,
                    target,
                    &monitors,
                    WallpaperFit::Fill,
                    &|| false,
                ));
            },
        );
        let bytes = target.0 as usize * target.1 as usize * 4;
        harness::bench(
            "wallpaper-compose",
            "fill-pixel-loop",
            width as usize,
            || {
                let mut canvas = vec![0_u8; bytes];
                for pixel in canvas.as_chunks_mut::<4>().0 {
                    *pixel = BACKGROUND;
                }
                black_box(canvas);
            },
        );
        harness::bench("wallpaper-compose", "fill-repeat", width as usize, || {
            black_box(BACKGROUND.repeat(bytes / 4));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_wallpaper_mean() {
    for (width, height) in [(1920_u32, 1080_u32), (7680, 2160)] {
        let raster = crate::entry::wallpaper_loader::WallpaperRaster {
            source: "bench".to_owned(),
            width,
            height,
            pixels: Arc::new(vec![0x55; width as usize * height as usize * 4]),
        };
        harness::bench("wallpaper-mean", "current-16x16", width as usize, || {
            black_box(raster_mean(black_box(&raster)));
        });
        harness::bench("wallpaper-mean", "full-scan", width as usize, || {
            let sum =
                black_box(&raster)
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .fold([0_u64; 3], |acc, p| {
                        [
                            acc[0] + u64::from(p[0]),
                            acc[1] + u64::from(p[1]),
                            acc[2] + u64::from(p[2]),
                        ]
                    });
            black_box(sum);
        });
    }
}

macro_rules! variant {
    ($area:expr, $name:expr, $scale:expr, $expected:expr, $body:expr) => {{
        assert_eq!($body, $expected, "{}", $name);
        harness::bench($area, $name, $scale, || {
            black_box($body);
        });
    }};
}

#[test]
#[ignore = "benchmark"]
fn bench_wallpaper_compose_variants() {
    let natural = RgbaImage {
        width: 640,
        height: 360,
        pixels: vec![0x7f; 640 * 360 * 4],
    };
    for (width, height) in [(640_u32, 360_u32), (1920, 1080)] {
        let monitors = [
            Rect::new(0, 0, width as i32, height as i32),
            Rect::new(width as i32, 0, width as i32, height as i32),
        ];
        let target = (width * 2, height);
        let expected =
            compose_per_monitor(&natural, target, &monitors, WallpaperFit::Fill, &|| false)
                .expect("compose")
                .pixels;
        let row = width as usize * 4;
        let total = row * 2 * height as usize;
        let size = (width, height);
        let paint = |canvas: &mut RgbaImage, x: u32| {
            compose_region_into_until(
                &natural,
                size,
                WallpaperFit::Fill,
                (0, 0, size.0, size.1),
                canvas,
                (x, 0),
                &|| false,
            )
            .expect("paint");
        };
        let blank = |w: u32, pixels: Vec<u8>| RgbaImage {
            width: w,
            height,
            pixels,
        };
        let tile = || {
            let mut canvas = blank(width, vec![0; row * height as usize]);
            paint(&mut canvas, 0);
            canvas.pixels
        };
        let both = |pixels: Vec<u8>| {
            let mut canvas = blank(width * 2, pixels);
            paint(&mut canvas, 0);
            paint(&mut canvas, width);
            canvas.pixels
        };
        let first_only = || {
            let mut canvas = blank(width * 2, vec![0; total]);
            paint(&mut canvas, 0);
            canvas.pixels
        };
        let area = "wallpaper-compose";
        let scale = width as usize;
        variant!(
            area,
            "resample-twice-zeroed",
            scale,
            expected,
            both(vec![0; total])
        );
        variant!(
            area,
            "resample-twice-background",
            scale,
            expected,
            both(BACKGROUND.repeat(total / 4))
        );
        variant!(area, "tile-extend-rows", scale, expected, {
            let tile = tile();
            let mut out = Vec::with_capacity(total);
            for line in tile.chunks_exact(row) {
                out.extend_from_slice(line);
                out.extend_from_slice(line);
            }
            out
        });
        variant!(area, "tile-chain-bytes", scale, expected, {
            tile()
                .chunks_exact(row)
                .flat_map(|line| line.iter().chain(line).copied())
                .collect::<Vec<u8>>()
        });
        variant!(area, "tile-slices-concat", scale, expected, {
            let tile = tile();
            tile.chunks_exact(row)
                .flat_map(|line| [line, line])
                .collect::<Vec<_>>()
                .concat()
        });
        variant!(area, "tile-zip-chunks-mut", scale, expected, {
            let tile = tile();
            let mut out = vec![0; total];
            for (dst, src) in out.chunks_exact_mut(row * 2).zip(tile.chunks_exact(row)) {
                dst[..row].copy_from_slice(src);
                dst[row..].copy_from_slice(src);
            }
            out
        });
        variant!(area, "half-then-copy-within", scale, expected, {
            let mut out = first_only();
            for start in (0..total).step_by(row * 2) {
                out.copy_within(start..start + row, start + row);
            }
            out
        });
        variant!(area, "half-then-split-at-mut", scale, expected, {
            let mut out = first_only();
            for line in out.chunks_exact_mut(row * 2) {
                let (left, right) = line.split_at_mut(row);
                right.copy_from_slice(left);
            }
            out
        });
        variant!(area, "tile-row-repeat", scale, expected, {
            tile()
                .chunks_exact(row)
                .map(|line| line.repeat(2))
                .collect::<Vec<_>>()
                .concat()
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_wallpaper_mean_variants() {
    for (width, height) in [(1920_u32, 1080_u32), (7680, 2160)] {
        let (w, h) = (width as usize, height as usize);
        let raster = crate::entry::wallpaper_loader::WallpaperRaster {
            source: "bench".to_owned(),
            width,
            height,
            pixels: Arc::new((0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect()),
        };
        let expected = raster_mean(&raster);
        let pixels = raster.pixels.as_slice();
        let ys = move || (0..16).map(move |g| (g * 2 + 1) * h / 32);
        let xs = move || (0..16).map(move |g| (g * 2 + 1) * w / 32);
        let offsets = move || ys().flat_map(move |y| xs().map(move |x| (y * w + x) * 4));
        let pack = |sums: [u64; 3]| {
            let c = |s: u64| ((s + 128) / 256) as u32;
            (c(sums[0]) << 16) | (c(sums[1]) << 8) | c(sums[2])
        };
        let add = |a: [u64; 3], p: &[u8]| {
            [
                a[0] + u64::from(p[0]),
                a[1] + u64::from(p[1]),
                a[2] + u64::from(p[2]),
            ]
        };
        let word = |at: usize| {
            u32::from_le_bytes([pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]])
        };
        let area = "wallpaper-mean";
        variant!(area, "iterator-fold", w, expected, {
            pack(offsets().fold([0; 3], |a, at| add(a, &pixels[at..at + 3])))
        });
        variant!(area, "u32-sums", w, expected, {
            let mut sums = [0_u32; 3];
            for at in offsets() {
                for c in 0..3 {
                    sums[c] += u32::from(pixels[at + c]);
                }
            }
            pack(sums.map(u64::from))
        });
        variant!(area, "precomputed-columns", w, expected, {
            let mut columns = [0_usize; 16];
            for (slot, x) in columns.iter_mut().zip(xs()) {
                *slot = x * 4;
            }
            let mut sums = [0; 3];
            for y in ys() {
                for x in columns {
                    sums = add(sums, &pixels[y * w * 4 + x..]);
                }
            }
            pack(sums)
        });
        variant!(area, "row-slices", w, expected, {
            let mut sums = [0; 3];
            for y in ys() {
                let line = &pixels[y * w * 4..(y + 1) * w * 4];
                for x in xs() {
                    sums = add(sums, &line[x * 4..x * 4 + 4]);
                }
            }
            pack(sums)
        });
        variant!(area, "as-chunks-pixels", w, expected, {
            let quads = pixels.as_chunks::<4>().0;
            pack(offsets().fold([0; 3], |a, at| add(a, &quads[at / 4])))
        });
        variant!(area, "word-shifts", w, expected, {
            let mut sums = [0_u64; 3];
            for at in offsets() {
                let v = word(at);
                sums[0] += u64::from(v & 255);
                sums[1] += u64::from((v >> 8) & 255);
                sums[2] += u64::from((v >> 16) & 255);
            }
            pack(sums)
        });
        variant!(area, "swar-lanes", w, expected, {
            let (mut rb, mut g) = (0_u64, 0_u64);
            for at in offsets() {
                let v = u64::from(word(at));
                let spread = (v & 255) | ((v & 0x00ff_0000) << 16);
                rb += spread;
                g += (v >> 8) & 255;
            }
            pack([rb & 0xffff_ffff, g, rb >> 32])
        });
        variant!(area, "stack-offset-table", w, expected, {
            let mut table = [0_usize; 256];
            for (slot, at) in table.iter_mut().zip(offsets()) {
                *slot = at;
            }
            pack(
                table
                    .iter()
                    .fold([0; 3], |a, &at| add(a, &pixels[at..at + 3])),
            )
        });
        variant!(area, "channel-passes", w, expected, {
            let mut sums = [0_u64; 3];
            for (c, sum) in sums.iter_mut().enumerate() {
                *sum = offsets().map(|at| u64::from(pixels[at + c])).sum();
            }
            pack(sums)
        });
    }
}
