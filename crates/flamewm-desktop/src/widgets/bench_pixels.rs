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
fn bench_ring_pixels_variants() {
    let ring = Rgb::new(239, 64, 72);
    let track = Rgb::new(40, 40, 40);
    for size in [60_u32, 120, 240] {
        let thickness = size as f32 / 10.0;
        let expected = ring_pixels(size, thickness, 63, ring, track);
        let center = size as f32 / 2.0;
        let half = (thickness / 2.0).clamp(0.5, center);
        let radius = center - half - 0.5;
        let fraction = f32::from(63_u8) / 100.0;
        let cap = |angle: f32| {
            let theta = angle * std::f32::consts::TAU;
            (center + radius * theta.sin(), center - radius * theta.cos())
        };
        let (start, end) = (cap(0.0), cap(fraction));
        let shade = |x: u32, y: u32| -> [u8; 4] {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (dx, dy) = (px - center, py - center);
            let distance = (dx * dx + dy * dy).sqrt();
            if (distance - radius).abs() > half + 1.5 {
                return [0; 4];
            }
            let coverage = (half + 0.5 - (distance - radius).abs()).clamp(0.0, 1.0);
            let near = |c: (f32, f32)| {
                let (ex, ey) = (px - c.0, py - c.1);
                (half + 0.5 - (ex * ex + ey * ey).sqrt()).clamp(0.0, 1.0)
            };
            let mut angle = dx.atan2(-dy) / std::f32::consts::TAU;
            if angle < 0.0 {
                angle += 1.0;
            }
            let on_arc = angle <= fraction;
            let arc = if on_arc { coverage } else { 0.0 }.max(near(start).max(near(end)));
            let under = coverage * (1.0 - arc);
            let alpha = arc + under * 0.55;
            if alpha <= 0.0 {
                return [0; 4];
            }
            let mix = |a: u8, b: u8| {
                ((f32::from(a) * arc + f32::from(b) * under * 0.55) / alpha)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            [
                mix(ring.red, track.red),
                mix(ring.green, track.green),
                mix(ring.blue, track.blue),
                (alpha.min(1.0) * 255.0).round() as u8,
            ]
        };
        let bytes = (size * size * 4) as usize;
        let row = size as usize * 4;
        let fill_row = |y: u32, line: &mut [u8], from: u32, to: u32| {
            for x in from..to {
                let at = x as usize * 4;
                line[at..at + 4].copy_from_slice(&shade(x, y));
            }
        };
        // Column range of the outer circle on one row, with a pixel of margin.
        let span = |y: u32| {
            let dy = y as f32 + 0.5 - center;
            let outer = radius + half + 2.0;
            let reach = (outer * outer - dy * dy).max(0.0).sqrt() + 1.0;
            let from = (center - reach).max(0.0) as u32;
            let to = ((center + reach) as u32 + 1).min(size);
            (from, to)
        };
        let rows = |draw: &dyn Fn(u32, &mut [u8])| {
            let mut out = vec![0_u8; bytes];
            for (y, line) in (0..).zip(out.chunks_exact_mut(row)) {
                draw(y, line);
            }
            out
        };
        let area = "ring-pixels";
        let scale = size as usize;
        variant!(area, "flat-map-collect", scale, expected, {
            (0..size)
                .flat_map(|y| (0..size).flat_map(move |x| shade(x, y)))
                .collect::<Vec<u8>>()
        });
        variant!(area, "linear-index", scale, expected, {
            (0..size * size)
                .flat_map(|i| shade(i % size, i / size))
                .collect::<Vec<u8>>()
        });
        variant!(area, "row-chunks", scale, expected, {
            rows(&|y, line| fill_row(y, line, 0, size))
        });
        variant!(area, "row-outer-span", scale, expected, {
            rows(&|y, line| {
                let (from, to) = span(y);
                fill_row(y, line, from, to);
            })
        });
        variant!(area, "row-span-skip-hole", scale, expected, {
            rows(&|y, line| {
                let (from, to) = span(y);
                let dy = y as f32 + 0.5 - center;
                let inner = (radius - half - 2.0).max(0.0);
                let hole = (inner * inner - dy * dy).max(0.0).sqrt() - 1.0;
                if hole > 0.0 {
                    fill_row(y, line, from, (center - hole).max(0.0) as u32 + 1);
                    fill_row(y, line, (center + hole) as u32, to);
                } else {
                    fill_row(y, line, from, to);
                }
            })
        });
        variant!(area, "column-major", scale, expected, {
            let mut out = vec![0_u8; bytes];
            for x in 0..size {
                for y in 0..size {
                    let at = ((y * size + x) * 4) as usize;
                    out[at..at + 4].copy_from_slice(&shade(x, y));
                }
            }
            out
        });
        variant!(area, "words-then-flatten", scale, expected, {
            let words: Vec<u32> = (0..size * size)
                .map(|i| u32::from_le_bytes(shade(i % size, i / size)))
                .collect();
            words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<u8>>()
        });
        variant!(area, "sparse-scatter", scale, expected, {
            let lit: Vec<(usize, [u8; 4])> = (0..size * size)
                .map(|i| (i as usize * 4, shade(i % size, i / size)))
                .filter(|(_, p)| p[3] != 0)
                .collect();
            let mut out = vec![0_u8; bytes];
            for (at, pixel) in lit {
                out[at..at + 4].copy_from_slice(&pixel);
            }
            out
        });
        variant!(area, "two-threads", scale, expected, {
            std::thread::scope(|scope| {
                let band = |from: u32, to: u32| {
                    (from..to)
                        .flat_map(|y| (0..size).flat_map(move |x| shade(x, y)))
                        .collect::<Vec<u8>>()
                };
                let lower = scope.spawn(move || band(size / 2, size));
                let mut out = band(0, size / 2);
                out.extend(lower.join().expect("ring"));
                out
            })
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_analog_face_variants() {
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
        let expected = analog_face_pixels(size, time, white, accent);
        let side = size as f32;
        let center = side / 2.0;
        let radius = center - 1.0;
        let turns = hand_turns(time);
        let hands = [
            (white, turns.hour, -0.12, 0.5, side * 0.028),
            (white, turns.minute, -0.12, 0.78, side * 0.018),
            (accent, turns.second, -0.25, 0.9, (side * 0.006).max(0.6)),
            (white, 0.0, 0.0, 0.0, side * 0.035),
        ]
        .map(|(color, turn, from, to, half): (Rgb, f32, f32, f32, f32)| {
            (
                color,
                face_point(center, turn, radius * from),
                face_point(center, turn, radius * to),
                half,
            )
        });
        let layer = tick_layer(size, white);
        // Inclusive pixel box of one hand: [x0, x1, y0, y1].
        let boxes = hands.map(|(_, from, to, half)| {
            let reach = half + 1.5;
            let low = |a: f32, b: f32| ((a.min(b) - reach).max(0.0) as u32).min(size - 1);
            let high = |a: f32, b: f32| ((a.max(b) + reach).max(0.0) as u32).min(size - 1);
            [
                low(from.0, to.0),
                high(from.0, to.0),
                low(from.1, to.1),
                high(from.1, to.1),
            ]
        });
        let pixel_at = |x: u32, y: u32| {
            let mut pixel = layer.pixels[(y * size + x) as usize];
            for &(color, from, to, half) in &hands {
                let coverage = segment_coverage(x as f32 + 0.5, y as f32 + 0.5, from, to, half);
                over(&mut pixel, color, coverage);
            }
            face_bytes(pixel)
        };
        let put = |out: &mut [u8], x: u32, y: u32| {
            let at = ((y * size + x) * 4) as usize;
            out[at..at + 4].copy_from_slice(&pixel_at(x, y));
        };
        let area = "analog-face";
        let scale = size as usize;
        variant!(area, "uncached-tick-layer", scale, expected, {
            draw_hands(&tick_layer(size, white), &hands)
        });
        variant!(
            area,
            "held-layer-no-tls",
            scale,
            expected,
            draw_hands(&layer, &hands)
        );
        variant!(area, "full-frame-composite", scale, expected, {
            (0..size * size)
                .flat_map(|i| pixel_at(i % size, i / size))
                .collect::<Vec<u8>>()
        });
        variant!(area, "union-rectangle", scale, expected, {
            let mut out = layer.bytes.clone();
            let x0 = boxes.iter().map(|b| b[0]).min().unwrap_or(0);
            let x1 = boxes.iter().map(|b| b[1]).max().unwrap_or(0);
            let y0 = boxes.iter().map(|b| b[2]).min().unwrap_or(0);
            let y1 = boxes.iter().map(|b| b[3]).max().unwrap_or(0);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    put(&mut out, x, y);
                }
            }
            out
        });
        variant!(area, "visited-bitmap", scale, expected, {
            let mut out = layer.bytes.clone();
            let mut seen = vec![false; (size * size) as usize];
            for b in boxes {
                for y in b[2]..=b[3] {
                    for x in b[0]..=b[1] {
                        let at = (y * size + x) as usize;
                        if !seen[at] {
                            seen[at] = true;
                            put(&mut out, x, y);
                        }
                    }
                }
            }
            out
        });
        variant!(area, "sorted-index-list", scale, expected, {
            let mut indices = Vec::new();
            for b in boxes {
                for y in b[2]..=b[3] {
                    indices.extend((b[0]..=b[1]).map(|x| y * size + x));
                }
            }
            indices.sort_unstable();
            indices.dedup();
            let mut out = layer.bytes.clone();
            for i in indices {
                put(&mut out, i % size, i / size);
            }
            out
        });
        variant!(area, "per-row-span", scale, expected, {
            let mut out = layer.bytes.clone();
            for y in 0..size {
                let covering = move || boxes.into_iter().filter(move |b| b[2] <= y && y <= b[3]);
                if let (Some(x0), Some(x1)) = (
                    covering().map(|b| b[0]).min(),
                    covering().map(|b| b[1]).max(),
                ) {
                    for x in x0..=x1 {
                        put(&mut out, x, y);
                    }
                }
            }
            out
        });
        variant!(area, "coverage-prefilter", scale, expected, {
            let mut out = layer.bytes.clone();
            for b in boxes {
                for y in b[2]..=b[3] {
                    for x in b[0]..=b[1] {
                        let touched = hands.iter().any(|&(_, from, to, half)| {
                            segment_coverage(x as f32 + 0.5, y as f32 + 0.5, from, to, half) > 0.0
                        });
                        if touched {
                            put(&mut out, x, y);
                        }
                    }
                }
            }
            out
        });
        variant!(area, "two-threads-full-frame", scale, expected, {
            std::thread::scope(|scope| {
                let pixels = &layer.pixels;
                let band = move |from: u32, to: u32| {
                    (from * size..to * size)
                        .flat_map(|i| {
                            let (px, py) = ((i % size) as f32 + 0.5, (i / size) as f32 + 0.5);
                            let mut pixel = pixels[i as usize];
                            for &(color, a, b, half) in &hands {
                                over(&mut pixel, color, segment_coverage(px, py, a, b, half));
                            }
                            face_bytes(pixel)
                        })
                        .collect::<Vec<u8>>()
                };
                let lower = scope.spawn(move || band(size / 2, size));
                let mut out = band(0, size / 2);
                out.extend(lower.join().expect("face"));
                out
            })
        });
    }
}

/// The pixel byte offsets `history_pixels` writes for one series, in write order.
fn history_offsets(width: u32, height: u32, values: &VecDeque<u8>, mut visit: impl FnMut(usize)) {
    let count = values.len();
    let max_x = (width - 1) as f32;
    let max_y = (height - 1) as f32;
    let points = values.iter().enumerate().map(|(index, value)| {
        let x = if count == 1 {
            max_x
        } else {
            (index + HISTORY_LEN - count) as f32 * max_x / (HISTORY_LEN - 1) as f32
        };
        (x, max_y - f32::from((*value).min(100)) / 100.0 * max_y)
    });
    let mut previous: Option<(f32, f32)> = None;
    for (x1, y1) in points {
        if let Some((x0, y0)) = previous {
            let steps = (x1 - x0).abs().max((y1 - y0).abs()).ceil().max(1.0) as u32;
            for step in 0..=steps {
                let t = step as f32 / steps as f32;
                let x = (x0 + (x1 - x0) * t).round() as u32;
                let y = (y0 + (y1 - y0) * t).round() as u32;
                visit(((y.min(height - 1) * width + x.min(width - 1)) * 4) as usize);
            }
        }
        previous = Some((x1, y1));
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_history_graph_variants() {
    let values = (0..HISTORY_LEN)
        .map(|index| (index * 37 % 101) as u8)
        .collect::<VecDeque<_>>();
    let color = Rgb::new(239, 64, 72);
    let rgba = [color.red, color.green, color.blue, 255];
    for (width, height) in [(180_u32, 60_u32), (720, 240)] {
        let series = [(&values, color), (&values, color)];
        let expected = history_pixels(width, height, &series);
        let len = (width * height * 4) as usize;
        let scale = width as usize;
        variant!("history-graph", "slice-copy", scale, expected, {
            let mut pixels = vec![0_u8; len];
            for (values, _) in black_box(&series) {
                history_offsets(width, height, values, |at| {
                    pixels[at..at + 4].copy_from_slice(&rgba);
                });
            }
            pixels
        });
        variant!("history-graph", "offsets-then-write", scale, expected, {
            let mut offsets = Vec::new();
            for (values, _) in black_box(&series) {
                history_offsets(width, height, values, |at| offsets.push(at));
            }
            let mut pixels = vec![0_u8; len];
            for at in offsets {
                pixels[at..at + 4].copy_from_slice(&rgba);
            }
            pixels
        });
        variant!("history-graph", "dedup-consecutive", scale, expected, {
            let mut pixels = vec![0_u8; len];
            for (values, _) in black_box(&series) {
                let mut last = usize::MAX;
                history_offsets(width, height, values, |at| {
                    if at != last {
                        pixels[at..at + 4].copy_from_slice(&rgba);
                        last = at;
                    }
                });
            }
            pixels
        });
        variant!("history-graph", "word-canvas", scale, expected, {
            let mut words = vec![0_u32; len / 4];
            let word = u32::from_ne_bytes(rgba);
            for (values, _) in black_box(&series) {
                history_offsets(width, height, values, |at| words[at / 4] = word);
            }
            words
                .into_iter()
                .flat_map(u32::to_ne_bytes)
                .collect::<Vec<u8>>()
        });
        variant!("history-graph", "mask-then-expand", scale, expected, {
            let mut mask = vec![false; len / 4];
            for (values, _) in black_box(&series) {
                history_offsets(width, height, values, |at| mask[at / 4] = true);
            }
            let mut pixels = vec![0_u8; len];
            for (pixel, on) in pixels.chunks_exact_mut(4).zip(mask) {
                if on {
                    pixel.copy_from_slice(&rgba);
                }
            }
            pixels
        });
        variant!("history-graph", "identical-series-once", scale, expected, {
            let mut pixels = vec![0_u8; len];
            let [first, second] = black_box(&series);
            let repeat = first.0 == second.0;
            for (values, _) in std::iter::once(first).chain((!repeat).then_some(second)) {
                history_offsets(width, height, values, |at| {
                    pixels[at..at + 4].copy_from_slice(&rgba);
                });
            }
            pixels
        });
        variant!("history-graph", "resize-buffer", scale, expected, {
            let mut pixels = Vec::new();
            pixels.resize(len, 0_u8);
            for (values, _) in black_box(&series) {
                history_offsets(width, height, values, |at| {
                    pixels[at..at + 4].copy_from_slice(&rgba);
                });
            }
            pixels
        });
    }
}
