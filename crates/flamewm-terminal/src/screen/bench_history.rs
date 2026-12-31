//! Benchmarks of scrollback storage: packing a departing line, decoding it back and rotating the grid.
#![allow(clippy::ptr_arg, clippy::needless_for_each)] // bench scaffolding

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

type Scroll = fn(&mut Vec<Line>, Cell);

fn scroll_current(g: &mut Vec<Line>, blank: Cell) {
    g.rotate_left(1);
    let last = g.len() - 1;
    g[last].fill(blank);
}
fn scroll_remove_push(g: &mut Vec<Line>, blank: Cell) {
    let mut row = g.remove(0);
    row.fill(blank);
    g.push(row);
}
fn scroll_new_row(g: &mut Vec<Line>, blank: Cell) {
    let old = g.remove(0);
    g.push(vec![blank; old.len()]);
}
fn scroll_swaps(g: &mut Vec<Line>, blank: Cell) {
    for i in 1..g.len() {
        g.swap(i - 1, i);
    }
    let last = g.len() - 1;
    g[last].fill(blank);
}
fn scroll_split_off(g: &mut Vec<Line>, blank: Cell) {
    let mut tail = g.split_off(1);
    let mut head = std::mem::take(g);
    head[0].fill(blank);
    tail.append(&mut head);
    *g = tail;
}
fn scroll_three_reverses(g: &mut Vec<Line>, blank: Cell) {
    g[..1].reverse();
    g[1..].reverse();
    g.reverse();
    let last = g.len() - 1;
    g[last].fill(blank);
}
fn scroll_drain_extend(g: &mut Vec<Line>, blank: Cell) {
    let first: Vec<Line> = g.drain(..1).collect();
    g.extend(first.into_iter().map(|mut row| {
        row.fill(blank);
        row
    }));
}
fn scroll_take_loop(g: &mut Vec<Line>, blank: Cell) {
    let mut carry = std::mem::take(&mut g[0]);
    carry.fill(blank);
    for row in g.iter_mut().rev() {
        std::mem::swap(row, &mut carry);
    }
}
fn scroll_collect_cycle(g: &mut Vec<Line>, blank: Cell) {
    let len = g.len();
    let mut next: Vec<Line> = std::mem::take(g)
        .into_iter()
        .cycle()
        .skip(1)
        .take(len)
        .collect();
    next[len - 1].fill(blank);
    *g = next;
}
fn scroll_deque(g: &mut Vec<Line>, blank: Cell) {
    let mut ring = VecDeque::from(std::mem::take(g));
    ring.rotate_left(1);
    if let Some(row) = ring.back_mut() {
        row.fill(blank);
    }
    *g = Vec::from(ring);
}

#[test]
#[ignore = "benchmark"]
fn bench_grid_rotate_variants() {
    let variants: [(&str, Scroll); 10] = [
        ("current", scroll_current),
        ("remove_push", scroll_remove_push),
        ("new_row", scroll_new_row),
        ("swaps", scroll_swaps),
        ("split_off", scroll_split_off),
        ("three_reverses", scroll_three_reverses),
        ("drain_extend", scroll_drain_extend),
        ("take_loop", scroll_take_loop),
        ("collect_cycle", scroll_collect_cycle),
        ("via_deque", scroll_deque),
    ];
    let blank = Cell::blank(Color::Default);
    for rows in [24, 500] {
        let source: Vec<Line> = (0..rows).map(|i| line(200, 1 + i % 7)).collect();
        let mut expected = source.clone();
        scroll_current(&mut expected, blank);
        for (name, run) in variants {
            let mut grid = source.clone();
            run(&mut grid, blank);
            assert_eq!(grid, expected, "{name}");
            bench("term_grid_scroll", name, rows, || {
                run(&mut grid, blank);
                black_box(&grid);
            });
        }
    }
}

type Encode = fn(&[Cell], &mut String);

