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

#[test]
#[ignore = "benchmark"]
fn bench_rubber_step() {
    for count in [32_usize, 128, 2048] {
        let rects = tiles(count);
        let old = Rect::new(0, 0, 500, 400);
        let new = Rect::new(0, 0, 520, 420);
        let index = GestureIndex::new(rects.iter().copied());
        let mut out = Vec::new();
        harness::bench("rubber-step", "current-hash-buckets", count, || {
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
