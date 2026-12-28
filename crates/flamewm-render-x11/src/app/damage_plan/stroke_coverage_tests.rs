use super::*;
use std::collections::HashSet;

const VIEW: (u32, u32) = (200, 120);

fn full_region() -> PixelRegion {
    PixelRegion {
        x: 0,
        y: 0,
        width: VIEW.0,
        height: VIEW.1,
    }
}

fn fill(rect: Rect, color: Color, radius: f32) -> PaintCommand {
    PaintCommand::FillRect {
        rect,
        color,
        radius,
    }
}

fn stroke(rect: Rect, color: Color, radius: f32, width: f32) -> PaintCommand {
    PaintCommand::StrokeRect {
        rect,
        color,
        radius,
        width,
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Fill {
        rect: Rect,
        color: Color,
        radius: u32,
    },
    Stroke {
        rect: Rect,
        color: Color,
        radius: u32,
        thickness: u32,
    },
}

fn scaled(rect: Rect, scale: f32) -> Rect {
    Rect {
        x: rect.x * scale,
        y: rect.y * scale,
        width: rect.width * scale,
        height: rect.height * scale,
    }
}

/// Oracle primitive conversion. It mirrors only the documented scale-then-round geometry,
/// never the row-run implementation being tested.
fn shapes(commands: &[PaintCommand], scale: f32) -> Option<Vec<(Shape, Vec<Rect>)>> {
    let mut shapes = Vec::new();
    let mut clips = Vec::new();
    for command in commands {
        match command {
            PaintCommand::PushClip { rect } => clips.push(scaled(*rect, scale)),
            PaintCommand::PopClip => {
                clips.pop();
            }
            PaintCommand::FillRect {
                rect,
                color,
                radius,
            } => {
                let device = scaled(*rect, scale);
                let w = device.width.round().max(0.0) as u32;
                let h = device.height.round().max(0.0) as u32;
                if *color != Color::TRANSPARENT && w > 0 && h > 0 {
                    shapes.push((
                        Shape::Fill {
                            rect: device,
                            color: *color,
                            radius: clamp_radius(w, h, (*radius * scale).round().max(0.0) as u32),
                        },
                        clips.clone(),
                    ));
                }
            }
            PaintCommand::StrokeRect {
                rect,
                color,
                width,
                radius,
            } => {
                let device = scaled(*rect, scale);
                let w = device.width.round().max(0.0) as u32;
                let h = device.height.round().max(0.0) as u32;
                if *color != Color::TRANSPARENT && w > 0 && h > 0 {
                    let thickness = (*width * scale).round().clamp(1.0, 8.0) as u32;
                    let thickness = thickness.min(w / 2).min(h / 2).max(1);
                    shapes.push((
                        Shape::Stroke {
                            rect: device,
                            color: *color,
                            radius: clamp_radius(w, h, (*radius * scale).round().max(0.0) as u32),
                            thickness,
                        },
                        clips.clone(),
                    ));
                }
            }
            _ => return None,
        }
    }
    Some(shapes)
}

/// Analytic coverage of one sub-scanline: horizontal overlap of a quarter-circle-bounded
/// rect with one device column. This is geometry maths, not a row-run or AA-primitive call.
fn row_overlap(rect: Rect, radius: u32, px: i32, y: f32) -> f32 {
    let (y, top, bottom, px) = (
        f64::from(y),
        f64::from(rect.y),
        f64::from(rect.y + rect.height),
        f64::from(px),
    );
    if y < top || y >= bottom {
        return 0.0;
    }
    // Radius 1 is anti-aliased by the painter too (e95150469); only radius 0 is square.
    let (left, right) = if radius == 0 {
        (f64::from(rect.x), f64::from(rect.x + rect.width))
    } else {
        let r = f64::from(radius);
        let dist = (y - top).min(bottom - y);
        if dist >= r {
            (f64::from(rect.x), f64::from(rect.x + rect.width))
        } else {
            let dy = r - dist;
            let dx = (r * r - dy * dy).max(0.0).sqrt();
            let edge = r - dx;
            (
                f64::from(rect.x) + edge,
                f64::from(rect.x + rect.width) - edge,
            )
        }
    };
    (right.min(px + 1.0) - left.max(px)).clamp(0.0, 1.0) as f32
}

/// Four sub-scanlines with exact analytic x-overlap. Sub-pixel coverage values must match
/// the painter's accumulation closely enough for u8 premultiplied rounding to agree; point
/// sampling at pixel centres loses the thin outer corner columns the painter still paints.
fn analytic_coverage(shape: Shape, px: i32, py: i32, clips: &[Rect]) -> f32 {
    let is_fill = matches!(shape, Shape::Fill { .. });
    let fill_clip = match shape {
        Shape::Fill { rect, .. } if !clips.is_empty() => stack_bounds(clips)
            .and_then(|bounds| intersect(rect, bounds))
            .map(|part| {
                let left = part.x.round() as i32;
                let top = part.y.round() as i32;
                (
                    left,
                    top,
                    left + part.width.round() as i32,
                    top + part.height.round() as i32,
                )
            }),
        Shape::Fill { .. } | Shape::Stroke { .. } => None,
    };
    let clip_ok = if is_fill {
        match fill_clip {
            Some((left, top, right, bottom)) => {
                px >= left && px < right && py >= top && py < bottom
            }
            None => clips.is_empty(),
        }
    } else {
        clips.iter().all(|clip| {
            px >= clip.x.ceil() as i32
                && px < (clip.x + clip.width).floor() as i32
                && py >= clip.y.ceil() as i32
                && py < (clip.y + clip.height).floor() as i32
        })
    };
    if !clip_ok {
        return 0.0;
    }
    let (rect, radius) = match shape {
        Shape::Fill { rect, radius, .. } | Shape::Stroke { rect, radius, .. } => (rect, radius),
    };
    let inner = match shape {
        Shape::Stroke {
            rect, thickness, ..
        } => {
            let t = thickness as f32;
            Some((
                Rect {
                    x: rect.x + t,
                    y: rect.y + t,
                    width: (rect.width - 2.0 * t).max(0.0),
                    height: (rect.height - 2.0 * t).max(0.0),
                },
                radius.saturating_sub(thickness),
            ))
        }
        Shape::Fill { .. } => None,
    };
    let mut total = 0.0;
    for sy in 0..4u32 {
        let y = py as f32 + (sy as f32 + 0.5) / 4.0;
        let outer = row_overlap(rect, radius, px, y);
        let coverage = match inner {
            None => outer,
            Some((inner_rect, inner_radius)) => {
                (outer - row_overlap(inner_rect, inner_radius, px, y)).clamp(0.0, 1.0)
            }
        };
        total += coverage;
    }
    (total / 4.0).min(1.0)
}

fn oracle_pixel(color: Color, coverage: f32) -> [u8; 4] {
    let a = (f32::from(color.a) * coverage).round() as u8;
    let premul = |value: u8| ((u32::from(value) * u32::from(a) + 127) / 255) as u8;
    [premul(color.r), premul(color.g), premul(color.b), a]
}

fn oracle_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let inv = 255u32 - u32::from(src[3]);
    let mut out = [0u8; 4];
    for index in 0..4 {
        out[index] =
            (u32::from(src[index]) + (u32::from(dst[index]) * inv + 127) / 255).min(255) as u8;
    }
    out
}