fn enc_current(s: &[Cell], t: &mut String) {
    t.clear();
    t.extend(s.iter().map(|c| c.ch));
}
fn enc_push(s: &[Cell], t: &mut String) {
    t.clear();
    for c in s {
        t.push(c.ch);
    }
}
fn enc_collect(s: &[Cell], t: &mut String) {
    *t = s.iter().map(|c| c.ch).collect();
}
fn enc_reserve(s: &[Cell], t: &mut String) {
    t.clear();
    t.reserve(s.len());
    for c in s {
        t.push(c.ch);
    }
}
fn enc_utf8_checked(s: &[Cell], t: &mut String) {
    let bytes: Vec<u8> = s.iter().map(|c| c.ch as u8).collect();
    *t = String::from_utf8(bytes).expect("ascii line");
}
fn enc_reused_vec(s: &[Cell], t: &mut String) {
    let mut bytes = std::mem::take(t).into_bytes();
    bytes.clear();
    bytes.extend(s.iter().map(|c| c.ch as u8));
    *t = String::from_utf8(bytes).expect("ascii line");
}
fn enc_encode_utf8(s: &[Cell], t: &mut String) {
    t.clear();
    let mut buf = [0; 4];
    for c in s {
        t.push_str(c.ch.encode_utf8(&mut buf));
    }
}
fn enc_chunks(s: &[Cell], t: &mut String) {
    t.clear();
    let mut buf = [0_u8; 64];
    for chunk in s.chunks(64) {
        for (b, c) in buf.iter_mut().zip(chunk) {
            *b = c.ch as u8;
        }
        t.push_str(std::str::from_utf8(&buf[..chunk.len()]).expect("ascii line"));
    }
}
fn enc_fold(s: &[Cell], t: &mut String) {
    let mut out = std::mem::take(t);
    out.clear();
    *t = s.iter().fold(out, |mut out, c| {
        out.push(c.ch);
        out
    });
}
fn enc_from_u8(s: &[Cell], t: &mut String) {
    t.clear();
    t.extend(s.iter().map(|c| char::from(c.ch as u8)));
}

type Decode = fn(&str, &mut Line);

