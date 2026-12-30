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
