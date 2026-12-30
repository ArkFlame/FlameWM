//! Benchmarks for window open, snap, overview and work-area policy (`scripts/bench-areas`).

use std::collections::HashMap;
use std::hint::black_box;

use flamewm_api::{Rect, Size};

use crate::dock_reserve::{ReserveEdge, cut_dock};
use crate::geometry_memory::GeometryMemory;
use crate::keyboard_tile::Direction;
use crate::overview_layout::{grid_layout, neighbor};
use crate::tiling::{nearest_snap_target, workspace_tiles};
use crate::window_rules::{WindowRule, match_rule};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const WORK: Rect = Rect {
    x: 0,
    y: 0,
    width: 3840,
    height: 2120,
};

#[test]
#[ignore = "benchmark"]
fn bench_window_rules() {
    for n in [8, 1000] {
        let rules: Vec<WindowRule> = (0..n)
            .map(|i| WindowRule::new(format!("org.example.app{i}")))
            .collect();
        let exact: HashMap<&str, &WindowRule> =
            rules.iter().map(|r| (r.app_id.as_str(), r)).collect();
        let last = format!("org.example.app{}", n - 1);
        for (area, app) in [
            ("rules_miss", "org.other.app"),
            ("rules_last", last.as_str()),
        ] {
            harness::bench(area, "current_linear", n, || {
                black_box(match_rule(black_box(&rules), black_box(app)));
            });
            // Exact patterns only: a wildcard rule set would still need the ordered scan.
            harness::bench(area, "exact_hashmap", n, || {
                black_box(exact.get(black_box(app)));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_geometry_memory() {
    for n in [16, 256] {
        let mut memory = GeometryMemory::default();
        let mut map = HashMap::new();
        for i in 0..n {
            let id = format!("org.example.app{i}");
            memory.remember(&id, Rect::new(1, 2, 300, 200));
            map.insert(id, Rect::new(1, 2, 300, 200));
        }
        let app = format!("org.example.app{}", n - 1);
        harness::bench("geometry_recall", "current_linear", n, || {
            black_box(memory.recall(black_box(&app)));
        });
        harness::bench("geometry_recall", "hashmap", n, || {
            black_box(map.get(black_box(&app)));
        });
        let text = memory.serialize();
        harness::bench("geometry_parse", "current", n, || {
            black_box(GeometryMemory::parse(black_box(&text)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tiling_and_snap() {
    for n in [4, 64] {
        harness::bench("workspace_tiles", "current", n, || {
            black_box(workspace_tiles(black_box(WORK), black_box(n)));
        });
        let tiles = workspace_tiles(WORK, n);
        harness::bench("snap_target", "current", n, || {
            for &tile in black_box(&tiles) {
                black_box(nearest_snap_target(tile, WORK));
            }
        });
    }
    harness::bench("work_area_cut", "current", 1, || {
        black_box(cut_dock(
            black_box(WORK),
            black_box(Some((ReserveEdge::Bottom, 52))),
        ));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_overview() {
    for n in [8, 128] {
        let sizes: Vec<Size> = (0..n)
            .map(|i| Size {
                width: 640 + (i % 7) * 100,
                height: 480 + (i % 5) * 80,
            })
            .collect();
        harness::bench("overview_layout", "current", n as usize, || {
            black_box(grid_layout(black_box(&sizes), black_box(WORK)));
        });
        let thumbs = grid_layout(&sizes, WORK);
        if !thumbs.is_empty() {
            harness::bench("overview_neighbor", "current", n as usize, || {
                black_box(neighbor(black_box(&thumbs), 0, Direction::Right));
            });
        }
    }
}
