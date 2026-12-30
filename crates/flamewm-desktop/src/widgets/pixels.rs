use super::*;

pub(super) fn local_wall_time() -> WallTime {
    let now = Local::now();
    WallTime {
        year: now.year(),
        month: now.month() as u8,
        day: now.day() as u8,
        weekday: now.weekday().num_days_from_sunday() as u8,
        hour: now.hour() as u8,
        minute: now.minute() as u8,
        second: now.second().min(59) as u8,
    }
}

/// Milliseconds from `now` to the next local midnight, the only instant a date-derived card
/// changes. The boundary is built from the zoned calendar, so DST and zone offsets are honoured
/// and the result is recomputed on every arm. A zone whose DST gap swallows midnight starts its
/// day at the first valid local hour, so the search falls through 01:00, 02:00 and 03:00.
pub(super) fn ms_until_next_local_midnight(now: chrono::DateTime<Local>) -> u64 {
    const FALLBACK_MS: u64 = 60 * 60 * 1000;
    let Some(next_day) = now.date_naive().succ_opt() else {
        return FALLBACK_MS;
    };
    for hour in 0..=3 {
        let Some(naive) = next_day.and_hms_opt(hour, 0, 0) else {
            continue;
        };
        if let Some(boundary) = naive.and_local_timezone(Local).earliest() {
            let delta_ms = boundary.signed_duration_since(now).num_milliseconds();
            return u64::try_from(delta_ms).unwrap_or(0);
        }
    }
    FALLBACK_MS
}

pub(super) fn is_analog(widget: &Widget) -> bool {
    widget.kind == WidgetKind::Clock && widget.value("style") == CLOCK_STYLE_ANALOG
}

/// Hand positions as fractions of a full turn, clockwise from 12 o'clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct HandTurns {
    pub(super) hour: f32,
    pub(super) minute: f32,
    pub(super) second: f32,
}

pub(super) fn hand_turns(time: WallTime) -> HandTurns {
    let hour = f32::from(time.hour % 12);
    let minute = f32::from(time.minute);
    let second = f32::from(time.second);
    HandTurns {
        hour: (hour + minute / 60.0 + second / 3600.0) / 12.0,
        minute: (minute + second / 60.0) / 60.0,
        second: second / 60.0,
    }
}

/// Distance-based anti-aliased coverage of a capsule from `from` to `to`.
pub(super) fn segment_coverage(
    px: f32,
    py: f32,
    from: (f32, f32),
    to: (f32, f32),
    half: f32,
) -> f32 {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len_sq = (dx * dx + dy * dy).max(f32::EPSILON);
    let t = (((px - from.0) * dx + (py - from.1) * dy) / len_sq).clamp(0.0, 1.0);
    let (ex, ey) = (from.0 + dx * t - px, from.1 + dy * t - py);
    (half + 0.5 - (ex * ex + ey * ey).sqrt()).clamp(0.0, 1.0)
}

/// Composites `color` over a non-premultiplied RGBA pixel.
pub(super) fn over(pixel: &mut [f32; 4], color: Rgb, coverage: f32) {
    if coverage <= 0.0 {
        return;
    }
    let below = pixel[3] * (1.0 - coverage);
    let alpha = coverage + below;
    for (channel, value) in pixel[..3]
        .iter_mut()
        .zip([color.red, color.green, color.blue])
    {
        *channel = (f32::from(value) * coverage + *channel * below) / alpha;
    }
    pixel[3] = alpha;
}

type Hand = (Rgb, (f32, f32), (f32, f32), f32);

/// The part of an analog face that never moves between seconds: its ticks, for one size and color.
struct TickLayer {
    size: u32,
    color: Rgb,
    pixels: Vec<[f32; 4]>,
    bytes: Vec<u8>,
}

/// Faces kept per thread: enough for two analog clocks of different size or color.
const TICK_LAYERS: usize = 2;

