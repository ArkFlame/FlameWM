//! Lock-screen animation: one simulation step plus one CPU frame.

use std::hint::black_box;

use crate::{Config, Quality, Rasterizer, Rect, Ribbons};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn state(width: u32, height: u32, num: usize) -> Ribbons {
    let mut state = Ribbons::new(
        Config {
            num,
            width_px: 24.0,
            span_rects: vec![Rect {
                x: 0,
                y: 0,
                w: width,
                h: height,
            }],
            seed: 7,
        },
        0.0,
    );
    for k in 1..=180 {
        state.step_to(f64::from(k) / 60.0);
    }
    state
}

#[test]
#[ignore = "benchmark"]
fn bench_ribbons_render() {
    for (w, h) in [(1280u32, 720u32), (3840, 2160)] {
        let state = state(w, h, 4);
        let mut out = vec![0u8; (w * h * 4) as usize];
        for (name, quality) in [
            ("current_half", Quality::Half),
            ("full", Quality::Full),
            ("quarter", Quality::Quarter),
        ] {
            let mut raster = Rasterizer::new(quality);
            harness::bench("ribbons_render", name, (w * h) as usize, || {
                raster.render(black_box(&state), &mut out);
                black_box(&mut out);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_ribbons_step() {
    for num in [4usize, 12] {
        let mut state = state(1920, 1080, num);
        let mut frame = 180_u32;
        harness::bench("ribbons_step", "current", num, || {
            frame += 1;
            state.step_to(f64::from(frame) / 60.0);
            black_box(state.generation());
        });
    }
}