fn oracle_pixels(commands: &[PaintCommand], scale: f32, region: PixelRegion) -> Vec<[u8; 4]> {
    let shapes = shapes(commands, scale).expect("oracle supports the test commands");
    let mut pixels = vec![[0u8; 4]; region.area() as usize];
    for (shape, clips) in shapes {
        let (rect, color) = match shape {
            Shape::Fill { rect, color, .. } | Shape::Stroke { rect, color, .. } => (rect, color),
        };
        let x0 = rect.x.round() as i32;
        let y0 = rect.y.round() as i32;
        let w = rect.width.round().max(0.0) as u32;
        let h = rect.height.round().max(0.0) as u32;
        for row in 0..h {
            for col in 0..w {
                let px = x0 + col as i32;
                let py = y0 + row as i32;
                if px < region.x
                    || py < region.y
                    || px >= region.x + region.width as i32
                    || py >= region.y + region.height as i32
                {
                    continue;
                }
                let coverage = analytic_coverage(shape, px, py, &clips);
                if coverage <= 0.0 {
                    continue;
                }
                let index =
                    (py - region.y) as usize * region.width as usize + (px - region.x) as usize;
                pixels[index] = oracle_over(pixels[index], oracle_pixel(color, coverage));
            }
        }
    }
    pixels
}

