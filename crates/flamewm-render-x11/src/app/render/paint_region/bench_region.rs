//! Benchmarks for the region painter's pure work: command culling, strip merging, op planning and
//! the clipping of a repaint to one output's surface.
#![allow(clippy::needless_range_loop)] // bench scaffolding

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
        clip_variants(&strips, count);
    }
}

type Cull = fn(&[PaintCommand], &[PixelRegion]) -> u64;

fn bounds_of(commands: &[PaintCommand]) -> Vec<Option<PixelRegion>> {
    region_command_bounds(commands, VIEWPORT, 1.0).unwrap_or_default()
}

/// `(x0, y0, x1, y1)` widened so the ends cannot overflow.
fn edges(r: PixelRegion) -> [i64; 4] {
    let (x, y) = (i64::from(r.x), i64::from(r.y));
    [x, y, x + i64::from(r.width), y + i64::from(r.height)]
}

fn hits(a: [i64; 4], b: [i64; 4]) -> bool {
    (a[0] < b[2]) & (b[0] < a[2]) & (a[1] < b[3]) & (b[1] < a[3])
}

fn cull_commands_outer(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    bounds_of(commands)
        .iter()
        .map(|&b| regions.iter().filter(|&&r| !culled(b, r)).count() as u64)
        .sum()
}

fn cull_edge_cache(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let cached: Vec<Option<[i64; 4]>> = bounds_of(commands)
        .into_iter()
        .map(|b| b.map(edges))
        .collect();
    regions
        .iter()
        .map(|&r| {
            let r = edges(r);
            cached
                .iter()
                .filter(|b| b.is_none_or(|b| hits(b, r)))
                .count() as u64
        })
        .sum()
}

/// Commands without pixels are counted once per region and dropped from the scan.
fn cull_compacted(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let all = bounds_of(commands);
    let drawn: Vec<PixelRegion> = all.iter().filter_map(|&b| b).collect();
    let silent = (all.len() - drawn.len()) as u64;
    regions
        .iter()
        .map(|&r| silent + drawn.iter().filter(|b| b.intersects(r)).count() as u64)
        .sum()
}

fn cull_struct_of_arrays(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let all = bounds_of(commands);
    let drawn: Vec<[i64; 4]> = all.iter().filter_map(|&b| b.map(edges)).collect();
    let silent = (all.len() - drawn.len()) as u64;
    let column = |i: usize| drawn.iter().map(|e| e[i]).collect::<Vec<_>>();
    let (x0, y0, x1, y1) = (column(0), column(1), column(2), column(3));
    regions
        .iter()
        .map(|&r| {
            let r = edges(r);
            let count: u64 = (0..drawn.len())
                .map(|i| u64::from(hits([x0[i], y0[i], x1[i], y1[i]], r)))
                .sum();
            silent + count
        })
        .sum()
}

/// Top-sorted bounds: nothing starting at or below the region's bottom can meet it.
fn cull_sorted_by_top(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let all = bounds_of(commands);
    let mut drawn: Vec<PixelRegion> = all.iter().filter_map(|&b| b).collect();
    let silent = (all.len() - drawn.len()) as u64;
    drawn.sort_unstable_by_key(|b| b.y);
    regions
        .iter()
        .map(|&r| {
            let below = drawn.partition_point(|b| i64::from(b.y) < edges(r)[3]);
            silent + drawn[..below].iter().filter(|b| b.intersects(r)).count() as u64
        })
        .sum()
}

fn cull_bitmask(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let all = bounds_of(commands);
    regions
        .iter()
        .map(|&r| {
            all.chunks(64)
                .map(|chunk| {
                    let mask = chunk.iter().enumerate().fold(0_u64, |mask, (i, &b)| {
                        mask | (u64::from(!culled(b, r)) << i)
                    });
                    u64::from(mask.count_ones())
                })
                .sum::<u64>()
        })
        .sum()
}

