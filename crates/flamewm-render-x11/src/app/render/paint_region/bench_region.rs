//! Benchmarks for the region painter's pure work: command culling, strip merging, op planning and
//! the clipping of a repaint to one output's surface.

use std::hint::black_box;

use super::*;
use crate::app::damage_plan::{bounding_region, command_bounds_at, merge_region};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const VIEWPORT: (u32, u32) = (2560, 1440);

/// `count` disjoint 30x18 rects on a grid; `gap` 0 makes neighbours mergeable.
fn grid(count: usize, gap: i32) -> Vec<PixelRegion> {
    (0..count)
        .map(|i| PixelRegion {
            x: (i % 40) as i32 * (30 + gap),
            y: (i / 40) as i32 * (18 + gap),
            width: 30,
            height: 18,
        })
        .collect()
}

fn scene(count: usize) -> Vec<PaintCommand> {
    (0..count)
        .map(|i| {
            let x = (i % 32) as f32 * 80.0;
            let y = (i / 32 % 60) as f32 * 24.0;
            let color = flamewm_render_core::Color {
                r: i as u8,
                g: 80,
                b: 120,
                a: 255,
            };
            if i % 3 == 0 {
                PaintCommand::Text {
                    x,
                    y: y + 16.0,
                    color,
                    size: 13.0,
                    weight: 400,
                    text: "Documents".into(),
                    family: None,
                }
            } else {
                PaintCommand::FillRect {
                    rect: flamewm_render_core::Rect {
                        x,
                        y,
                        width: 76.0,
                        height: 22.0,
                    },
                    color,
                    radius: 4.0,
                }
            }
        })
        .collect()
}

/// The former painter loop: bounds recomputed for every command of every region.
fn cull_recompute(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let mut visits = 0;
    for region in regions {
        for command in commands {
            if command_bounds_at(command, VIEWPORT, 1.0).is_some_and(|b| b.intersects(*region)) {
                visits += 1;
            }
        }
    }
    visits
}

fn cull_cached_bounds(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let Some(bounds) = region_command_bounds(commands, VIEWPORT, 1.0) else {
        return 0;
    };
    let mut visits = 0;
    for region in regions {
        visits += bounds.iter().filter(|b| !culled(**b, *region)).count() as u64;
    }
    visits
}

/// Cached bounds, and a command outside the union of all regions is dropped once.
fn cull_union_first(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let Some(union) = bounding_region(regions) else {
        return 0;
    };
    let bounds: Vec<PixelRegion> = commands
        .iter()
        .filter_map(|command| command_bounds_at(command, VIEWPORT, 1.0))
        .filter(|b| b.intersects(union))
        .collect();
    let mut visits = 0;
    for region in regions {
        visits += bounds.iter().filter(|b| b.intersects(*region)).count() as u64;
    }
    visits
}

#[test]
#[ignore = "benchmark"]
fn bench_region_cull() {
    for (commands, regions) in [(200, 1), (200, 8), (2000, 8), (2000, 64)] {
        let commands_list = scene(commands);
        let strips = grid(regions, 50);
        let scale = commands * regions;
        harness::bench("region_cull", "recompute", scale, || {
            black_box(cull_recompute(
                black_box(&commands_list),
                black_box(&strips),
            ));
        });
        harness::bench("region_cull", "current", scale, || {
            black_box(cull_cached_bounds(
                black_box(&commands_list),
                black_box(&strips),
            ));
        });
        harness::bench("region_cull", "union_first", scale, || {
            black_box(cull_union_first(
                black_box(&commands_list),
                black_box(&strips),
            ));
        });
    }
}

/// Sort by row, then fold horizontal neighbours only.
fn merge_rows_sorted(regions: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut sorted = regions.to_vec();
    sorted.sort_unstable_by_key(|r| (r.y, r.height, r.x));
    let mut out: Vec<PixelRegion> = Vec::with_capacity(sorted.len());
    for region in sorted {
        match out.last_mut() {
            Some(last)
                if last.y == region.y
                    && last.height == region.height
                    && i64::from(last.x) + i64::from(last.width) == i64::from(region.x) =>
            {
                last.width += region.width;
            }
            _ => out.push(region),
        }
    }
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_region_merge() {
    for (count, gap) in [(8, 0), (8, 4), (256, 0), (256, 4)] {
        let strips = grid(count, gap);
        let variant = |name: &str| format!("{name}_gap{gap}");
        harness::bench("region_merge", &variant("current"), count, || {
            black_box(merge_adjacent_regions(black_box(&strips)));
        });
        harness::bench("region_merge", &variant("sorted_rows"), count, || {
            black_box(merge_rows_sorted(black_box(&strips)));
        });
    }
}

/// Overlap test over a y-sorted copy, stopping at the first rect below the current one.
fn overlap_sorted(regions: &[PixelRegion]) -> bool {
    let mut sorted = regions.to_vec();
    sorted.sort_unstable_by_key(|r| r.y);
    sorted.iter().enumerate().any(|(index, region)| {
        let bottom = i64::from(region.y) + i64::from(region.height);
        sorted[index + 1..]
            .iter()
            .take_while(|other| i64::from(other.y) < bottom)
            .any(|other| region.intersects(*other))
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_region_ops() {
    for count in [1, 8, 64, 256] {
        let strips = grid(count, 4);
        assert_eq!(regions_overlap(&strips), regions_overlap_pairwise(&strips));
        harness::bench("region_overlap", "pairwise", count, || {
            black_box(regions_overlap_pairwise(black_box(&strips)));
        });
        harness::bench("region_overlap", "current", count, || {
            black_box(regions_overlap(black_box(&strips)));
        });
        harness::bench("region_overlap", "sorted_sweep", count, || {
            black_box(overlap_sorted(black_box(&strips)));
        });
        harness::bench("region_ops", "current", count, || {
            black_box(region_ops(black_box(&strips), None, true));
        });
    }
}

/// One repaint clipped to each of two outputs: the second starts at x = 2560.
#[test]
#[ignore = "benchmark"]
fn bench_output_clip() {
    for count in [8, 64, 1024] {
        let strips: Vec<PixelRegion> = grid(count, 100)
            .into_iter()
            .map(|r| PixelRegion { x: r.x - 100, ..r })
            .collect();
        harness::bench("output_clip", "current", count, || {
            for surface in [VIEWPORT, (1920, 1080)] {
                for region in black_box(&strips) {
                    black_box(wire_clip_rect(*region, surface));
                }
            }
        });
        harness::bench("output_clip", "union_reject", count, || {
            let union = strips.iter().fold(None, |u, r| Some(merge_region(u, *r)));
            for surface in [VIEWPORT, (1920, 1080)] {
                if union.and_then(|u| wire_clip_rect(u, surface)).is_none() {
                    continue;
                }
                for region in black_box(&strips) {
                    black_box(wire_clip_rect(*region, surface));
                }
            }
        });
    }
}
