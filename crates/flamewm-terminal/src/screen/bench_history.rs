//! Benchmarks of scrollback storage: packing a departing line, decoding it back and rotating the grid.

use std::collections::VecDeque;
use std::hint::black_box;

use super::cell::{Cell, Color, Line, blank_line};
use super::history::{FreeList, History};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

/// A line of text whose colour changes every `run` cells; 0 keeps one style.
fn line(cols: usize, run: usize) -> Line {
    (0..cols)
        .map(|i| Cell {
            ch: char::from(b'a' + (i % 26) as u8),
            fg: i
                .checked_div(run)
                .map_or(Color::Default, |n| Color::Indexed((n % 8) as u8)),
            ..Cell::blank(Color::Default)
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_history_line() {
    for cols in [80, 400] {
        for (name, run) in [("uniform", 0), ("runs", 8), ("noisy", 1)] {
            let source = line(cols, run);
            let area = format!("term_history_pack_{name}");
            let mut free = FreeList::default();
            bench(&area, "current_pooled", cols, || {
                let packed = History::pack_in(black_box(&source), &mut free);
                free.reclaim(packed);
            });
            bench(&area, "fresh_buffers", cols, || {
                black_box(History::pack_in(
                    black_box(&source),
                    &mut FreeList::default(),
                ));
            });
            bench(&area, "plain_clone", cols, || {
                black_box(black_box(&source).clone());
            });
            let mut reused = Line::new();
            bench(&area, "plain_reused", cols, || {
                reused.clear();
                reused.extend_from_slice(black_box(&source));
                black_box(&reused);
            });

            let packed = History::pack_in(&source, &mut free);
            let area = format!("term_history_decode_{name}");
            let mut out = Line::new();
            bench(&area, "current_into", cols, || {
                packed.cells_into(&mut out);
                black_box(&out);
            });
            bench(&area, "current_cow", cols, || {
                black_box(packed.cells());
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_grid_rotate() {
    for rows in [24, 500] {
        let mut grid: Vec<Line> = vec![blank_line(200, Color::Default); rows];
        let blank = Cell::blank(Color::Default);
        bench("term_grid_scroll", "current_vec_rotate", rows, || {
            grid.rotate_left(1);
            grid[rows - 1].fill(blank);
            black_box(&grid);
        });
        let mut ring: VecDeque<Line> = grid.iter().cloned().collect();
        bench("term_grid_scroll", "vecdeque", rows, || {
            if let Some(mut row) = ring.pop_front() {
                row.fill(blank);
                ring.push_back(row);
            }
            black_box(&ring);
        });
        bench("term_grid_scroll", "new_row_each_time", rows, || {
            grid.remove(0);
            grid.push(blank_line(200, Color::Default));
            black_box(&grid);
        });
    }
}