fn cull_fold(commands: &[PaintCommand], regions: &[PixelRegion]) -> u64 {
    let all = bounds_of(commands);
    regions.iter().fold(0, |visits, &r| {
        all.iter()
            .fold(visits, |visits, &b| visits + u64::from(!culled(b, r)))
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_region_cull() {
    let variants: [(&str, Cull); 9] = [
        ("recompute", cull_recompute),
        ("union_first", cull_union_first),
        ("commands_outer", cull_commands_outer),
        ("edge_cache", cull_edge_cache),
        ("compacted", cull_compacted),
        ("struct_of_arrays", cull_struct_of_arrays),
        ("sorted_by_top", cull_sorted_by_top),
        ("bitmask_chunks", cull_bitmask),
        ("nested_fold", cull_fold),
    ];
    for (commands, regions) in [(200, 1), (200, 8), (2000, 8), (2000, 64)] {
        let commands_list = scene(commands);
        let strips = grid(regions, 50);
        let scale = commands * regions;
        let expected = cull_cached_bounds(&commands_list, &strips);
        harness::bench("region_cull", "current", scale, || {
            black_box(cull_cached_bounds(
                black_box(&commands_list),
                black_box(&strips),
            ));
        });
        for (name, cull) in variants {
            assert_eq!(cull(&commands_list, &strips), expected, "{name} {scale}");
            harness::bench("region_cull", name, scale, || {
                black_box(cull(black_box(&commands_list), black_box(&strips)));
            });
        }
    }
}

type Merge = fn(&[PixelRegion]) -> Option<Vec<PixelRegion>>;

fn mergeable(regions: &[PixelRegion]) -> bool {
    (2..=MERGE_MAX_REGIONS).contains(&regions.len())
}

/// The greedy pass with the slot search and merge swapped out.
fn greedy(
    regions: &[PixelRegion],
    mut place: impl FnMut(&mut Vec<PixelRegion>, PixelRegion),
) -> Option<Vec<PixelRegion>> {
    if !mergeable(regions) {
        return None;
    }
    let mut out = Vec::with_capacity(regions.len());
    for &region in regions {
        place(&mut out, region);
    }
    (out.len() < regions.len()).then_some(out)
}

fn place_iter_find(out: &mut Vec<PixelRegion>, region: PixelRegion) {
    let found = out
        .iter_mut()
        .find_map(|slot| merge_pair(*slot, region).map(|merged| (slot, merged)));
    match found {
        Some((slot, merged)) => *slot = merged,
        None => out.push(region),
    }
}

/// Only rects sharing a whole side can merge; checked before calling [`merge_pair`].
fn side_shared(a: PixelRegion, b: PixelRegion) -> bool {
    (a.x == b.x && a.width == b.width) || (a.y == b.y && a.height == b.height)
}

#[test]
#[ignore = "benchmark"]
fn bench_region_merge() {
    let variants: [(&str, Merge); 9] = [
        ("eager_copy", |r| greedy(r, place_iter_find)),
        ("indexed_slots", |r| {
            greedy(r, |out, region| {
                for i in 0..out.len() {
                    if let Some(merged) = merge_pair(out[i], region) {
                        out[i] = merged;
                        return;
                    }
                }
                out.push(region);
            })
        }),
        ("position_then_merge", |r| {
            greedy(r, |out, region| {
                match out
                    .iter()
                    .position(|&slot| merge_pair(slot, region).is_some())
                {
                    Some(i) => out[i] = merge_pair(out[i], region).unwrap_or(region),
                    None => out.push(region),
                }
            })
        }),
        ("try_for_each", |r| {
            greedy(r, |out, region| {
                let placed = out
                    .iter_mut()
                    .try_for_each(|slot| match merge_pair(*slot, region) {
                        Some(merged) => {
                            *slot = merged;
                            Err(())
                        }
                        None => Ok(()),
                    });
                if placed.is_ok() {
                    out.push(region);
                }
            })
        }),
        ("fold", |r| {
            if !mergeable(r) {
                return None;
            }
            let out = r.iter().fold(Vec::new(), |mut out, &region| {
                place_iter_find(&mut out, region);
                out
            });
            (out.len() < r.len()).then_some(out)
        }),
        ("side_precheck", |r| {
            greedy(r, |out, region| {
                let found = out.iter_mut().find_map(|slot| {
                    if !side_shared(*slot, region) {
                        return None;
                    }
                    merge_pair(*slot, region).map(|merged| (slot, merged))
                });
                match found {
                    Some((slot, merged)) => *slot = merged,
                    None => out.push(region),
                }
            })
        }),
        ("touch_precheck", |r| {
            greedy(r, |out, region| {
                let b = edges(region);
                let found = out.iter_mut().find_map(|slot| {
                    let a = edges(*slot);
                    if a[0] > b[2] || b[0] > a[2] || a[1] > b[3] || b[1] > a[3] {
                        return None;
                    }
                    merge_pair(*slot, region).map(|merged| (slot, merged))
                });
                match found {
                    Some((slot, merged)) => *slot = merged,
                    None => out.push(region),
                }
            })
        }),
        ("probe_before_alloc", |r| {
            let any = r
                .iter()
                .enumerate()
                .any(|(i, &b)| r[..i].iter().any(|&a| merge_pair(a, b).is_some()));
            if any {
                greedy(r, place_iter_find)
            } else {
                None
            }
        }),
        ("copy_then_compact", |r| {
            if !mergeable(r) {
                return None;
            }
            let mut out = r.to_vec();
            let mut kept = 0;
            for read in 0..out.len() {
                let region = out[read];
                let found = (0..kept).find_map(|i| merge_pair(out[i], region).map(|m| (i, m)));
                if let Some((i, merged)) = found {
                    out[i] = merged;
                } else {
                    out[kept] = region;
                    kept += 1;
                }
            }
            out.truncate(kept);
            (kept < r.len()).then_some(out)
        }),
    ];
    for (count, gap) in [(8, 0), (8, 4), (256, 0), (256, 4)] {
        let strips = grid(count, gap);
        let variant = |name: &str| format!("{name}_gap{gap}");
        let expected = merge_adjacent_regions(&strips);
        harness::bench("region_merge", &variant("current"), count, || {
            black_box(merge_adjacent_regions(black_box(&strips)));
        });
        for (name, merge) in variants {
            assert_eq!(merge(&strips), expected, "{name} {count} {gap}");
            harness::bench("region_merge", &variant(name), count, || {
                black_box(merge(black_box(&strips)));
            });
        }
    }
}

type Overlap = fn(&[PixelRegion]) -> bool;

fn non_empty(regions: &[PixelRegion]) -> impl Iterator<Item = PixelRegion> + '_ {
    regions.iter().copied().filter(|r| r.area() > 0)
}

fn overlap_forward(regions: &[PixelRegion]) -> bool {
    regions
        .iter()
        .enumerate()
        .any(|(i, &a)| a.area() > 0 && non_empty(&regions[i + 1..]).any(|b| a.intersects(b)))
}

fn overlap_x_sweep(regions: &[PixelRegion]) -> bool {
    let mut sorted: Vec<PixelRegion> = non_empty(regions).collect();
    sorted.sort_unstable_by_key(|r| r.x);
    sorted.iter().enumerate().any(|(i, &a)| {
        sorted[i + 1..]
            .iter()
            .take_while(|b| i64::from(b.x) < edges(a)[2])
            .any(|&b| a.intersects(b))
    })
}

fn overlap_index_sort(regions: &[PixelRegion]) -> bool {
    let mut order: Vec<usize> = (0..regions.len())
        .filter(|&i| regions[i].area() > 0)
        .collect();
    order.sort_unstable_by_key(|&i| regions[i].y);
    order.iter().enumerate().any(|(at, &i)| {
        let a = regions[i];
        order[at + 1..]
            .iter()
            .take_while(|&&j| i64::from(regions[j].y) < edges(a)[3])
            .any(|&j| a.intersects(regions[j]))
    })
}

fn overlap_edge_array(regions: &[PixelRegion]) -> bool {
    let all: Vec<[i64; 4]> = non_empty(regions).map(edges).collect();
    all.iter()
        .enumerate()
        .any(|(i, &a)| all[..i].iter().any(|&b| hits(a, b)))
}

/// Top-ordered sweep that keeps only the rects still open at the current top.
fn overlap_active_list(regions: &[PixelRegion]) -> bool {
    let mut sorted: Vec<PixelRegion> = non_empty(regions).collect();
    sorted.sort_unstable_by_key(|r| r.y);
    let mut active: Vec<PixelRegion> = Vec::new();
    for a in sorted {
        active.retain(|&b| edges(b)[3] > i64::from(a.y));
        if active.iter().any(|&b| a.intersects(b)) {
            return true;
        }
        active.push(a);
    }
    false
}

/// A rect outside the bounding box of all earlier ones needs no pair tests.
fn overlap_running_bounds(regions: &[PixelRegion]) -> bool {
    let mut bounds = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for (i, &a) in regions.iter().enumerate() {
        if a.area() == 0 {
            continue;
        }
        let e = edges(a);
        if hits(e, bounds) && non_empty(&regions[..i]).any(|b| a.intersects(b)) {
            return true;
        }
        bounds = [
            bounds[0].min(e[0]),
            bounds[1].min(e[1]),
            bounds[2].max(e[2]),
            bounds[3].max(e[3]),
        ];
    }
    false
}

fn overlap_btree_by_top(regions: &[PixelRegion]) -> bool {
    let mut seen: std::collections::BTreeMap<(i32, usize), PixelRegion> =
        std::collections::BTreeMap::new();
    for (i, a) in non_empty(regions).enumerate() {
        let bottom = i32::try_from(edges(a)[3]).unwrap_or(i32::MAX);
        if seen.range(..(bottom, 0)).any(|(_, &b)| a.intersects(b)) {
            return true;
        }
        seen.insert((a.y, i), a);
    }
    false
}

fn overlap_split(regions: &[PixelRegion]) -> bool {
    if regions.len() <= 8 {
        return overlap_forward(regions);
    }
    let (left, right) = regions.split_at(regions.len() / 2);
    overlap_split(left)
        || overlap_split(right)
        || non_empty(left).any(|a| non_empty(right).any(|b| a.intersects(b)))
}

#[test]
#[ignore = "benchmark"]
fn bench_region_ops() {
    let variants: [(&str, Overlap); 10] = [
        ("pairwise", regions_overlap_pairwise),
        ("sorted_sweep", overlap_sorted),
        ("forward_pairs", overlap_forward),
        ("x_sweep", overlap_x_sweep),
        ("index_sort", overlap_index_sort),
        ("edge_array", overlap_edge_array),
        ("active_list", overlap_active_list),
        ("running_bounds", overlap_running_bounds),
        ("btree_by_top", overlap_btree_by_top),
        ("divide_and_conquer", overlap_split),
    ];
    for count in [1, 8, 64, 256] {
        let strips = grid(count, 4);
        // The grid is disjoint; a negative gap gives the overlapping answer too.
        let crowded = grid(count, -4);
        harness::bench("region_overlap", "current", count, || {
            black_box(regions_overlap(black_box(&strips)));
        });
        for (name, overlap) in variants {
            for input in [&strips, &crowded] {
                assert_eq!(overlap(input), regions_overlap(input), "{name} {count}");
            }
            harness::bench("region_overlap", name, count, || {
                black_box(overlap(black_box(&strips)));
            });
        }
        harness::bench("region_ops", "current", count, || {
            black_box(region_ops(black_box(&strips), None, true));
        });
        region_op_variants(&strips, count);
    }
}

/// Other builders of the successful, flushed region plan; `regions` is not empty.
fn region_op_variants(regions: &[PixelRegion], count: usize) {
    fn triple(r: PixelRegion) -> [RegionOp; 3] {
        [
            RegionOp::SetClip(r),
            RegionOp::RestoreBackdrop(r),
            RegionOp::PaintCommands(r),
        ]
    }
    const HEAD: [RegionOp; 2] = [RegionOp::SetClearColour, RegionOp::ResetGcClip];
    const RESET: [RegionOp; 2] = [RegionOp::ResetDestinationClip, RegionOp::ResetGcClip];
    type Build = fn(&[PixelRegion]) -> Vec<RegionOp>;
    let variants: [(&str, Build); 9] = [
        ("iterator_chain", |r| {
            HEAD.into_iter()
                .chain(r.iter().copied().map(RegionOp::Fill))
                .chain(r.iter().copied().flat_map(triple))
                .chain(RESET)
                .chain(r.iter().copied().map(RegionOp::Copy))
                .chain([RegionOp::Flush])
                .collect()
        }),
        ("push_loops_unreserved", |r| {
            let mut ops = Vec::new();
            for op in HEAD {
                ops.push(op);
            }
            for &region in r {
                ops.push(RegionOp::Fill(region));
            }
            for &region in r {
                for op in triple(region) {
                    ops.push(op);
                }
            }
            for op in RESET {
                ops.push(op);
            }
            for &region in r {
                ops.push(RegionOp::Copy(region));
            }
            ops.push(RegionOp::Flush);
            ops
        }),
        ("extend_triples", |r| {
            let mut ops = Vec::with_capacity(5 * r.len() + 5);
            ops.extend_from_slice(&HEAD);
            ops.extend(r.iter().copied().map(RegionOp::Fill));
            for &region in r {
                ops.extend_from_slice(&triple(region));
            }
            ops.extend_from_slice(&RESET);
            ops.extend(r.iter().copied().map(RegionOp::Copy));
            ops.push(RegionOp::Flush);
            ops
        }),
        ("prefilled_index_writes", |r| {
            let n = r.len();
            let mut ops = vec![RegionOp::Flush; 5 * n + 5];
            ops[..2].copy_from_slice(&HEAD);
            for (i, &region) in r.iter().enumerate() {
                ops[2 + i] = RegionOp::Fill(region);
                ops[2 + n + 3 * i..5 + n + 3 * i].copy_from_slice(&triple(region));
                ops[4 + 4 * n + i] = RegionOp::Copy(region);
            }
            ops[2 + 4 * n..4 + 4 * n].copy_from_slice(&RESET);
            ops
        }),
        ("concat_sections", |r| {
            let fills: Vec<RegionOp> = r.iter().copied().map(RegionOp::Fill).collect();
            let paints: Vec<RegionOp> = r.iter().copied().flat_map(triple).collect();
            let copies: Vec<RegionOp> = r.iter().copied().map(RegionOp::Copy).collect();
            [
                &HEAD[..],
                &fills,
                &paints,
                &RESET,
                &copies,
                &[RegionOp::Flush],
            ]
            .concat()
        }),
        ("append_sections", |r| {
            let mut ops = HEAD.to_vec();
            ops.append(&mut r.iter().copied().map(RegionOp::Fill).collect());
            ops.append(&mut r.iter().copied().flat_map(triple).collect());
            ops.extend(RESET);
            ops.append(&mut r.iter().copied().map(RegionOp::Copy).collect());
            ops.push(RegionOp::Flush);
            ops
        }),
        ("vec_deque_both_ends", |r| {
            let mut ops = std::collections::VecDeque::with_capacity(5 * r.len() + 5);
            ops.extend(r.iter().copied().flat_map(triple));
            for &region in r.iter().rev() {
                ops.push_front(RegionOp::Fill(region));
            }
            for op in HEAD.into_iter().rev() {
                ops.push_front(op);
            }
            ops.extend(RESET);
            ops.extend(r.iter().copied().map(RegionOp::Copy));
            ops.push_back(RegionOp::Flush);
            ops.into()
        }),
        ("from_fn_by_position", |r| {
            let n = r.len();
            (0..5 * n + 5)
                .map(|i| {
                    if i < 2 {
                        HEAD[i]
                    } else if i < 2 + n {
                        RegionOp::Fill(r[i - 2])
                    } else if i < 2 + 4 * n {
                        let at = i - 2 - n;
                        triple(r[at / 3])[at % 3]
                    } else if i < 4 + 4 * n {
                        RESET[i - 2 - 4 * n]
                    } else if i < 4 + 5 * n {
                        RegionOp::Copy(r[i - 4 - 4 * n])
                    } else {
                        RegionOp::Flush
                    }
                })
                .collect()
        }),
        ("chunked_regions", |r| {
            let mut ops = Vec::with_capacity(5 * r.len() + 5);
            ops.extend(HEAD);
            for chunk in r.chunks(16) {
                ops.extend(chunk.iter().copied().map(RegionOp::Fill));
            }
            for chunk in r.chunks(16) {
                ops.extend(chunk.iter().copied().flat_map(triple));
            }
            ops.extend(RESET);
            for chunk in r.chunks(16) {
                ops.extend(chunk.iter().copied().map(RegionOp::Copy));
            }
            ops.push(RegionOp::Flush);
            ops
        }),
    ];
    for (name, build) in variants {
        assert_eq!(build(regions), region_ops(regions, None, true), "{name}");
        harness::bench("region_ops", name, count, || {
            black_box(build(black_box(regions)));
        });
    }
}

type Wire = Option<(i16, i16, u16, u16)>;
type Clip = fn(PixelRegion, (u32, u32)) -> Wire;

fn wire(region: PixelRegion, surface: (u32, u32)) -> Wire {
    wire_clip_rect(region, surface).map(|r| (r.x, r.y, r.width, r.height))
}

fn far(surface: u32) -> i64 {
    i64::from(surface).min(i64::from(i16::MAX))
}

fn boxed(x0: i64, y0: i64, x1: i64, y1: i64) -> Wire {
    (x1 > x0 && y1 > y0).then(|| (x0 as i16, y0 as i16, (x1 - x0) as u16, (y1 - y0) as u16))
}

/// Per-rect clipping arithmetic over both surfaces, each checked against [`wire_clip_rect`].
fn clip_variants(strips: &[PixelRegion], count: usize) {
    let surfaces = [VIEWPORT, (1920, 1080)];
    let variants: [(&str, Clip); 8] = [
        ("clamp_edges", |r, s| {
            let (w, h) = (far(s.0), far(s.1));
            let (x, y) = (i64::from(r.x), i64::from(r.y));
            boxed(
                x.clamp(0, w),
                y.clamp(0, h),
                (x + i64::from(r.width)).clamp(0, w),
                (y + i64::from(r.height)).clamp(0, h),
            )
        }),
        ("edge_arrays", |r, s| {
            let [x0, y0, x1, y1] = edges(r);
            boxed(x0.max(0), y0.max(0), x1.min(far(s.0)), y1.min(far(s.1)))
        }),
        ("early_reject", |r, s| {
            let [x0, y0, x1, y1] = edges(r);
            if x1 <= 0 || y1 <= 0 || x0 >= far(s.0) || y0 >= far(s.1) {
                return None;
            }
            boxed(x0.max(0), y0.max(0), x1.min(far(s.0)), y1.min(far(s.1)))
        }),
        ("pixel_region_intersect", |r, s| {
            let [x0, y0, x1, y1] = edges(r);
            let low = [x0, y0].map(|v| v.max(0));
            let high = [x1.min(far(s.0)), y1.min(far(s.1))];
            boxed(low[0], low[1], high[0], high[1])
        }),
        ("per_axis_span", |r, s| {
            let span = |start: i32, length: u32, limit: u32| {
                let low = i64::from(start).max(0);
                let high = (i64::from(start) + i64::from(length)).min(far(limit));
                (high > low).then(|| (low as i16, (high - low) as u16))
            };
            let (x, width) = span(r.x, r.width, s.0)?;
            let (y, height) = span(r.y, r.height, s.1)?;
            Some((x, y, width, height))
        }),
        ("signed_lengths", |r, s| {
            let [x0, y0, x1, y1] = edges(r);
            let (x, y) = (x0.max(0), y0.max(0));
            let width = x1.min(far(s.0)) - x;
            let height = y1.min(far(s.1)) - y;
            (width.min(height) > 0).then_some((x as i16, y as i16, width as u16, height as u16))
        }),
        ("saturating_i32", |r, s| {
            let limit = |v: u32| i32::try_from(far(v)).unwrap_or(i32::MAX);
            let x0 = r.x.max(0);
            let y0 = r.y.max(0);
            let x1 = r.x.saturating_add_unsigned(r.width).min(limit(s.0));
            let y1 = r.y.saturating_add_unsigned(r.height).min(limit(s.1));
            boxed(x0.into(), y0.into(), x1.into(), y1.into())
        }),
        ("min_max_fold", |r, s| {
            let [x0, y0, x1, y1] = edges(r);
            let [left, top] = [x0, y0].map(|v| [v, 0].into_iter().fold(v, i64::max));
            let right = [x1, i64::from(s.0), i64::from(i16::MAX)]
                .into_iter()
                .fold(x1, i64::min);
            let bottom = [y1, i64::from(s.1), i64::from(i16::MAX)]
                .into_iter()
                .fold(y1, i64::min);
            boxed(left, top, right, bottom)
        }),
    ];
    for (name, clip) in variants {
        for surface in surfaces {
            for &region in strips {
                assert_eq!(clip(region, surface), wire(region, surface), "{name}");
            }
        }
        harness::bench("output_clip", name, count, || {
            for surface in surfaces {
                for region in black_box(strips) {
                    black_box(clip(*region, surface));
                }
            }
        });
    }
}