fn text_cell(ch: char) -> Cell {
    Cell {
        ch,
        ..Cell::blank(Color::Default)
    }
}
fn dec_current(t: &str, o: &mut Line) {
    o.clear();
    o.extend(t.chars().map(text_cell));
}
fn dec_bytes(t: &str, o: &mut Line) {
    o.clear();
    o.extend(t.bytes().map(|b| text_cell(char::from(b))));
}
fn dec_push(t: &str, o: &mut Line) {
    o.clear();
    for ch in t.chars() {
        o.push(text_cell(ch));
    }
}
fn dec_collect(t: &str, o: &mut Line) {
    *o = t.chars().map(text_cell).collect();
}
fn dec_resize_zip(t: &str, o: &mut Line) {
    o.resize(t.len(), text_cell(' '));
    for (cell, b) in o.iter_mut().zip(t.bytes()) {
        *cell = text_cell(char::from(b));
    }
}
fn dec_template(t: &str, o: &mut Line) {
    let mut cell = text_cell(' ');
    o.clear();
    o.extend(t.chars().map(|ch| {
        cell.ch = ch;
        cell
    }));
}
fn dec_fill_patch(t: &str, o: &mut Line) {
    o.clear();
    o.resize(t.len(), text_cell(' '));
    for (i, b) in t.bytes().enumerate() {
        o[i].ch = char::from(b);
    }
}
fn dec_char_indices(t: &str, o: &mut Line) {
    o.clear();
    o.reserve(t.len());
    for (_, ch) in t.char_indices() {
        o.push(text_cell(ch));
    }
}
fn dec_slice_iter(t: &str, o: &mut Line) {
    o.clear();
    o.extend(t.as_bytes().iter().map(|&b| text_cell(b as char)));
}
fn dec_chunks(t: &str, o: &mut Line) {
    o.clear();
    for chunk in t.as_bytes().chunks(16) {
        let mut cells = [text_cell(' '); 16];
        for (cell, &b) in cells.iter_mut().zip(chunk) {
            cell.ch = char::from(b);
        }
        o.extend_from_slice(&cells[..chunk.len()]);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_history_text_variants() {
    let encoders: [(&str, Encode); 10] = [
        ("current", enc_current),
        ("push", enc_push),
        ("collect", enc_collect),
        ("reserve", enc_reserve),
        ("utf8_checked", enc_utf8_checked),
        ("reused_vec", enc_reused_vec),
        ("encode_utf8", enc_encode_utf8),
        ("chunks", enc_chunks),
        ("fold", enc_fold),
        ("from_u8", enc_from_u8),
    ];
    let decoders: [(&str, Decode); 10] = [
        ("current", dec_current),
        ("bytes", dec_bytes),
        ("push", dec_push),
        ("collect", dec_collect),
        ("resize_zip", dec_resize_zip),
        ("template", dec_template),
        ("fill_patch", dec_fill_patch),
        ("char_indices", dec_char_indices),
        ("slice_iter", dec_slice_iter),
        ("chunks", dec_chunks),
    ];
    for cols in [80, 400] {
        let source = line(cols, 0);
        let mut expected = String::new();
        enc_current(&source, &mut expected);
        for (name, run) in encoders {
            let mut text = String::with_capacity(cols);
            run(&source, &mut text);
            assert_eq!(text, expected, "{name}");
            bench("term_history_text_encode", name, cols, || {
                run(black_box(&source), &mut text);
                black_box(&text);
            });
        }
        let mut cells = Line::new();
        dec_current(&expected, &mut cells);
        for (name, run) in decoders {
            let mut out = Line::with_capacity(cols);
            run(&expected, &mut out);
            assert_eq!(out, cells, "{name}");
            bench("term_history_text_decode", name, cols, || {
                run(black_box(&expected), &mut out);
                black_box(&out);
            });
        }
    }
}

type Write = fn(&[u8], &mut Line);

fn wr_indexed(t: &[u8], r: &mut Line) {
    for i in 0..t.len() {
        r[i] = text_cell(char::from(t[i]));
    }
}
fn wr_zipped(t: &[u8], r: &mut Line) {
    for (c, &b) in r.iter_mut().zip(t) {
        *c = text_cell(char::from(b));
    }
}
fn wr_sliced(t: &[u8], r: &mut Line) {
    let dst = &mut r[..t.len()];
    for i in 0..dst.len() {
        dst[i] = text_cell(char::from(t[i]));
    }
}
fn wr_for_each(t: &[u8], r: &mut Line) {
    r.iter_mut()
        .zip(t)
        .for_each(|(c, &b)| *c = text_cell(char::from(b)));
}
fn wr_fill_patch(t: &[u8], r: &mut Line) {
    r[..t.len()].fill(text_cell(' '));
    for (c, &b) in r.iter_mut().zip(t) {
        c.ch = char::from(b);
    }
}
fn wr_splice(t: &[u8], r: &mut Line) {
    r.splice(..t.len(), t.iter().map(|&b| text_cell(char::from(b))));
}
fn wr_chunks(t: &[u8], r: &mut Line) {
    for (cells, bytes) in r.chunks_mut(8).zip(t.chunks(8)) {
        for (c, &b) in cells.iter_mut().zip(bytes) {
            *c = text_cell(char::from(b));
        }
    }
}
fn wr_template(t: &[u8], r: &mut Line) {
    let blank = Cell::blank(Color::Default);
    for (c, &b) in r.iter_mut().zip(t) {
        *c = Cell {
            ch: b as char,
            ..blank
        };
    }
}
fn wr_reverse(t: &[u8], r: &mut Line) {
    for (c, &b) in r[..t.len()].iter_mut().rev().zip(t.iter().rev()) {
        *c = text_cell(char::from(b));
    }
}
fn wr_copy_slice(t: &[u8], r: &mut Line) {
    let cells: Line = t.iter().map(|&b| text_cell(char::from(b))).collect();
    r[..cells.len()].copy_from_slice(&cells);
}

#[test]
#[ignore = "benchmark"]
fn bench_row_write_variants() {
    let variants: [(&str, Write); 10] = [
        ("indexed", wr_indexed),
        ("zipped", wr_zipped),
        ("sliced", wr_sliced),
        ("for_each", wr_for_each),
        ("fill_patch", wr_fill_patch),
        ("splice", wr_splice),
        ("chunks", wr_chunks),
        ("template", wr_template),
        ("reverse", wr_reverse),
        ("copy_slice", wr_copy_slice),
    ];
    for cols in [80, 400] {
        let text = vec![b'x'; cols];
        let mut expected = blank_line(cols, Color::Default);
        wr_indexed(&text, &mut expected);
        for (name, run) in variants {
            let mut row = blank_line(cols, Color::Default);
            run(&text, &mut row);
            assert_eq!(row, expected, "{name}");
            bench("term_row_write", name, cols, || {
                run(black_box(&text), &mut row);
                black_box(&row);
            });
        }
    }
}
