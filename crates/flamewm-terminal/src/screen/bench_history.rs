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

/// The text buffer of an all-ASCII history line: char-by-char pushes against one exact-size byte copy, both ways.
#[test]
#[ignore = "benchmark"]
fn bench_history_ascii_text() {
    for cols in [80, 400] {
        let source = line(cols, 0);
        let mut text = String::with_capacity(cols);
        bench("term_history_text_encode", "chars_push", cols, || {
            text.clear();
            text.extend(black_box(&source).iter().map(|cell| cell.ch));
            black_box(&text);
        });
        let mut bytes = Vec::with_capacity(cols);
        bench("term_history_text_encode", "ascii_bytes", cols, || {
            bytes.clear();
            bytes.extend(black_box(&source).iter().map(|cell| cell.ch as u8));
            black_box(std::str::from_utf8(&bytes).is_ok());
        });
        let mut out = Line::with_capacity(cols);
        let cell = |ch| Cell {
            ch,
            ..Cell::blank(Color::Default)
        };
        bench("term_history_text_decode", "chars", cols, || {
            out.clear();
            out.extend(black_box(text.as_str()).chars().map(cell));
            black_box(&out);
        });
        bench("term_history_text_decode", "ascii_bytes", cols, || {
            out.clear();
            let text = black_box(text.as_str());
            if text.is_ascii() {
                out.extend(text.bytes().map(|byte| cell(char::from(byte))));
            }
            black_box(&out);
        });
    }
}

/// Writing one ASCII run into a row: indexed access against zipped slices.
#[test]
#[ignore = "benchmark"]
fn bench_row_write() {
    for cols in [80, 400] {
        let text = vec![b'x'; cols];
        let mut row = blank_line(cols, Color::Default);
        let blank = Cell::blank(Color::Default);
        bench("term_row_write", "indexed", cols, || {
            let text = black_box(&text);
            for offset in 0..text.len() {
                row[offset] = Cell {
                    ch: char::from(text[offset]),
                    ..blank
                };
            }
            black_box(&row);
        });
        bench("term_row_write", "zipped", cols, || {
            for (cell, &byte) in row.iter_mut().zip(black_box(&text)) {
                *cell = Cell {
                    ch: char::from(byte),
                    ..blank
                };
            }
            black_box(&row);
        });
    }
}
