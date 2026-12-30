use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hint::black_box;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn tiles(count: usize) -> Vec<Rect> {
    (0..count)
        .map(|index| Rect::new((index % 40) as i32 * 96, (index / 40) as i32 * 96, 96, 96))
        .collect()
}

/// The hashed 128 px bucket index production used before `GestureIndex` sorted by left edge.
const RUBBER_BUCKET: i32 = 128;

struct HashBuckets {
    buckets: std::collections::HashMap<(i32, i32), Vec<u32>>,
}

impl HashBuckets {
    fn new(rects: impl IntoIterator<Item = Rect>) -> Self {
        let mut buckets = std::collections::HashMap::<(i32, i32), Vec<u32>>::new();
        for (index, rect) in rects.into_iter().enumerate() {
            for key in bucket_keys(rect) {
                buckets.entry(key).or_default().push(index as u32);
            }
        }
        Self { buckets }
    }

    fn touched(&self, old: Rect, new: Rect, out: &mut Vec<u32>) {
        out.clear();
        for rect in [old, new] {
            for key in bucket_keys(rect) {
                if let Some(list) = self.buckets.get(&key) {
                    out.extend_from_slice(list);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

fn bucket_keys(rect: Rect) -> impl Iterator<Item = (i32, i32)> {
    let x0 = rect.x.saturating_sub(1).div_euclid(RUBBER_BUCKET);
    let y0 = rect.y.saturating_sub(1).div_euclid(RUBBER_BUCKET);
    let x1 = rect
        .x
        .saturating_add(rect.width.max(1))
        .div_euclid(RUBBER_BUCKET);
    let y1 = rect
        .y
        .saturating_add(rect.height.max(1))
        .div_euclid(RUBBER_BUCKET);
    (x0..=x1).flat_map(move |bx| (y0..=y1).map(move |by| (bx, by)))
}

#[test]
#[ignore = "benchmark"]
fn bench_rubber_step() {
    for count in [32_usize, 128, 2048] {
        let rects = tiles(count);
        let old = Rect::new(0, 0, 500, 400);
        let new = Rect::new(0, 0, 520, 420);
        let index = HashBuckets::new(rects.iter().copied());
        let mut out = Vec::new();
        let current = GestureIndex::new(rects.iter().copied());
        harness::bench("rubber-step", "current", count, || {
            current.touched(black_box(old), black_box(new), &mut out);
            black_box(out.len());
        });
        harness::bench("rubber-step", "hash-buckets", count, || {
            index.touched(black_box(old), black_box(new), &mut out);
            black_box(
                out.iter()
                    .filter(|&&i| rects[i as usize].intersects(new))
                    .count(),
            );
        });
        harness::bench("rubber-step", "full-scan", count, || {
            black_box(
                rects
                    .iter()
                    .filter(|r| r.intersects(black_box(new)))
                    .count(),
            );
        });
        let tree = index
            .buckets
            .iter()
            .map(|(key, list)| (*key, list.clone()))
            .collect::<BTreeMap<_, _>>();
        harness::bench("rubber-step", "btree-buckets", count, || {
            out.clear();
            for rect in [black_box(old), black_box(new)] {
                for key in bucket_keys(rect) {
                    if let Some(list) = tree.get(&key) {
                        out.extend_from_slice(list);
                    }
                }
            }
            out.sort_unstable();
            out.dedup();
            black_box(
                out.iter()
                    .filter(|&&i| rects[i as usize].intersects(new))
                    .count(),
            );
        });
        harness::bench("rubber-step", "current-index-build", count, || {
            black_box(GestureIndex::new(black_box(&rects).iter().copied()));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_selection_diff() {
    for count in [128_usize, 4096] {
        let previous = (0..count)
            .map(|index| format!("/home/user/Desktop/file-{index:05}"))
            .collect::<BTreeSet<_>>();
        let selected = previous.iter().skip(1).cloned().collect::<BTreeSet<_>>();
        harness::bench("selection-diff", "current", count, || {
            black_box(selection_changes(&previous, black_box(&selected), |_| {
                Some(0)
            }));
        });
        harness::bench("selection-diff", "equality-check-first", count, || {
            if previous != *black_box(&selected) {
                black_box(selection_changes(&previous, &selected, |_| Some(0)));
            }
        });
        // Dragging the selection: which of the 128 drawn tiles are sources.
        let visible = previous.iter().take(128).collect::<Vec<_>>();
        harness::bench("drag-source-tiles", "current-btreeset-build", count, || {
            let sources = selected.iter().map(String::as_str).collect::<BTreeSet<_>>();
            black_box(
                visible
                    .iter()
                    .filter(|id| sources.contains(id.as_str()))
                    .count(),
            );
        });
        harness::bench("drag-source-tiles", "hashset-build", count, || {
            let sources = selected.iter().map(String::as_str).collect::<HashSet<_>>();
            black_box(
                visible
                    .iter()
                    .filter(|id| sources.contains(id.as_str()))
                    .count(),
            );
        });
        harness::bench("drag-source-tiles", "borrow-selection-set", count, || {
            black_box(
                visible
                    .iter()
                    .filter(|id| selected.contains(id.as_str()))
                    .count(),
            );
        });
    }
}

fn toggles(rect: Rect, old: Rect, new: Rect) -> bool {
    rect.intersects(old) != rect.intersects(new)
}

/// Calls `visit` for every position listed in a bucket either band touches (repeats included).
fn visit_listed(
    buckets: &std::collections::HashMap<(i32, i32), Vec<u32>>,
    old: Rect,
    new: Rect,
    mut visit: impl FnMut(u32),
) {
    for band in [old, new] {
        for key in bucket_keys(band) {
            if let Some(list) = buckets.get(&key) {
                for &position in list {
                    visit(position);
                }
            }
        }
    }
}

/// Appends the set bits of `bits` to `out` in ascending order and clears them.
fn drain_bits(bits: &mut [u64], out: &mut Vec<u32>) {
    for (word, slot) in bits.iter_mut().enumerate() {
        let mut mask = std::mem::take(slot);
        while mask != 0 {
            out.push((word * 64) as u32 + mask.trailing_zeros());
            mask &= mask - 1;
        }
    }
}

type StepFn<'a> = Box<dyn FnMut(Rect, Rect, &mut Vec<u32>) + 'a>;

#[test]
#[ignore = "benchmark"]
fn bench_rubber_toggle_variants() {
    for count in [32_usize, 128, 2048] {
        let rects = tiles(count);
        let rects = &rects;
        let index = HashBuckets::new(rects.iter().copied());
        let index = &index;
        let current = GestureIndex::new(rects.iter().copied());
        let current = &current;
        let edges: Vec<[i32; 4]> = rects
            .iter()
            .map(|r| [r.x, r.y, r.right(), r.bottom()])
            .collect();
        let columns: [Vec<i32>; 4] =
            std::array::from_fn(|side| edges.iter().map(|e| e[side]).collect());

        let (mut min_x, mut min_y, mut max_x, mut max_y) = (0_i32, 0_i32, 0_i32, 0_i32);
        for &(x, y) in index.buckets.keys() {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        let cols = (max_x - min_x + 1) as usize;
        let rows = (max_y - min_y + 1) as usize;
        let mut dense: Vec<Vec<u32>> = vec![Vec::new(); cols * rows];
        for (&(x, y), list) in &index.buckets {
            dense[(y - min_y) as usize * cols + (x - min_x) as usize] = list.clone();
        }
        let mut offsets = vec![0_usize];
        let mut flat: Vec<u32> = Vec::new();
        for list in &dense {
            flat.extend_from_slice(list);
            offsets.push(flat.len());
        }
        let cell_range = move |band: Rect| {
            let x0 = band
                .x
                .saturating_sub(1)
                .div_euclid(RUBBER_BUCKET)
                .max(min_x);
            let y0 = band
                .y
                .saturating_sub(1)
                .div_euclid(RUBBER_BUCKET)
                .max(min_y);
            let x1 = band
                .x
                .saturating_add(band.width.max(1))
                .div_euclid(RUBBER_BUCKET)
                .min(max_x);
            let y1 = band
                .y
                .saturating_add(band.height.max(1))
                .div_euclid(RUBBER_BUCKET)
                .min(max_y);
            (y0..=y1).flat_map(move |y| {
                (x0..=x1).map(move |x| (y - min_y) as usize * cols + (x - min_x) as usize)
            })
        };
        let cell_range = &cell_range;

        let mut by_x: Vec<u32> = (0..count as u32).collect();
        by_x.sort_by_key(|&i| rects[i as usize].x);
        let widest = rects.iter().map(|r| r.width).max().unwrap_or(0);
        let words = count.div_ceil(64);

        let dense = &dense;
        let (offsets, flat) = (&offsets, &flat);
        let mut stamp = vec![0_u32; count];
        let mut round = 0_u32;
        let mut bits_hash = vec![0_u64; words];
        let mut bits_dense = vec![0_u64; words];
        let mut scratch: Vec<u32> = Vec::new();
        let mut variants: Vec<(&str, StepFn<'_>)> = vec![
            (
                "current",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| current.touched(old, new, out)),
            ),
            (
                "hash_buckets",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| {
                    index.touched(old, new, out);
                    out.retain(|&i| toggles(rects[i as usize], old, new));
                }),
            ),
            (
                "full_scan",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    out.extend(
                        (0..rects.len() as u32).filter(|&i| toggles(rects[i as usize], old, new)),
                    );
                }),
            ),
            (
                "soa_branchless",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.resize(count, 0);
                    let [x0, y0, x1, y1] = &columns;
                    let mut len = 0;
                    for i in 0..count {
                        let hit = |b: Rect| {
                            (x0[i] < b.right())
                                & (b.x < x1[i])
                                & (y0[i] < b.bottom())
                                & (b.y < y1[i])
                        };
                        out[len] = i as u32;
                        len += usize::from(hit(old) != hit(new));
                    }
                    out.truncate(len);
                }),
            ),
            (
                "bitmask_chunk64",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    for (chunk_at, chunk) in rects.chunks(64).enumerate() {
                        let mut mask = 0_u64;
                        for (bit, &rect) in chunk.iter().enumerate() {
                            mask |= u64::from(toggles(rect, old, new)) << bit;
                        }
                        while mask != 0 {
                            out.push((chunk_at * 64) as u32 + mask.trailing_zeros());
                            mask &= mask - 1;
                        }
                    }
                }),
            ),
            (
                "buckets_stamp_dedup",
                Box::new(move |old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    round = round.wrapping_add(1);
                    if round == 0 {
                        stamp.fill(0);
                        round = 1;
                    }
                    visit_listed(&index.buckets, old, new, |i| {
                        if stamp[i as usize] != round {
                            stamp[i as usize] = round;
                            if toggles(rects[i as usize], old, new) {
                                out.push(i);
                            }
                        }
                    });
                    out.sort_unstable();
                }),
            ),
            (
                "buckets_bitset",
                Box::new(move |old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    visit_listed(&index.buckets, old, new, |i| {
                        bits_hash[i as usize / 64] |= 1 << (i % 64);
                    });
                    drain_bits(&mut bits_hash, out);
                    out.retain(|&i| toggles(rects[i as usize], old, new));
                }),
            ),
            (
                "dense_grid_bitset",
                Box::new(move |old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    for band in [old, new] {
                        for cell in cell_range(band) {
                            for &i in &dense[cell] {
                                bits_dense[i as usize / 64] |= 1 << (i % 64);
                            }
                        }
                    }
                    drain_bits(&mut bits_dense, out);
                    out.retain(|&i| toggles(rects[i as usize], old, new));
                }),
            ),
            (
                "csr_grid_sort_dedup",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    for band in [old, new] {
                        for cell in cell_range(band) {
                            out.extend_from_slice(&flat[offsets[cell]..offsets[cell + 1]]);
                        }
                    }
                    out.sort_unstable();
                    out.dedup();
                    out.retain(|&i| toggles(rects[i as usize], old, new));
                }),
            ),
            (
                "sorted_by_x",
                Box::new(move |old: Rect, new: Rect, out: &mut Vec<u32>| {
                    let low = old.x.min(new.x).saturating_sub(widest);
                    let high = old.right().max(new.right());
                    let start = by_x.partition_point(|&i| rects[i as usize].x < low);
                    let end = by_x.partition_point(|&i| rects[i as usize].x < high);
                    scratch.clear();
                    scratch.extend(
                        by_x[start..end.max(start)]
                            .iter()
                            .copied()
                            .filter(|&i| toggles(rects[i as usize], old, new)),
                    );
                    scratch.sort_unstable();
                    out.clear();
                    out.extend_from_slice(&scratch);
                }),
            ),
            (
                "buckets_skip_interior",
                Box::new(|old: Rect, new: Rect, out: &mut Vec<u32>| {
                    out.clear();
                    let inside = |band: Rect, key: (i32, i32)| {
                        key.0 * RUBBER_BUCKET >= band.x
                            && (key.0 + 1) * RUBBER_BUCKET <= band.right()
                            && key.1 * RUBBER_BUCKET >= band.y
                            && (key.1 + 1) * RUBBER_BUCKET <= band.bottom()
                    };
                    for band in [old, new] {
                        for key in bucket_keys(band) {
                            if inside(old, key) && inside(new, key) {
                                continue;
                            }
                            if let Some(list) = index.buckets.get(&key) {
                                out.extend_from_slice(list);
                            }
                        }
                    }
                    out.sort_unstable();
                    out.dedup();
                    out.retain(|&i| toggles(rects[i as usize], old, new));
                }),
            ),
        ];

        let steps: Vec<(Rect, Rect)> = [
            (500, 400, 520, 420),
            (520, 420, 500, 400),
            (1200, 700, 1216, 712),
            (90, 90, 100, 100),
            (3000, 1500, 3040, 1500),
            (200, 2000, 1800, 300),
        ]
        .iter()
        .map(|&(w0, h0, w1, h1)| (Rect::new(10, 10, w0, h0), Rect::new(10, 10, w1, h1)))
        .collect();
        let (mut expected, mut got): (Vec<u32>, Vec<u32>) = (Vec::new(), Vec::new());
        for &(old, new) in &steps {
            expected.clear();
            expected.extend((0..count as u32).filter(|&i| toggles(rects[i as usize], old, new)));
            for (name, step) in &mut variants {
                step(old, new, &mut got);
                assert_eq!(got, expected, "{name} {old:?} -> {new:?}");
            }
        }
        for (name, step) in &mut variants {
            let mut out = Vec::new();
            let mut at = 0;
            harness::bench("rubber_toggles", name, count, || {
                at = (at + 1) % steps.len();
                let (old, new) = black_box(steps[at]);
                step(old, new, &mut out);
                black_box(&out);
            });
        }
    }
}