thread_local! {
    static TICK_LAYER_CACHE: std::cell::RefCell<Vec<TickLayer>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn face_point(center: f32, turn: f32, r: f32) -> (f32, f32) {
    let angle = turn * std::f32::consts::TAU;
    (center + r * angle.sin(), center - r * angle.cos())
}

fn face_bytes(pixel: [f32; 4]) -> [u8; 4] {
    [
        pixel[0].round() as u8,
        pixel[1].round() as u8,
        pixel[2].round() as u8,
        (pixel[3] * 255.0).round() as u8,
    ]
}

fn tick_layer(size: u32, color: Rgb) -> TickLayer {
    let side = size as f32;
    let center = side / 2.0;
    let radius = center - 1.0;
    let hour_half = (side * 0.012).max(0.6);
    let minute_half = (side * 0.005).max(0.5);
    // Each tick is a radial capsule: every point on it lies between `inner` and `radius` from the
    // centre. A pixel whose centre is outside `[near, far]` is at least `half + 0.5` from the tick,
    // so its coverage is zero and the evaluation is skipped. The 1.5 px margin (instead of 0.5)
    // keeps the cull conservative under f32 rounding; it never changes a visible pixel.
    #[allow(clippy::type_complexity)]
    let ticks: Vec<((f32, f32), (f32, f32), f32, f32, f32)> = (0..60)
        .map(|minute| {
            let turn = minute as f32 / 60.0;
            let (inner, half) = if minute % 5 == 0 {
                (radius * 0.84, hour_half)
            } else {
                (radius * 0.95, minute_half)
            };
            (
                face_point(center, turn, inner),
                face_point(center, turn, radius),
                half,
                inner - half - 1.5,
                radius + half + 1.5,
            )
        })
        .collect();
    // Pixels at or inside every tick's `near` bound are culled before the tick loop. The gate is
    // the smallest `near`, so it can never skip a pixel that some tick would still evaluate.
    let ring_min = ticks
        .iter()
        .fold(f32::INFINITY, |min, tick| min.min(tick.3));
    let mut pixels = vec![[0.0f32; 4]; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let dist = (px - center).hypot(py - center);
            if dist >= ring_min {
                let pixel = &mut pixels[(y * size + x) as usize];
                for &(from, to, half, near, far) in &ticks {
                    if dist > near && dist < far {
                        over(pixel, color, segment_coverage(px, py, from, to, half));
                    }
                }
            }
        }
    }
    let mut bytes = Vec::with_capacity(pixels.len() * 4);
    for &pixel in &pixels {
        bytes.extend(face_bytes(pixel));
    }
    TickLayer {
        size,
        color,
        pixels,
        bytes,
    }
}

/// Copies the tick layer and redraws only the pixels a hand or the hub can reach.
fn draw_hands(layer: &TickLayer, hands: &[Hand]) -> Vec<u8> {
    let size = layer.size;
    let mut bytes = layer.bytes.clone();
    for &(_, from, to, half) in hands {
        // Coverage is zero from `half + 0.5` away; the extra pixel absorbs f32 rounding.
        let reach = half + 1.5;
        let low = |a: f32, b: f32| ((a.min(b) - reach).max(0.0) as u32).min(size - 1);
        let high = |a: f32, b: f32| ((a.max(b) + reach).max(0.0) as u32).min(size - 1);
        for y in low(from.1, to.1)..=high(from.1, to.1) {
            for x in low(from.0, to.0)..=high(from.0, to.0) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let index = (y * size + x) as usize;
                // Always composited from the tick layer with every hand, so a pixel visited by
                // two boxes gets the same value twice.
                let mut pixel = layer.pixels[index];
                for &(color, from, to, half) in hands {
                    over(&mut pixel, color, segment_coverage(px, py, from, to, half));
                }
                bytes[index * 4..index * 4 + 4].copy_from_slice(&face_bytes(pixel));
            }
        }
    }
    bytes
}

/// RGBA8 analog face: 60 ticks (5-minute ticks heavier), hour/minute hands,
/// accent-colored second hand and hub. Numerals are HTML nodes, not pixels.
pub(crate) fn analog_face_pixels(size: u32, time: WallTime, hands: Rgb, accent: Rgb) -> Vec<u8> {
    let size = size.max(1);
    let side = size as f32;
    let center = side / 2.0;
    let radius = center - 1.0;
    let turns = hand_turns(time);
    // The hub is a zero-length capsule drawn over the hands.
    let geometry = [
        (hands, turns.hour, -0.12, 0.5, side * 0.028),
        (hands, turns.minute, -0.12, 0.78, side * 0.018),
        (accent, turns.second, -0.25, 0.9, (side * 0.006).max(0.6)),
        (hands, 0.0, 0.0, 0.0, side * 0.035),
    ]
    .map(|(color, turn, from, to, half): (Rgb, f32, f32, f32, f32)| {
        (
            color,
            face_point(center, turn, radius * from),
            face_point(center, turn, radius * to),
            half,
        )
    });
    TICK_LAYER_CACHE.with_borrow_mut(|cache| {
        let found = cache
            .iter()
            .position(|layer| layer.size == size && layer.color == hands);
        let index = found.unwrap_or_else(|| {
            if cache.len() == TICK_LAYERS {
                cache.remove(0);
            }
            cache.push(tick_layer(size, hands));
            cache.len() - 1
        });
        draw_hands(&cache[index], &geometry)
    })
}

pub(super) fn color(rgb: Rgb, alpha: u8) -> UiColor {
    UiColor {
        r: rgb.red,
        g: rgb.green,
        b: rgb.blue,
        a: alpha,
    }
}

pub(super) fn percent_to_alpha(percent: i64) -> u8 {
    ((percent.clamp(0, 100) * 255 + 50) / 100) as u8
}

