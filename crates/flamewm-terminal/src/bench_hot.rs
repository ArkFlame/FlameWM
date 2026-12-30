//! Implementation variants of the typing and plain-output hot paths: the printable-run scan, the unchanged-run
//! check, the row write, the live-grid scroll and dirty-row collection. `current` calls production code; every other
//! variant is checked to return the same result before it is timed.
#![allow(clippy::needless_range_loop, clippy::type_complexity)]

use std::collections::VecDeque;
use std::hint::black_box;

use crate::parser::printable_prefix;
use crate::screen::{Cell, Color, Line, attr, drain_dirty, fill_ascii, lift_top_line, run_differs};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;

// ---- printable-run scan ------------------------------------------------------------------------------------------

fn unprintable(byte: u8) -> bool {
    byte.wrapping_sub(0x20) > 0x5e
}

/// The one-table-load-per-byte scan production used before the block scan.
fn scan_table(bytes: &[u8]) -> usize {
    const PRINTABLE_ASCII: [bool; 256] = {
        let mut table = [false; 256];
        let mut byte = 0x20;
        while byte <= 0x7e {
            table[byte] = true;
            byte += 1;
        }
        table
    };
    bytes
        .iter()
        .position(|&byte| !PRINTABLE_ASCII[byte as usize])
        .unwrap_or(bytes.len())
}

fn scan_range(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|byte| !(0x20..=0x7e).contains(byte))
        .unwrap_or(bytes.len())
}

fn scan_wrapping_sub(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&byte| unprintable(byte))
        .unwrap_or(bytes.len())
}

fn scan_index_loop(bytes: &[u8]) -> usize {
    let mut at = 0;
    while at < bytes.len() && !unprintable(bytes[at]) {
        at += 1;
    }
    at
}

fn scan_take_while(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|&&byte| !unprintable(byte)).count()
}

fn scan_split(bytes: &[u8]) -> usize {
    bytes
        .split(|&byte| unprintable(byte))
        .next()
        .map_or(0, <[u8]>::len)
}

/// Skips whole blocks that are all printable (a branch-free fold the compiler can vectorise), then finishes bytewise.
fn scan_blocks<const N: usize>(bytes: &[u8]) -> usize {
    let (blocks, _) = bytes.as_chunks::<N>();
    let clean = blocks
        .iter()
        .take_while(|block| {
            !block
                .iter()
                .fold(false, |bad, &byte| bad | unprintable(byte))
        })
        .count();
    let start = clean * N;
    start + scan_wrapping_sub(&bytes[start..])
}

/// High bit set in every byte lane of `word` that is not printable ASCII.
fn bad_lanes_u64(word: u64) -> u64 {
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let low = word & !HIGH;
    let at_least_space = low + 0x6060_6060_6060_6060;
    let delete = low + 0x0101_0101_0101_0101;
    (word | !at_least_space | delete) & HIGH
}

fn scan_swar_u64(bytes: &[u8]) -> usize {
    let (blocks, rest) = bytes.as_chunks::<8>();
    for (index, block) in blocks.iter().enumerate() {
        let bad = bad_lanes_u64(u64::from_le_bytes(*block));
        if bad != 0 {
            return index * 8 + bad.trailing_zeros() as usize / 8;
        }
    }
    blocks.len() * 8 + scan_wrapping_sub(rest)
}

fn scan_swar_u64_pairs(bytes: &[u8]) -> usize {
    let (blocks, _) = bytes.as_chunks::<16>();
    let clean = blocks
        .iter()
        .take_while(|block| {
            let wide = u128::from_le_bytes(**block);
            bad_lanes_u64(wide as u64) | bad_lanes_u64((wide >> 64) as u64) == 0
        })
        .count();
    let start = clean * 16;
    start + scan_swar_u64(&bytes[start..])
}

/// Sums every printable run of `data`, stepping over the byte that ended each one, as the parser does.
fn walk(data: &[u8], scan: impl Fn(&[u8]) -> usize) -> usize {
    let mut rest = data;
    let mut total = 0;
    while !rest.is_empty() {
        let end = scan(rest);
        total += end;
        rest = &rest[(end + 1).min(rest.len())..];
    }
    total
}

