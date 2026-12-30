//! Benchmarks of the desktop backdrop's per-recapture CPU work: blur, change detection, crop and
//! stamp matching. Stored sizes are those of a 1080p and a 4K output.

use super::super::backdrop_tiles::tile_grid;
use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const OUTPUTS: [(usize, usize); 2] = [(1920, 1080), (3840, 2160)];
/// Stored texels: 100% blur at scale 1.
const RADIUS: f32 = 6.0;
const PAD: usize = 12;

fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_u32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

fn blur(history: Option<BlurHistory>, stored: Vec<u8>, size: (usize, usize)) -> BlurHistory {
    let tiles = tile_grid(size);
    let (out, history) =
        blur_tiles(history, stored, size, RADIUS, &tiles).expect("benchmark tiles blur");
    black_box(out);
    history
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_reblur() {
    for dims in OUTPUTS {
        let size = stored_size(dims);
        let stored = noise(size.0 * size.1 * 4);
        let history = blur(None, stored.clone(), size);
        // One terminal line: 8 stored rows, a quarter of the width.
        let mut line = stored.clone();
        for row in size.1 / 2..size.1 / 2 + 8 {
            for byte in &mut line[row * size.0 * 4..][..size.0] {
                *byte = byte.wrapping_add(1);
            }
        }
        let changed: Vec<u8> = stored.iter().map(|byte| byte.wrapping_add(1)).collect();
        let run = |variant: &str, work: &mut dyn FnMut()| {
            harness::bench("backdrop_reblur", variant, dims.0, work);
        };
        run("whole_image", &mut || {
            black_box(blur_reduced(stored.clone(), size, 1.0, 100));
        });
        run("tiles_without_history", &mut || {
            black_box(blur(None, stored.clone(), size));
        });
        run("tiles_history_same_texels", &mut || {
            black_box(blur(Some(history.clone()), stored.clone(), size));
        });
        run("tiles_history_one_line", &mut || {
            black_box(blur(Some(history.clone()), line.clone(), size));
        });
        run("tiles_history_all_changed", &mut || {
            black_box(blur(Some(history.clone()), changed.clone(), size));
        });
        // The clones the variants above pay, to subtract.
        run("clone_only", &mut || {
            black_box((history.clone(), stored.clone()));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_change_detection() {
    for dims in OUTPUTS {
        let size = stored_size(dims);
        let old = noise(size.0 * size.1 * 4);
        let new = old.clone();
        let tiles = tile_grid(size);
        harness::bench("backdrop_change", "tile_windows", dims.0, || {
            for tile in &tiles {
                black_box(window_unchanged(
                    black_box(&old),
                    black_box(&new),
                    size,
                    *tile,
                    PAD,
                ));
            }
        });
        harness::bench("backdrop_change", "whole_slice_eq", dims.0, || {
            black_box(black_box(&old) == black_box(&new));
        });
        harness::bench("backdrop_change", "whole_hash", dims.0, || {
            use std::hash::{Hash as _, Hasher as _};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            black_box(&new).hash(&mut hasher);
            black_box(hasher.finish());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_assemble() {
    for dims in OUTPUTS {
        let parts = ReducedBytes {
            quarter: noise(dims.0 / DESKTOP_SCALE * (dims.1 / DESKTOP_SCALE) * 4),
            bottom: Vec::new(),
            right: Vec::new(),
        };
        harness::bench("backdrop_assemble", "current", dims.0, || {
            black_box(assemble_reduced(dims, black_box(&parts)).expect("sizes match"));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_titlebar_crop() {
    for dims in OUTPUTS {
        let size = stored_size(dims);
        let pixels = noise(size.0 * size.1 * 4);
        harness::bench("backdrop_crop", "current", dims.0, || {
            black_box(crop_capture(&pixels, dims, (0, 100), dims.0, 28, 1.0));
        });
        harness::bench("backdrop_crop", "per_pixel_float", dims.0, || {
            black_box(crop_capture_reference(
                &pixels,
                dims,
                (0, 100),
                dims.0,
                28,
                1.0,
            ));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_backdrop_stamp_match() {
    for windows in [8_i32, 64] {
        let samplers: Vec<Sampler> = (0..windows)
            .map(|i| Sampler {
                rect: Rectangle::new((i * 20, i * 10).into(), (800, 100).into()),
                z: i as u32,
            })
            .collect();
        let mut cached: Vec<StampEntry> = (0..windows)
            .map(|i| ((i * 20, i * 10, 800, 600), CommitCounter::default()))
            .collect();
        let current = cached.clone();
        harness::bench("backdrop_stamp", "unchanged", windows as usize, || {
            black_box(
                match_samplers(
                    &samplers,
                    &mut cached,
                    current
                        .iter()
                        .enumerate()
                        .map(|(z, (rect, commit))| (*rect, *commit, z as u32)),
                    |_, _| StampDamage::Unknown,
                )
                .is_some(),
            );
        });
    }
}
