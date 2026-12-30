use std::collections::VecDeque;
use std::hint::black_box;

use super::super::HISTORY_LEN;
use super::super::sync::history_pixels;
use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn ring_uncut(size: u32, thickness: f32, percent: u8, ring: Rgb, track: Rgb) -> Vec<u8> {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let center = size as f32 / 2.0;
    let half = (thickness / 2.0).clamp(0.5, center);
    let radius = center - half - 0.5;
    let fraction = f32::from(percent.min(100)) / 100.0;
    let cap = |angle: f32| {
        let theta = angle * std::f32::consts::TAU;
        (center + radius * theta.sin(), center - radius * theta.cos())
    };
    let (start, end) = (cap(0.0), cap(fraction));
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (dx, dy) = (px - center, py - center);
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage = (half + 0.5 - (distance - radius).abs()).clamp(0.0, 1.0);
            let near = |c: (f32, f32)| (half + 0.5 - (px - c.0).hypot(py - c.1)).clamp(0.0, 1.0);
            let mut angle = dx.atan2(-dy) / std::f32::consts::TAU;
            if angle < 0.0 {
                angle += 1.0;
            }
            let on_arc = fraction > 0.0 && angle <= fraction;
            let cap_coverage = if fraction > 0.0 {
                near(start).max(near(end))
            } else {
                0.0
            };
            let arc = if on_arc { coverage } else { 0.0 }.max(cap_coverage);
            let under = coverage * (1.0 - arc);
            let alpha = arc + under * 0.55;
            if alpha <= 0.0 {
                continue;
            }
            let mix = |a: u8, b: u8| {
                ((f32::from(a) * arc + f32::from(b) * under * 0.55) / alpha)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            let index = ((y * size + x) * 4) as usize;
            pixels[index..index + 4].copy_from_slice(&[
                mix(ring.red, track.red),
                mix(ring.green, track.green),
                mix(ring.blue, track.blue),
                (alpha.min(1.0) * 255.0).round() as u8,
            ]);
        }
    }
    pixels
}

#[test]
#[ignore = "benchmark"]
fn bench_ring_pixels() {
    let ring = Rgb::new(239, 64, 72);
    let track = Rgb::new(40, 40, 40);
    for size in [60_u32, 120, 240] {
        let thickness = size as f32 / 10.0;
        harness::bench("ring-pixels", "current-annulus-cull", size as usize, || {
            black_box(ring_pixels(black_box(size), thickness, 63, ring, track));
        });
        harness::bench("ring-pixels", "every-pixel", size as usize, || {
            black_box(ring_uncut(black_box(size), thickness, 63, ring, track));
        });
        let cached = ring_pixels(size, thickness, 63, ring, track);
        harness::bench("ring-pixels", "clone-cached", size as usize, || {
            black_box(cached.clone());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_analog_face() {
    let time = WallTime {
        year: 2026,
        month: 12,
        day: 30,
        weekday: 3,
        hour: 10,
        minute: 8,
        second: 37,
    };
    let white = Rgb::new(255, 255, 255);
    let accent = Rgb::new(239, 64, 72);
    for size in [96_u32, 192, 384] {
        harness::bench("analog-face", "current", size as usize, || {
            black_box(analog_face_pixels(black_box(size), time, white, accent));
        });
        // Tick layer kept between seconds; each call copies it and draws only the hand boxes.
        let layer = analog_face_pixels(size, time, white, accent);
        harness::bench(
            "analog-face",
            "cached-layer-hand-boxes",
            size as usize,
            || {
                let mut bytes = layer.clone();
                let side = size as f32;
                let center = side / 2.0;
                let turns = hand_turns(time);
                for (turn, reach, half) in [
                    (turns.hour, 0.5, side * 0.028),
                    (turns.minute, 0.78, side * 0.018),
                    (turns.second, 0.9, (side * 0.006).max(0.6)),
                ] {
                    let angle = turn * std::f32::consts::TAU;
                    let r = (center - 1.0) * reach;
                    let tip = (center + r * angle.sin(), center - r * angle.cos());
                    let low = |a: f32| (a - half - 1.0).max(0.0) as u32;
                    let high = |a: f32| ((a + half + 1.0) as u32).min(size - 1);
                    for y in low(center.min(tip.1))..=high(center.max(tip.1)) {
                        for x in low(center.min(tip.0))..=high(center.max(tip.0)) {
                            let coverage = segment_coverage(
                                x as f32 + 0.5,
                                y as f32 + 0.5,
                                (center, center),
                                tip,
                                half,
                            );
                            if coverage > 0.0 {
                                let at = ((y * size + x) * 4) as usize;
                                let mut pixel = [0.0, 0.0, 0.0, f32::from(bytes[at + 3]) / 255.0];
                                over(&mut pixel, white, coverage);
                                bytes[at..at + 4].copy_from_slice(&[
                                    pixel[0] as u8,
                                    pixel[1] as u8,
                                    pixel[2] as u8,
                                    (pixel[3] * 255.0) as u8,
                                ]);
                            }
                        }
                    }
                }
                black_box(bytes);
            },
        );
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_history_graph() {
    let values = (0..HISTORY_LEN)
        .map(|index| (index * 37 % 101) as u8)
        .collect::<VecDeque<_>>();
    let color = Rgb::new(239, 64, 72);
    for (width, height) in [(180_u32, 60_u32), (720, 240)] {
        let series = [(&values, color), (&values, color)];
        harness::bench("history-graph", "current", width as usize, || {
            black_box(history_pixels(width, height, black_box(&series)));
        });
        let mut buffer = history_pixels(width, height, &series);
        harness::bench(
            "history-graph",
            "reused-buffer-clear",
            width as usize,
            || {
                buffer.fill(0);
                black_box(&mut buffer);
            },
        );
        harness::bench(
            "history-graph",
            "fresh-zeroed-buffer",
            width as usize,
            || {
                black_box(vec![0_u8; (width * height * 4) as usize]);
            },
        );
    }
}