fn scan_case(area: &str, variant: &str, data: &[u8], scan: impl Fn(&[u8]) -> usize + Copy) {
    for len in 0..80 {
        let mut probe = vec![b'a'; len];
        assert_eq!(scan(&probe), len, "{variant} clean {len}");
        for at in 0..len {
            for bad in [0x00, 0x0d, 0x1b, 0x1f, 0x7f, 0x80, 0xe2, 0xff] {
                probe[at] = bad;
                assert_eq!(scan(&probe), at, "{variant} {bad:#x} at {at} of {len}");
            }
            for good in [0x20, 0x7e] {
                probe[at] = good;
                assert_eq!(scan(&probe), len, "{variant} {good:#x} at {at} of {len}");
            }
        }
    }
    assert_eq!(
        walk(data, scan),
        walk(data, printable_prefix),
        "{variant} walk"
    );
    bench(area, variant, data.len(), || {
        black_box(walk(black_box(data), scan));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_hot_scan_printable() {
    let lines =
        b"   Compiling flamewm-terminal v0.0.22 (/work/crates/flamewm-terminal)\r\n".repeat(64);
    let long = vec![b'x'; 4096];
    let short = b"ls\r\n$ \r\n".repeat(512);
    for (name, data) in [("lines", lines), ("long", long), ("short", short)] {
        let area = format!("term_scan_printable_{name}");
        scan_case(&area, "current", &data, printable_prefix);
        scan_case(&area, "table_lookup", &data, scan_table);
        scan_case(&area, "range_contains", &data, scan_range);
        scan_case(&area, "wrapping_sub", &data, scan_wrapping_sub);
        scan_case(&area, "index_loop", &data, scan_index_loop);
        scan_case(&area, "take_while_count", &data, scan_take_while);
        scan_case(&area, "split_first", &data, scan_split);
        scan_case(&area, "blocks_8", &data, scan_blocks::<8>);
        scan_case(&area, "blocks_16", &data, scan_blocks::<16>);
        scan_case(&area, "blocks_32", &data, scan_blocks::<32>);
        scan_case(&area, "swar_u64", &data, scan_swar_u64);
        scan_case(&area, "swar_u64_pairs", &data, scan_swar_u64_pairs);
    }
}

// ---- unchanged-run check -----------------------------------------------------------------------------------------

fn template() -> Cell {
    Cell {
        ch: ' ',
        fg: Color::Indexed(2),
        bg: Color::Default,
        attrs: attr::BOLD,
        mark: 0,
    }
}

fn text(len: usize) -> Vec<u8> {
    b"   Compiling flamewm-terminal v0.0.22 (/work/crates) "
        .iter()
        .copied()
        .cycle()
        .take(len)
        .collect()
}

fn cell_of(byte: u8, template: Cell) -> Cell {
    Cell {
        ch: char::from(byte),
        ..template
    }
}

/// Fills `scratch` with the cells the run would write.
fn build(bytes: &[u8], template: Cell, scratch: &mut Vec<Cell>) {
    scratch.clear();
    scratch.extend(bytes.iter().map(|&byte| cell_of(byte, template)));
}

type Differs = fn(&[Cell], &[u8], Cell, &mut Vec<Cell>) -> bool;

fn differs_current(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    run_differs(cells, bytes, template)
}

fn differs_all(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    !cells
        .iter()
        .zip(bytes)
        .all(|(cell, &byte)| *cell == cell_of(byte, template))
}

fn differs_indexed(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    let len = cells.len().min(bytes.len());
    for at in 0..len {
        if cells[at] != cell_of(bytes[at], template) {
            return true;
        }
    }
    false
}

fn differs_no_exit(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    cells
        .iter()
        .zip(bytes)
        .fold(false, |changed, (cell, &byte)| {
            changed | (*cell != cell_of(byte, template))
        })
}

fn differs_chunks(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    cells.chunks(8).zip(bytes.chunks(8)).any(|(cells, bytes)| {
        cells
            .iter()
            .zip(bytes)
            .fold(false, |changed, (cell, &byte)| {
                changed | (*cell != cell_of(byte, template))
            })
    })
}

fn differs_fields(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    cells.iter().zip(bytes).any(|(cell, &byte)| {
        cell.ch != char::from(byte)
            || cell.fg != template.fg
            || cell.bg != template.bg
            || cell.attrs != template.attrs
            || cell.mark != template.mark
    })
}

fn differs_char_then_style(
    cells: &[Cell],
    bytes: &[u8],
    template: Cell,
    _: &mut Vec<Cell>,
) -> bool {
    cells
        .iter()
        .zip(bytes)
        .any(|(cell, &byte)| cell.ch != char::from(byte))
        || cells.iter().take(bytes.len()).any(|cell| {
            cell.fg != template.fg
                || cell.bg != template.bg
                || cell.attrs != template.attrs
                || cell.mark != template.mark
        })
}

fn colour_bits(colour: Color) -> u32 {
    match colour {
        Color::Default => 0,
        Color::Indexed(index) => 0x0100_0000 | u32::from(index),
        Color::Rgb(r, g, b) => 0x0200_0000 | u32::from_be_bytes([0, r, g, b]),
    }
}

fn pack(cell: &Cell) -> u128 {
    u128::from(u32::from(cell.ch))
        | u128::from(colour_bits(cell.fg)) << 32
        | u128::from(colour_bits(cell.bg)) << 64
        | u128::from(cell.attrs) << 96
        | u128::from(cell.mark) << 112
}

fn differs_packed(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    let style = pack(&Cell {
        ch: '\0',
        ..template
    });
    cells
        .iter()
        .zip(bytes)
        .any(|(cell, &byte)| pack(cell) != style | u128::from(byte))
}

fn differs_iter_eq(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    !cells
        .iter()
        .copied()
        .eq(bytes.iter().map(|&byte| cell_of(byte, template)))
}

fn differs_scratch_slice(
    cells: &[Cell],
    bytes: &[u8],
    template: Cell,
    scratch: &mut Vec<Cell>,
) -> bool {
    build(bytes, template, scratch);
    cells != scratch.as_slice()
}

fn differs_reverse(cells: &[Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) -> bool {
    cells
        .iter()
        .zip(bytes)
        .rev()
        .any(|(cell, &byte)| *cell != cell_of(byte, template))
}

#[test]
#[ignore = "benchmark"]
fn bench_hot_row_unchanged() {
    let variants: [(&str, Differs); 11] = [
        ("current", differs_current),
        ("zip_all", differs_all),
        ("index_loop", differs_indexed),
        ("fold_no_exit", differs_no_exit),
        ("chunks_8", differs_chunks),
        ("field_compare", differs_fields),
        ("char_then_style", differs_char_then_style),
        ("packed_u128", differs_packed),
        ("iterator_eq", differs_iter_eq),
        ("scratch_slice_eq", differs_scratch_slice),
        ("reverse", differs_reverse),
    ];
    let template = template();
    for len in [1_usize, 80, 320] {
        let bytes = text(len);
        let same: Vec<Cell> = bytes.iter().map(|&b| cell_of(b, template)).collect();
        let blank = vec![Cell::blank(Color::Default); len];
        let mut last = same.clone();
        last[len - 1].ch = '#';
        let mut scratch = Vec::with_capacity(len);
        for (name, differs) in variants {
            assert!(!differs(&same, &bytes, template, &mut scratch), "{name}");
            for at in 0..len {
                for field in 0..5 {
                    let mut cells = same.clone();
                    match field {
                        0 => cells[at].ch = '#',
                        1 => cells[at].fg = Color::Rgb(1, 2, 3),
                        2 => cells[at].bg = Color::Indexed(0),
                        3 => cells[at].attrs = attr::WRAPPED,
                        _ => cells[at].mark = 1,
                    }
                    assert!(
                        differs(&cells, &bytes, template, &mut scratch),
                        "{name} field {field} at {at}"
                    );
                }
            }
            for (case, cells) in [("same", &same), ("fresh", &blank), ("last", &last)] {
                bench(&format!("term_row_unchanged_{case}"), name, len, || {
                    black_box(differs(
                        black_box(cells),
                        black_box(&bytes),
                        black_box(template),
                        &mut scratch,
                    ));
                });
            }
        }
    }
}

// ---- row write ---------------------------------------------------------------------------------------------------

type Fill = fn(&mut [Cell], &[u8], Cell, &mut Vec<Cell>);

fn fill_current(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    fill_ascii(cells, bytes, template);
}

fn fill_indexed(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    for at in 0..cells.len().min(bytes.len()) {
        cells[at] = cell_of(bytes[at], template);
    }
}

fn fill_fields(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    for (cell, &byte) in cells.iter_mut().zip(bytes) {
        cell.ch = char::from(byte);
        cell.fg = template.fg;
        cell.bg = template.bg;
        cell.attrs = template.attrs;
        cell.mark = template.mark;
    }
}

fn fill_template_then_char(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    cells.fill(template);
    for (cell, &byte) in cells.iter_mut().zip(bytes) {
        cell.ch = char::from(byte);
    }
}

fn fill_scratch_copy(cells: &mut [Cell], bytes: &[u8], template: Cell, scratch: &mut Vec<Cell>) {
    build(bytes, template, scratch);
    cells.copy_from_slice(scratch);
}

fn fill_arrays_8(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    let (cell_blocks, cell_rest) = cells.as_chunks_mut::<8>();
    let (byte_blocks, byte_rest) = bytes.as_chunks::<8>();
    for (cells, bytes) in cell_blocks.iter_mut().zip(byte_blocks) {
        for at in 0..8 {
            cells[at] = cell_of(bytes[at], template);
        }
    }
    fill_ascii(cell_rest, byte_rest, template);
}

fn fill_from_fn_4(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    let (cell_blocks, cell_rest) = cells.as_chunks_mut::<4>();
    let (byte_blocks, byte_rest) = bytes.as_chunks::<4>();
    for (cells, bytes) in cell_blocks.iter_mut().zip(byte_blocks) {
        *cells = std::array::from_fn(|at| cell_of(bytes[at], template));
    }
    fill_ascii(cell_rest, byte_rest, template);
}

/// A table of the 95 printable cells for the current pen, rebuilt only when the pen changes.
fn fill_pen_table(cells: &mut [Cell], bytes: &[u8], template: Cell, table: &mut Vec<Cell>) {
    if table.len() != 95 || table[0] != cell_of(b' ', template) {
        table.clear();
        table.extend((0x20..=0x7e).map(|byte| cell_of(byte, template)));
    }
    for (cell, &byte) in cells.iter_mut().zip(bytes) {
        *cell = table[usize::from(byte - 0x20)];
    }
}

fn fill_reverse(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    for (cell, &byte) in cells.iter_mut().zip(bytes).rev() {
        *cell = cell_of(byte, template);
    }
}

fn fill_for_each(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    bytes
        .iter()
        .map(|&byte| cell_of(byte, template))
        .zip(cells.iter_mut())
        .for_each(|(new, cell)| *cell = new);
}

fn fill_skip_equal(cells: &mut [Cell], bytes: &[u8], template: Cell, _: &mut Vec<Cell>) {
    for (cell, &byte) in cells.iter_mut().zip(bytes) {
        let new = cell_of(byte, template);
        if *cell != new {
            *cell = new;
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_hot_row_fill() {
    let variants: [(&str, Fill); 11] = [
        ("current", fill_current),
        ("index_loop", fill_indexed),
        ("field_stores", fill_fields),
        ("template_then_char", fill_template_then_char),
        ("scratch_then_copy", fill_scratch_copy),
        ("arrays_8", fill_arrays_8),
        ("from_fn_4", fill_from_fn_4),
        ("pen_table", fill_pen_table),
        ("reverse", fill_reverse),
        ("map_zip_for_each", fill_for_each),
        ("skip_equal", fill_skip_equal),
    ];
    let template = template();
    for len in [1_usize, 80, 320] {
        let bytes = text(len);
        let mut want = vec![Cell::blank(Color::Default); len];
        fill_ascii(&mut want, &bytes, template);
        for (name, fill) in variants {
            let mut cells = vec![Cell::blank(Color::Default); len];
            let mut scratch = Vec::with_capacity(len.max(95));
            fill(&mut cells, &bytes, template, &mut scratch);
            assert_eq!(cells, want, "{name}");
            let other = Cell {
                fg: Color::Rgb(9, 8, 7),
                ..template
            };
            fill(&mut cells, &bytes, other, &mut scratch);
            assert!(
                cells
                    .iter()
                    .zip(&bytes)
                    .all(|(c, &b)| *c == cell_of(b, other)),
                "{name} pen change"
            );
            bench("term_row_fill", name, len, || {
                fill(
                    black_box(&mut cells),
                    black_box(&bytes),
                    black_box(template),
                    &mut scratch,
                );
                black_box(&cells);
            });
        }
    }
}

// ---- live-grid scroll --------------------------------------------------------------------------------------------

/// A live grid that can drop its top line, open a blank one at the bottom and hand that line out for writing.
trait Grid {
    fn scroll(&mut self, blank: Cell);
    fn bottom(&mut self) -> &mut [Cell];
    fn snapshot(&self) -> Vec<Line>;
}

fn lines(cols: usize, rows: usize) -> Vec<Line> {
    (0..rows)
        .map(|row| {
            let ch = char::from(b'a' + (row % 26) as u8);
            vec![
                Cell {
                    ch,
                    ..Cell::blank(Color::Default)
                };
                cols
            ]
        })
        .collect()
}

/// A `Vec` of lines scrolled by one of the in-place strategies, chosen at compile time.
struct Lines<const KIND: u8>(Vec<Line>);

impl<const KIND: u8> Grid for Lines<KIND> {
    fn scroll(&mut self, blank: Cell) {
        let grid = &mut self.0;
        let rows = grid.len();
        match KIND {
            0 => lift_top_line(grid).fill(blank),
            1 => {
                grid.rotate_right(rows - 1);
                grid[rows - 1].fill(blank);
            }
            2 => {
                for at in 1..rows {
                    grid.swap(at - 1, at);
                }
                grid[rows - 1].fill(blank);
            }
            3 => {
                let mut line = grid.remove(0);
                line.fill(blank);
                grid.push(line);
            }
            4 => {
                let mut top = std::mem::take(&mut grid[0]);
                for at in 1..rows {
                    grid[at - 1] = std::mem::take(&mut grid[at]);
                }
                top.fill(blank);
                grid[rows - 1] = top;
            }
            5 => {
                for at in 1..rows {
                    let (above, below) = grid.split_at_mut(at);
                    above[at - 1].copy_from_slice(&below[0]);
                }
                grid[rows - 1].fill(blank);
            }
            _ => {
                let cols = grid[0].len();
                grid.rotate_left(1);
                grid[rows - 1] = vec![blank; cols];
            }
        }
    }

    fn bottom(&mut self) -> &mut [Cell] {
        let last = self.0.len() - 1;
        &mut self.0[last]
    }

    fn snapshot(&self) -> Vec<Line> {
        self.0.clone()
    }
}

struct Deque(VecDeque<Line>);

impl Grid for Deque {
    fn scroll(&mut self, blank: Cell) {
        if let Some(mut line) = self.0.pop_front() {
            line.fill(blank);
            self.0.push_back(line);
        }
    }

    fn bottom(&mut self) -> &mut [Cell] {
        let last = self.0.len() - 1;
        &mut self.0[last]
    }

    fn snapshot(&self) -> Vec<Line> {
        self.0.iter().cloned().collect()
    }
}

/// Lines never move; `head` is the slot of the top row.
struct Ring {
    lines: Vec<Line>,
    head: usize,
}

impl Grid for Ring {
    fn scroll(&mut self, blank: Cell) {
        self.lines[self.head].fill(blank);
        self.head += 1;
        if self.head == self.lines.len() {
            self.head = 0;
        }
    }

    fn bottom(&mut self) -> &mut [Cell] {
        let rows = self.lines.len();
        &mut self.lines[(self.head + rows - 1) % rows]
    }

    fn snapshot(&self) -> Vec<Line> {
        let (wrapped, first) = self.lines.split_at(self.head);
        first.iter().chain(wrapped).cloned().collect()
    }
}

/// Lines never move; a row-to-slot table rotates.
struct Order {
    lines: Vec<Line>,
    order: Vec<u32>,
}

impl Grid for Order {
    fn scroll(&mut self, blank: Cell) {
        self.order.rotate_left(1);
        if let Some(&slot) = self.order.last() {
            self.lines[slot as usize].fill(blank);
        }
    }

    fn bottom(&mut self) -> &mut [Cell] {
        let slot = self.order[self.order.len() - 1] as usize;
        &mut self.lines[slot]
    }

    fn snapshot(&self) -> Vec<Line> {
        self.order
            .iter()
            .map(|&slot| self.lines[slot as usize].clone())
            .collect()
    }
}

/// One cell buffer for the whole grid, moved with `copy_within`.
struct Flat {
    cells: Vec<Cell>,
    cols: usize,
}

impl Grid for Flat {
    fn scroll(&mut self, blank: Cell) {
        let len = self.cells.len();
        self.cells.copy_within(self.cols.., 0);
        self.cells[len - self.cols..].fill(blank);
    }

    fn bottom(&mut self) -> &mut [Cell] {
        let start = self.cells.len() - self.cols;
        &mut self.cells[start..]
    }

    fn snapshot(&self) -> Vec<Line> {
        self.cells.chunks(self.cols).map(<[Cell]>::to_vec).collect()
    }
}

/// One cell buffer used as a ring of rows.
struct FlatRing {
    cells: Vec<Cell>,
    cols: usize,
    head: usize,
}

impl Grid for FlatRing {
    fn scroll(&mut self, blank: Cell) {
        let start = self.head * self.cols;
        self.cells[start..start + self.cols].fill(blank);
        self.head += 1;
        if self.head * self.cols == self.cells.len() {
            self.head = 0;
        }
    }

    fn bottom(&mut self) -> &mut [Cell] {
        let rows = self.cells.len() / self.cols;
        let start = (self.head + rows - 1) % rows * self.cols;
        &mut self.cells[start..start + self.cols]
    }

    fn snapshot(&self) -> Vec<Line> {
        let (wrapped, first) = self.cells.split_at(self.head * self.cols);
        first
            .chunks(self.cols)
            .chain(wrapped.chunks(self.cols))
            .map(<[Cell]>::to_vec)
            .collect()
    }
}

/// Writes a distinct character on the bottom row, then scrolls.
fn step(grid: &mut impl Grid, turn: usize) {
    grid.bottom()[0].ch = char::from(b'A' + (turn % 26) as u8);
    grid.scroll(Cell::blank(Color::Default));
}

fn scroll_case<G: Grid>(name: &str, cols: usize, rows: usize, make: impl Fn() -> G) {
    let mut grid = make();
    let mut want = Lines::<0>(lines(cols, rows));
    for turn in 0..rows * 2 + 3 {
        step(&mut grid, turn);
        step(&mut want, turn);
        assert_eq!(grid.snapshot(), want.0, "{name} turn {turn}");
    }
    let mut turn = 0;
    bench(&format!("term_scroll_rows_{cols}col"), name, rows, || {
        turn += 1;
        step(&mut grid, black_box(turn));
        black_box(grid.bottom());
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_hot_scroll_rows() {
    for (cols, rows) in [(80, 24), (200, 50), (320, 90)] {
        let grid = || lines(cols, rows);
        scroll_case("current", cols, rows, || Lines::<0>(grid()));
        scroll_case("rotate_right", cols, rows, || Lines::<1>(grid()));
        scroll_case("swap_chain", cols, rows, || Lines::<2>(grid()));
        scroll_case("remove_push", cols, rows, || Lines::<3>(grid()));
        scroll_case("take_shift", cols, rows, || Lines::<4>(grid()));
        scroll_case("copy_cells_up", cols, rows, || Lines::<5>(grid()));
        scroll_case("fresh_line_alloc", cols, rows, || Lines::<6>(grid()));
        scroll_case("vecdeque", cols, rows, || Deque(grid().into()));
        scroll_case("ring_head", cols, rows, || Ring {
            lines: grid(),
            head: 0,
        });
        scroll_case("order_table", cols, rows, || Order {
            lines: grid(),
            order: (0..rows as u32).collect(),
        });
        scroll_case("flat_copy_within", cols, rows, || Flat {
            cells: grid().concat(),
            cols,
        });
        scroll_case("flat_ring", cols, rows, || FlatRing {
            cells: grid().concat(),
            cols,
            head: 0,
        });
    }
}

// ---- dirty-row collection ----------------------------------------------------------------------------------------

type Drain = fn(&mut [bool], &mut Vec<usize>);

fn drain_filter_extend(bits: &mut [bool], out: &mut Vec<usize>) {
    out.extend(
        bits.iter()
            .enumerate()
            .filter(|&(_, &dirty)| dirty)
            .map(|(row, _)| row),
    );
    bits.fill(false);
}

fn drain_any_first(bits: &mut [bool], out: &mut Vec<usize>) {
    if bits.contains(&true) {
        drain_dirty(bits, out);
    }
}

fn drain_position(bits: &mut [bool], out: &mut Vec<usize>) {
    let mut at = 0;
    while let Some(found) = bits[at..].iter().position(|&dirty| dirty) {
        at += found;
        bits[at] = false;
        out.push(at);
        at += 1;
    }
}

fn drain_take(bits: &mut [bool], out: &mut Vec<usize>) {
    for row in 0..bits.len() {
        if std::mem::take(&mut bits[row]) {
            out.push(row);
        }
    }
}

fn drain_chunks<const N: usize>(bits: &mut [bool], out: &mut Vec<usize>) {
    for (index, chunk) in bits.chunks_mut(N).enumerate() {
        if chunk.iter().fold(false, |any, &dirty| any | dirty) {
            for (at, dirty) in chunk.iter_mut().enumerate() {
                if std::mem::take(dirty) {
                    out.push(index * N + at);
                }
            }
        }
    }
}

fn drain_word(bits: &mut [bool], out: &mut Vec<usize>) {
    let (blocks, rest) = bits.as_chunks_mut::<8>();
    let tail = blocks.len() * 8;
    for (index, block) in blocks.iter_mut().enumerate() {
        let mut word = u64::from_le_bytes(block.map(u8::from));
        if word != 0 {
            block.fill(false);
            while word != 0 {
                out.push(index * 8 + word.trailing_zeros() as usize / 8);
                word &= word - 1;
            }
        }
    }
    for (at, dirty) in rest.iter_mut().enumerate() {
        if std::mem::take(dirty) {
            out.push(tail + at);
        }
    }
}

fn drain_branchless(bits: &mut [bool], out: &mut Vec<usize>) {
    out.resize(bits.len(), 0);
    let mut len = 0;
    for (row, dirty) in bits.iter_mut().enumerate() {
        out[len] = row;
        len += usize::from(std::mem::take(dirty));
    }
    out.truncate(len);
}

fn drain_reverse(bits: &mut [bool], out: &mut Vec<usize>) {
    for (row, dirty) in bits.iter_mut().enumerate().rev() {
        if std::mem::take(dirty) {
            out.push(row);
        }
    }
    out.reverse();
}

fn drain_retain(bits: &mut [bool], out: &mut Vec<usize>) {
    out.extend(0..bits.len());
    out.retain(|&row| std::mem::take(&mut bits[row]));
}

#[test]
#[ignore = "benchmark"]
fn bench_hot_dirty_take() {
    let variants: [(&str, Drain); 11] = [
        ("current", drain_dirty),
        ("filter_extend", drain_filter_extend),
        ("any_first", drain_any_first),
        ("position_skip", drain_position),
        ("mem_take", drain_take),
        ("chunks_8", drain_chunks::<8>),
        ("chunks_32", drain_chunks::<32>),
        ("word_trailing_zeros", drain_word),
        ("branchless_store", drain_branchless),
        ("reverse_push", drain_reverse),
        ("retain", drain_retain),
    ];
    for rows in [24_usize, 90] {
        let none: Vec<usize> = Vec::new();
        let one = vec![rows - 1];
        let sparse: Vec<usize> = (0..rows).step_by(7).collect();
        let all: Vec<usize> = (0..rows).collect();
        for (case, marks) in [
            ("none", none),
            ("one", one),
            ("sparse", sparse),
            ("all", all),
        ] {
            for (name, drain) in variants {
                let mut bits = vec![false; rows];
                let mut out = Vec::with_capacity(rows);
                for &row in &marks {
                    bits[row] = true;
                }
                drain(&mut bits, &mut out);
                assert_eq!(out, marks, "{name} {case}");
                assert!(!bits.contains(&true), "{name} {case} clears");
                bench(&format!("term_dirty_take_{case}"), name, rows, || {
                    for &row in black_box(&marks) {
                        bits[row] = true;
                    }
                    out.clear();
                    drain(black_box(&mut bits), &mut out);
                    black_box(&out);
                });
            }
        }
    }
}