pub(crate) fn ring_pixels(
    size: u32,
    thickness: f32,
    percent: u8,
    ring: Rgb,
    track: Rgb,
) -> Vec<u8> {
    let size = size.max(1);
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let center = size as f32 / 2.0;
    let half = (thickness / 2.0).clamp(0.5, center);
    let radius = center - half - 0.5;
    let fraction = f32::from(percent.min(100)) / 100.0;
    let cap = |angle: f32| {
        let theta = angle * std::f32::consts::TAU;
        (center + radius * theta.sin(), center - radius * theta.cos())
    };
    let (start_x, start_y) = cap(0.0);
    let (end_x, end_y) = cap(fraction);
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let dx = px - center;
            let dy = py - center;
            let distance = (dx * dx + dy * dy).sqrt();
            // Every arc, cap and track pixel lies within `half + 0.5` of the ring circle, so the
            // rest of the square has zero alpha and skips the trigonometry. The extra pixel of
            // margin covers rounding.
            if (distance - radius).abs() > half + 1.5 {
                continue;
            }
            let coverage = (half + 0.5 - (distance - radius).abs()).clamp(0.0, 1.0);
            let near = |cx: f32, cy: f32| {
                let ex = px - cx;
                let ey = py - cy;
                (half + 0.5 - (ex * ex + ey * ey).sqrt()).clamp(0.0, 1.0)
            };
            let mut angle = dx.atan2(-dy) / std::f32::consts::TAU;
            if angle < 0.0 {
                angle += 1.0;
            }
            let on_arc = fraction > 0.0 && angle <= fraction;
            let cap_coverage = if fraction > 0.0 {
                near(start_x, start_y).max(near(end_x, end_y))
            } else {
                0.0
            };
            let arc_coverage = if on_arc { coverage } else { 0.0 }.max(cap_coverage);
            let track_coverage = coverage * (1.0 - arc_coverage);
            let alpha = arc_coverage + track_coverage * 0.55;
            if alpha <= 0.0 {
                continue;
            }
            let mix = |a: u8, b: u8| {
                let total = f32::from(a) * arc_coverage + f32::from(b) * track_coverage * 0.55;
                (total / alpha).round().clamp(0.0, 255.0) as u8
            };
            let index = ((y * size + x) * 4) as usize;
            pixels[index] = mix(ring.red, track.red);
            pixels[index + 1] = mix(ring.green, track.green);
            pixels[index + 2] = mix(ring.blue, track.blue);
            pixels[index + 3] = (alpha.min(1.0) * 255.0).round() as u8;
        }
    }
    pixels
}

#[cfg(test)]
#[path = "bench_pixels.rs"]
mod bench_pixels;

#[cfg(test)]
mod face_cache_tests {
    use super::*;

    /// Every layer composited over every pixel, without cache or culling.
    fn full_face(size: u32, time: WallTime, hands: Rgb, accent: Rgb) -> Vec<u8> {
        let side = size as f32;
        let center = side / 2.0;
        let radius = center - 1.0;
        let turns = hand_turns(time);
        let mut out = Vec::new();
        for y in 0..size {
            for x in 0..size {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut pixel = [0.0f32; 4];
                for minute in 0..60 {
                    let (inner, half) = if minute % 5 == 0 {
                        (0.84, (side * 0.012).max(0.6))
                    } else {
                        (0.95, (side * 0.005).max(0.5))
                    };
                    let turn = minute as f32 / 60.0;
                    let from = face_point(center, turn, radius * inner);
                    let to = face_point(center, turn, radius);
                    over(&mut pixel, hands, segment_coverage(px, py, from, to, half));
                }
                let mut draw = |color, turn, from: f32, to: f32, half| {
                    let from = face_point(center, turn, radius * from);
                    let to = face_point(center, turn, radius * to);
                    over(&mut pixel, color, segment_coverage(px, py, from, to, half));
                };
                draw(hands, turns.hour, -0.12, 0.5, side * 0.028);
                draw(hands, turns.minute, -0.12, 0.78, side * 0.018);
                draw(accent, turns.second, -0.25, 0.9, (side * 0.006).max(0.6));
                draw(hands, 0.0, 0.0, 0.0, side * 0.035);
                out.extend(face_bytes(pixel));
            }
        }
        out
    }

    #[test]
    fn cached_face_matches_full_render() {
        let white = Rgb::new(255, 255, 255);
        let dark = Rgb::new(20, 20, 20);
        let accent = Rgb::new(239, 64, 72);
        // Repeated sizes hit the cache; the third entry evicts one.
        for (size, color) in [
            (96, white),
            (96, white),
            (97, dark),
            (192, white),
            (96, white),
        ] {
            for (hour, minute, second) in [(0, 0, 0), (10, 8, 37), (4, 38, 22), (23, 59, 59)] {
                let time = WallTime {
                    year: 2026,
                    month: 12,
                    day: 30,
                    weekday: 3,
                    hour,
                    minute,
                    second,
                };
                assert_eq!(
                    analog_face_pixels(size, time, color, accent),
                    full_face(size, time, color, accent),
                    "size {size} at {hour}:{minute}:{second}"
                );
            }
        }
    }
}
