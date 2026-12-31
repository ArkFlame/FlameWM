//! Lock-screen animation: one simulation step plus one CPU frame.
//!
#![allow(clippy::chunks_exact_to_as_chunks, unused_mut)] // bench scaffolding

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
        half_variants(&state, w, h);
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

/// Other routes to the half-resolution BGRA frame of `current_half`.
fn half_variants(state: &Ribbons, w: u32, h: u32) {
    let len = (w * h * 4) as usize;
    let row = (w * 4) as usize;
    let mut want = vec![0u8; len];
    Rasterizer::new(Quality::Half).render(state, &mut want);
    macro_rules! route {
        ($name:literal, $draw:expr) => {{
            let mut draw = $draw;
            let mut out = vec![0u8; len];
            draw(&mut out);
            assert!(out == want, $name);
            harness::bench("ribbons_render", $name, (w * h) as usize, || {
                draw(&mut out);
                black_box(&mut out);
            });
        }};
    }
    route!("fresh_rasterizer", |out: &mut Vec<u8>| {
        Rasterizer::new(Quality::Half).render(black_box(state), out);
    });
    let mut swapped = Rasterizer::new(Quality::Half);
    route!("rgba_then_swap", |out: &mut Vec<u8>| {
        swapped.render_rgba(black_box(state), out);
        for pixel in out.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
    });
    let mut worded = Rasterizer::new(Quality::Half);
    route!("rgba_then_word_swizzle", |out: &mut Vec<u8>| {
        worded.render_rgba(black_box(state), out);
        for pixel in out.chunks_exact_mut(4) {
            let word = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
            let swizzled = (word & 0xff00_ff00) | ((word & 0xff) << 16) | ((word >> 16) & 0xff);
            pixel.copy_from_slice(&swizzled.to_le_bytes());
        }
    });
    let mut staged = Rasterizer::new(Quality::Half);
    let mut staging = vec![0u8; len];
    route!("staging_then_copy", |out: &mut Vec<u8>| {
        staged.render(black_box(state), &mut staging);
        out.copy_from_slice(&staging);
    });
    route!("retained_row_copy", |out: &mut Vec<u8>| {
        for (to, from) in out.chunks_exact_mut(row).zip(want.chunks_exact(row)) {
            to.copy_from_slice(from);
        }
    });
    let mut cached = Rasterizer::new(Quality::Half);
    let mut frame = (None, vec![0u8; len]);
    route!("generation_cached", |out: &mut Vec<u8>| {
        let generation = black_box(state.generation());
        if frame.0 != Some(generation) {
            cached.render(state, &mut frame.1);
            frame.0 = Some(generation);
        }
        out.copy_from_slice(&frame.1);
    });
    let mut flipped = Rasterizer::new(Quality::Half);
    let mut back = vec![0u8; len];
    route!("double_buffer_swap", |out: &mut Vec<u8>| {
        flipped.render(black_box(state), &mut back);
        std::mem::swap(out, &mut back);
    });
}