fn assert_exact(
    label: &str,
    old: Vec<PaintCommand>,
    new: Vec<PaintCommand>,
    scale: f32,
    region: PixelRegion,
    viewport: (u32, u32),
) -> Vec<PixelRegion> {
    let before = oracle_pixels(&old, scale, region);
    let after = oracle_pixels(&new, scale, region);
    let mut expected = HashSet::new();
    for (index, (a, b)) in before.iter().zip(&after).enumerate() {
        if a != b {
            expected.insert((
                region.x + (index % region.width as usize) as i32,
                region.y + (index / region.width as usize) as i32,
            ));
        }
    }
    let actual = stroke_coverage_xor(&old, &new, scale, region, viewport).expect(label);
    let mut seen = HashSet::new();
    for strip in &actual {
        for dy in 0..strip.height as i32 {
            for dx in 0..strip.width as i32 {
                assert!(
                    seen.insert((strip.x + dx, strip.y + dy)),
                    "{label}: output strips must not overlap"
                );
            }
        }
    }
    assert_eq!(
        seen, expected,
        "{label}: emitted pixels must equal the oracle exactly"
    );
    actual
}

#[test]
fn xor_is_exact_for_horizontal_vertical_and_diagonal_change() {
    let color = Color::rgb(10, 20, 30);
    let base = Rect::new(20.0, 20.0, 30.0, 20.0);
    for (label, next) in [
        ("horizontal grow", Rect::new(20.0, 20.0, 40.0, 20.0)),
        ("horizontal shrink", Rect::new(20.0, 20.0, 18.0, 20.0)),
        ("vertical grow", Rect::new(20.0, 20.0, 30.0, 30.0)),
        ("vertical shrink", Rect::new(20.0, 20.0, 30.0, 12.0)),
        ("diagonal grow", Rect::new(25.0, 25.0, 40.0, 30.0)),
        ("diagonal shrink", Rect::new(24.0, 24.0, 20.0, 14.0)),
    ] {
        assert_exact(
            label,
            vec![fill(base, color, 0.0)],
            vec![fill(next, color, 0.0)],
            1.0,
            full_region(),
            VIEW,
        );
    }
}

#[test]
fn xor_is_exact_for_toggles_and_identical_lists() {
    let rect = Rect::new(30.0, 30.0, 24.0, 18.0);
    let color = Color::rgb(40, 90, 130);
    let added = fill(rect, color, 0.0);
    assert_exact(
        "fill added",
        vec![],
        vec![added.clone()],
        1.0,
        full_region(),
        VIEW,
    );
    assert_exact(
        "fill removed",
        vec![added.clone()],
        vec![],
        1.0,
        full_region(),
        VIEW,
    );
    let ring = stroke(rect, color, 0.0, 3.0);
    assert_exact(
        "stroke added",
        vec![],
        vec![ring.clone()],
        1.0,
        full_region(),
        VIEW,
    );
    assert_exact(
        "stroke removed",
        vec![ring],
        vec![],
        1.0,
        full_region(),
        VIEW,
    );
    let pair = [added];
    assert_eq!(
        stroke_coverage_xor(&pair, &pair, 1.0, full_region(), VIEW),
        Some(Vec::new())
    );
}

#[test]
fn xor_is_exact_for_thin_and_zero_width_strokes() {
    let rect = Rect::new(40.0, 40.0, 30.0, 24.0);
    let color = Color::rgb(200, 210, 220);
    for (label, old_width, new_width) in [
        ("zero width still paints one pixel", 0.0, 3.0),
        ("one to two pixels", 1.0, 2.0),
        ("far above half height clamps", 9.0, 4.0),
    ] {
        assert_exact(
            label,
            vec![stroke(rect, color, 0.0, old_width)],
            vec![stroke(rect, color, 0.0, new_width)],
            1.0,
            full_region(),
            VIEW,
        );
    }
}

#[test]
fn xor_is_exact_for_radius_eight_corners() {
    let rect = Rect::new(30.0, 30.0, 40.0, 30.0);
    let color = Color::rgb(120, 140, 160);
    assert_exact(
        "rounded fill grow",
        vec![fill(rect, color, 8.0)],
        vec![fill(Rect::new(30.0, 30.0, 50.0, 30.0), color, 8.0)],
        1.0,
        full_region(),
        VIEW,
    );
    assert_exact(
        "rounded stroke grow",
        vec![stroke(rect, color, 8.0, 3.0)],
        vec![stroke(Rect::new(30.0, 30.0, 50.0, 30.0), color, 8.0, 3.0)],
        1.0,
        full_region(),
        VIEW,
    );
}

