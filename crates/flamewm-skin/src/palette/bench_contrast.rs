//! Benchmarks for the per-frame WCAG ink solves. Run with `scripts/bench-areas`.

use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn colors(count: usize) -> Vec<Rgb> {
    (0..count as u32)
        .map(|i| Rgb(i.wrapping_mul(0x0009_e377) & 0x00ff_ffff))
        .collect()
}

fn luminance_powf(color: Rgb) -> f64 {
    let channel = |shift: u32| {
        let c = f64::from((color.0 >> shift) & 0xff) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

#[test]
#[ignore = "benchmark"]
fn bench_contrast() {
    for count in [1_usize, 16, 1024] {
        let inputs = colors(count);
        harness::bench("luminance", "current_lut", count, || {
            for &color in black_box(&inputs) {
                black_box(relative_luminance(color));
            }
        });
        harness::bench("luminance", "powf", count, || {
            for &color in black_box(&inputs) {
                black_box(luminance_powf(color));
            }
        });
        harness::bench("accent_ink", "current_memo", count, || {
            for &color in black_box(&inputs) {
                black_box(on_accent(color));
            }
        });
        harness::bench("accent_ink", "solve_each", count, || {
            for &color in black_box(&inputs) {
                black_box(on_accent_uncached(color));
            }
        });
        let map: std::collections::HashMap<Rgb, Rgb> = inputs
            .iter()
            .map(|&color| (color, on_accent_uncached(color)))
            .collect();
        harness::bench("accent_ink", "unlocked_map", count, || {
            for &color in black_box(&inputs) {
                black_box(map.get(&color));
            }
        });
    }
}
