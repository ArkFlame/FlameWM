//! Benchmarks for damage computation: command diffing, strip unions, coverage XOR and planning.

use std::collections::HashSet;
use std::hint::black_box;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const VIEWPORT: (u32, u32) = (2560, 1440);

fn fill(i: usize, shade: u8) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect {
            x: (i % 32) as f32 * 80.0,
            y: (i / 32 % 60) as f32 * 24.0,
            width: 76.0,
            height: 22.0,
        },
        color: Color {
            r: shade,
            g: i as u8,
            b: (i >> 8) as u8,
            a: 255,
        },
        radius: 4.0,
    }
}

fn scene(count: usize) -> Vec<PaintCommand> {
    (0..count).map(|i| fill(i, 40)).collect()
}

/// `scene(count)` with `changes` commands recoloured, spread evenly.
fn recoloured(count: usize, changes: usize) -> Vec<PaintCommand> {
    let mut out = scene(count);
    for n in 0..changes {
        let i = n * count / changes;
        out[i] = fill(i, 200);
    }
    out
}

/// Commands, changed commands.
const CASES: [(usize, usize); 4] = [(200, 1), (200, 16), (2000, 1), (2000, 24)];

/// Quadratic-table LCS over the middle left after trimming: the textbook alternative to Myers.
fn lcs_table(old: &[PaintCommand], new: &[PaintCommand]) -> usize {
    let (a, b) = changed_command_spans(old, new);
    let mut row = vec![0u32; b.len() + 1];
    for x in a {
        let mut diagonal = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if x == y {
                diagonal + 1
            } else {
                above.max(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()] as usize
}

#[test]
#[ignore = "benchmark"]
fn bench_command_lcs() {
    for (count, changes) in CASES {
        let old = scene(count);
        let mut new = recoloured(count, changes);
        // One insertion shifts every later command, which defeats index pairing.
        new.insert(1, fill(5, 90));
        let variant = |name: &str| format!("{name}_changes{changes}");
        harness::bench("command_lcs", &variant("current"), count, || {
            black_box(unmatched_command_flags(black_box(&old), black_box(&new)));
        });
        harness::bench("command_lcs", &variant("lcs_table"), count, || {
            black_box(lcs_table(black_box(&old), black_box(&new)));
        });
        harness::bench("command_lcs", &variant("trim_only"), count, || {
            black_box(changed_command_spans(black_box(&old), black_box(&new)));
        });
    }
}

/// Changed bounds deduplicated through a hash set instead of `Vec::contains`.
fn regions_hashed(old: &[PaintCommand], new: &[PaintCommand]) -> Option<Vec<PixelRegion>> {
    let mut seen = HashSet::new();
    let mut regions = Vec::new();
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        for command in [before, after] {
            let bounds = command_bounds_at(command, VIEWPORT, 1.0)?;
            if seen.insert((bounds.x, bounds.y, bounds.width, bounds.height)) {
                regions.push(bounds);
            }
        }
    }
    Some(disjoint_union(regions))
}

#[test]
#[ignore = "benchmark"]
fn bench_command_diff() {
    for (count, changes) in [(200, 1), (200, 32), (2000, 32), (2000, 1000)] {
        let old = scene(count);
        let new = recoloured(count, changes);
        let variant = |name: &str| format!("{name}_changes{changes}");
        harness::bench("command_diff", &variant("current_union"), count, || {
            black_box(diff_commands_at(
                black_box(&old),
                black_box(&new),
                VIEWPORT,
                1.0,
            ));
        });
        harness::bench("command_diff", &variant("current_regions"), count, || {
            black_box(diff_command_regions_at(
                black_box(&old),
                black_box(&new),
                VIEWPORT,
                1.0,
            ));
        });
        harness::bench("command_diff", &variant("regions_hashed"), count, || {
            black_box(regions_hashed(black_box(&old), black_box(&new)));
        });
    }
}

/// Overlapping rects: a diagonal drag trail.
fn trail(count: usize, step: i32) -> Vec<PixelRegion> {
    (0..count)
        .map(|i| PixelRegion {
            x: i as i32 * step,
            y: i as i32 * step / 2,
            width: 120,
            height: 80,
        })
        .collect()
}

/// Union by y bands: cut at every rect edge, merge the x intervals inside each band.
fn union_bands(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut edges: Vec<i32> = rects
        .iter()
        .flat_map(|r| [r.y, r.y + r.height as i32])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let mut out = Vec::new();
    let mut spans: Vec<(i32, i32)> = Vec::new();
    for band in edges.windows(2) {
        spans.clear();
        spans.extend(
            rects
                .iter()
                .filter(|r| r.y <= band[0] && r.y + r.height as i32 >= band[1])
                .map(|r| (r.x, r.x + r.width as i32)),
        );
        spans.sort_unstable();
        let mut open: Option<(i32, i32)> = None;
        for &(x0, x1) in spans.iter().chain([(i32::MAX, i32::MAX)].iter()) {
            match open {
                Some((start, end)) if x0 <= end => open = Some((start, end.max(x1))),
                _ => {
                    if let Some((start, end)) = open {
                        out.push(PixelRegion {
                            x: start,
                            y: band[0],
                            width: (end - start) as u32,
                            height: (band[1] - band[0]) as u32,
                        });
                    }
                    open = Some((x0, x1));
                }
            }
        }
    }
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_disjoint_union() {
    for (count, step) in [(4, 16), (16, 16), (64, 16), (64, 200)] {
        let rects = trail(count, step);
        let variant = |name: &str| format!("{name}_step{step}");
        harness::bench("disjoint_union", &variant("current"), count, || {
            black_box(disjoint_union(black_box(rects.clone())));
        });
        harness::bench("disjoint_union", &variant("y_bands"), count, || {
            black_box(union_bands(black_box(&rects.clone())));
        });
        harness::bench("disjoint_union", &variant("bounding_box"), count, || {
            black_box(bounding_region(black_box(&rects.clone())));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_coverage_xor() {
    // A moving selection marquee over a few icons: small box, then most of a 1440p desktop.
    for (width, height) in [(200u32, 120u32), (1920, 1080)] {
        let marquee = |grow: f32| {
            let mut list = scene(12);
            list.push(PaintCommand::StrokeRect {
                rect: Rect {
                    x: 4.0,
                    y: 4.0,
                    width: width as f32 - 16.0 + grow,
                    height: height as f32 - 16.0 + grow,
                },
                color: Color {
                    r: 90,
                    g: 140,
                    b: 255,
                    a: 180,
                },
                width: 1.0,
                radius: 2.0,
            });
            list
        };
        let (old, new) = (marquee(0.0), marquee(6.0));
        let region = PixelRegion {
            x: 0,
            y: 0,
            width,
            height,
        };
        let scale = width as usize * height as usize;
        let mut out = Vec::new();
        harness::bench("coverage_xor", "current", scale, || {
            black_box(region_strips_into(
                black_box(&old),
                black_box(&new),
                1.0,
                region,
                VIEWPORT,
                &mut out,
            ));
        });
        harness::bench("coverage_xor", "command_bounds", scale, || {
            black_box(command_bounds_strips_at(
                black_box(&old),
                black_box(&new),
                1.0,
                VIEWPORT,
            ));
        });
        harness::bench("coverage_xor", "tile_lcs", scale, || {
            black_box(changed_tile_strips(
                black_box(&old),
                black_box(&new),
                VIEWPORT,
            ));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_paint_plan() {
    for count in [1, 16, 64, 512] {
        let strips = trail(count, 3);
        let union = bounding_region(&strips).expect("strips are not empty");
        harness::bench("paint_plan", "current", count, || {
            black_box(plan_damage_paint(
                union,
                black_box(strips.clone()),
                VIEWPORT,
                damage_buffer_from_base(true),
                2000,
                false,
                false,
            ));
        });
        harness::bench("paint_plan", "exact_strips", count, || {
            black_box(plan_exact_strip_paint(
                union,
                black_box(strips.clone()),
                VIEWPORT,
                damage_buffer_from_base(true),
                2000,
                false,
                false,
            ));
        });
    }
}