#[test]
fn xor_is_exact_at_fractional_ui_scales() {
    let color = Color::rgb(90, 100, 110);
    for scale in [1.25, 1.5] {
        assert_exact(
            "fractional scale fill",
            vec![fill(Rect::new(20.0, 20.0, 16.0, 12.0), color, 0.0)],
            vec![fill(Rect::new(20.0, 20.0, 24.0, 12.0), color, 0.0)],
            scale,
            full_region(),
            VIEW,
        );
        assert_exact(
            "fractional scale stroke",
            vec![stroke(Rect::new(20.0, 20.0, 16.0, 12.0), color, 3.0, 2.0)],
            vec![stroke(Rect::new(24.0, 20.0, 16.0, 12.0), color, 3.0, 2.0)],
            scale,
            full_region(),
            VIEW,
        );
    }
}

#[test]
fn xor_is_exact_under_a_scaled_clip_stack() {
    let color = Color::rgb(60, 70, 80);
    let push = PaintCommand::PushClip {
        rect: Rect::new(30.0, 30.0, 40.0, 20.0),
    };
    let cut = |rect| vec![push.clone(), fill(rect, color, 0.0), PaintCommand::PopClip];
    assert_exact(
        "shrink cut by push clip",
        cut(Rect::new(20.0, 20.0, 60.0, 40.0)),
        cut(Rect::new(20.0, 20.0, 45.0, 40.0)),
        1.0,
        full_region(),
        VIEW,
    );
    let clip = |rect| {
        vec![
            PaintCommand::PushClip { rect },
            fill(Rect::new(20.0, 20.0, 80.0, 40.0), color, 0.0),
            PaintCommand::PopClip,
        ]
    };
    assert_exact(
        "clip edge moved",
        clip(Rect::new(30.0, 30.0, 20.0, 20.0)),
        clip(Rect::new(40.0, 30.0, 20.0, 20.0)),
        1.0,
        full_region(),
        VIEW,
    );
}

#[test]
fn xor_is_exact_for_fractional_fill_clip() {
    let color = Color::rgb(60, 70, 80);
    let fractional = |rect| {
        vec![
            PaintCommand::PushClip {
                rect: Rect::new(10.2, 10.4, 20.3, 16.7),
            },
            fill(rect, color, 0.0),
            PaintCommand::PopClip,
        ]
    };
    assert_exact(
        "fractional clip fill shrinks past rounded edge",
        fractional(Rect::new(10.0, 10.0, 30.0, 28.0)),
        fractional(Rect::new(11.0, 10.0, 30.0, 28.0)),
        1.0,
        full_region(),
        VIEW,
    );
}

#[test]
fn xor_is_exact_for_translucent_fill_stroke_and_recolour() {
    let fill_color = Color {
        r: 200,
        g: 80,
        b: 60,
        a: 128,
    };
    let stroke_color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 200,
    };
    let rect = Rect::new(30.0, 30.0, 40.0, 24.0);
    assert_exact(
        "translucent stroke grow over translucent fill",
        vec![
            fill(rect, fill_color, 4.0),
            stroke(rect, stroke_color, 4.0, 3.0),
        ],
        vec![
            fill(rect, fill_color, 4.0),
            stroke(Rect::new(30.0, 30.0, 48.0, 24.0), stroke_color, 4.0, 3.0),
        ],
        1.0,
        full_region(),
        VIEW,
    );
    let recolour = Color {
        r: 200,
        g: 80,
        b: 61,
        a: 128,
    };
    assert_exact(
        "translucent recolour",
        vec![fill(rect, fill_color, 4.0)],
        vec![fill(rect, recolour, 4.0)],
        1.0,
        full_region(),
        VIEW,
    );
}

#[test]
fn redraw_counters_track_the_exact_xor_area() {
    let region = PixelRegion {
        x: 20,
        y: 20,
        width: 20,
        height: 10,
    };
    let rect = Rect::new(20.0, 20.0, 20.0, 10.0);
    let strips = assert_exact(
        "counter region",
        vec![],
        vec![fill(rect, Color::rgb(10, 20, 30), 0.0)],
        1.0,
        region,
        VIEW,
    );
    let area: u64 = strips.iter().map(|strip| strip.area()).sum();
    assert_eq!(area, 200);
    let mut counters = RedrawCounters::default();
    counters.record(RedrawPlan::Region(region), VIEW, 1, false);
    assert_eq!(counters.clip_area_px, area);
    assert_eq!(counters.copy_area_px, area);
    assert!(area * 100 < u64::from(VIEW.0) * u64::from(VIEW.1));
}
