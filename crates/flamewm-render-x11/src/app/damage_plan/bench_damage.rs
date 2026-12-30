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

type Edges = (i64, i64, i64, i64);

fn edges(r: PixelRegion) -> Edges {
    (
        i64::from(r.x),
        i64::from(r.y),
        i64::from(r.x) + i64::from(r.width),
        i64::from(r.y) + i64::from(r.height),
    )
}

fn region(x0: i64, y0: i64, x1: i64, y1: i64) -> PixelRegion {
    PixelRegion {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    }
}

/// Merges sorted `(start, end)` intervals that overlap or touch.
fn merge_spans(spans: &mut Vec<(i64, i64)>) {
    spans.sort_unstable();
    let mut kept = 0;
    for i in 0..spans.len() {
        let (start, end) = spans[i];
        if kept > 0 && start <= spans[kept - 1].1 {
            spans[kept - 1].1 = spans[kept - 1].1.max(end);
        } else {
            spans[kept] = (start, end);
            kept += 1;
        }
    }
    spans.truncate(kept);
}

fn axis_cuts(values: impl Iterator<Item = i64>) -> Vec<i64> {
    let mut cuts: Vec<i64> = values.collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

/// The unique band form of a pixel set, so different decompositions of one union compare equal.
fn canonical(rects: &[PixelRegion]) -> Vec<(i64, i64, Vec<(i64, i64)>)> {
    let cuts = axis_cuts(rects.iter().flat_map(|&r| [edges(r).1, edges(r).3]));
    let mut out: Vec<(i64, i64, Vec<(i64, i64)>)> = Vec::new();
    for band in cuts.windows(2) {
        let mut spans: Vec<(i64, i64)> = rects
            .iter()
            .map(|&r| edges(r))
            .filter(|e| e.0 < e.2 && e.1 <= band[0] && e.3 >= band[1])
            .map(|e| (e.0, e.2))
            .collect();
        merge_spans(&mut spans);
        if spans.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.1 == band[0] && last.2 == spans => last.1 = band[1],
            _ => out.push((band[0], band[1], spans)),
        }
    }
    out
}

/// The production subtraction loop; `precheck` skips regions that miss the incoming rect.
fn subtract_all(rects: &[PixelRegion], precheck: bool) -> Vec<PixelRegion> {
    let mut out: Vec<PixelRegion> = Vec::with_capacity(rects.len());
    let (mut pieces, mut next) = (Vec::new(), Vec::new());
    for &rect in rects {
        if rect.area() == 0 {
            continue;
        }
        pieces.clear();
        pieces.push(rect);
        for existing in &out {
            if precheck && !rect.intersects(*existing) {
                continue;
            }
            next.clear();
            for piece in &pieces {
                subtract_region(*piece, *existing, &mut next);
            }
            std::mem::swap(&mut pieces, &mut next);
            if pieces.is_empty() {
                break;
            }
        }
        out.extend_from_slice(&pieces);
    }
    out
}

/// Depth-first: each fragment is only tested against the regions after the one that cut it.
fn carve(piece: PixelRegion, against: &[PixelRegion], out: &mut Vec<PixelRegion>) {
    let Some(at) = against.iter().position(|&other| piece.intersects(other)) else {
        out.push(piece);
        return;
    };
    let mut parts = Vec::with_capacity(4);
    subtract_region(piece, against[at], &mut parts);
    for part in parts {
        carve(part, &against[at + 1..], out);
    }
}

fn union_recursive(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut out: Vec<PixelRegion> = Vec::with_capacity(rects.len());
    let mut fresh = Vec::new();
    for &rect in rects {
        if rect.area() == 0 {
            continue;
        }
        carve(rect, &out, &mut fresh);
        out.append(&mut fresh);
    }
    out
}

fn union_covered_skip(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut out: Vec<PixelRegion> = Vec::with_capacity(rects.len());
    let mut fresh = Vec::new();
    for &rect in rects {
        let (x0, y0, x1, y1) = edges(rect);
        let covered = out.iter().any(|&o| {
            let e = edges(o);
            e.0 <= x0 && e.1 <= y0 && e.2 >= x1 && e.3 >= y1
        });
        if rect.area() == 0 || covered {
            continue;
        }
        carve(rect, &out, &mut fresh);
        out.append(&mut fresh);
    }
    out
}

fn union_bounds_precheck(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut out: Vec<PixelRegion> = Vec::with_capacity(rects.len());
    let mut fresh = Vec::new();
    let (mut bx0, mut by0, mut bx1, mut by1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for &rect in rects {
        if rect.area() == 0 {
            continue;
        }
        let (x0, y0, x1, y1) = edges(rect);
        if x0 >= bx1 || x1 <= bx0 || y0 >= by1 || y1 <= by0 {
            out.push(rect);
        } else {
            carve(rect, &out, &mut fresh);
            out.append(&mut fresh);
        }
        (bx0, by0) = (bx0.min(x0), by0.min(y0));
        (bx1, by1) = (bx1.max(x1), by1.max(y1));
    }
    out
}

fn union_prefiltered(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut out: Vec<PixelRegion> = Vec::with_capacity(rects.len());
    let (mut near, mut pieces, mut next) = (Vec::new(), Vec::new(), Vec::new());
    for &rect in rects {
        if rect.area() == 0 {
            continue;
        }
        near.clear();
        near.extend(out.iter().copied().filter(|&o| rect.intersects(o)));
        pieces.clear();
        pieces.push(rect);
        for &existing in &near {
            next.clear();
            for &piece in &pieces {
                subtract_region(piece, existing, &mut next);
            }
            std::mem::swap(&mut pieces, &mut next);
        }
        out.extend_from_slice(&pieces);
    }
    out
}

fn union_largest_first(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let mut sorted = rects.to_vec();
    sorted.sort_unstable_by_key(|r| std::cmp::Reverse(r.area()));
    subtract_all(&sorted, true)
}

/// Vertical bands as `union_bands`, but with the axes swapped.
fn union_columns(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let cuts = axis_cuts(rects.iter().flat_map(|&r| [edges(r).0, edges(r).2]));
    let mut out = Vec::new();
    let mut spans: Vec<(i64, i64)> = Vec::new();
    for band in cuts.windows(2) {
        spans.clear();
        spans.extend(
            rects
                .iter()
                .map(|&r| edges(r))
                .filter(|e| e.0 <= band[0] && e.2 >= band[1])
                .map(|e| (e.1, e.3)),
        );
        merge_spans(&mut spans);
        out.extend(
            spans
                .iter()
                .map(|&(y0, y1)| region(band[0], y0, band[1], y1)),
        );
    }
    out
}

/// Coordinate compression: mark covered cells, then emit one rect per run in each row.
fn union_cell_grid(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let xs = axis_cuts(rects.iter().flat_map(|&r| [edges(r).0, edges(r).2]));
    let ys = axis_cuts(rects.iter().flat_map(|&r| [edges(r).1, edges(r).3]));
    if xs.len() < 2 || ys.len() < 2 {
        return Vec::new();
    }
    let (cols, rows) = (xs.len() - 1, ys.len() - 1);
    let mut cells = vec![false; cols * rows];
    for &rect in rects {
        let (x0, y0, x1, y1) = edges(rect);
        let (c0, c1) = (
            xs.partition_point(|&x| x < x0),
            xs.partition_point(|&x| x < x1),
        );
        let (r0, r1) = (
            ys.partition_point(|&y| y < y0),
            ys.partition_point(|&y| y < y1),
        );
        for row in r0..r1 {
            cells[row * cols + c0..row * cols + c1].fill(true);
        }
    }
    let mut out = Vec::new();
    for row in 0..rows {
        let mut col = 0;
        while col < cols {
            if !cells[row * cols + col] {
                col += 1;
                continue;
            }
            let start = col;
            while col < cols && cells[row * cols + col] {
                col += 1;
            }
            out.push(region(xs[start], ys[row], xs[col], ys[row + 1]));
        }
    }
    out
}

/// Y bands whose covered x cells are bits of a `u128`; needs at most 129 distinct x edges.
fn union_bit_rows(rects: &[PixelRegion]) -> Vec<PixelRegion> {
    let xs = axis_cuts(rects.iter().flat_map(|&r| [edges(r).0, edges(r).2]));
    let ys = axis_cuts(rects.iter().flat_map(|&r| [edges(r).1, edges(r).3]));
    assert!(xs.len() <= 129, "too many x edges for one u128 row");
    let masks: Vec<(i64, i64, u128)> = rects
        .iter()
        .map(|&r| {
            let (x0, y0, x1, y1) = edges(r);
            let (c0, c1) = (
                xs.partition_point(|&x| x < x0),
                xs.partition_point(|&x| x < x1),
            );
            let mask = if c1 > c0 {
                (u128::MAX >> (128 - (c1 - c0))) << c0
            } else {
                0
            };
            (y0, y1, mask)
        })
        .collect();
    let mut out = Vec::new();
    for band in ys.windows(2) {
        let mut row = masks
            .iter()
            .filter(|m| m.0 <= band[0] && m.1 >= band[1])
            .fold(0_u128, |row, m| row | m.2);
        while row != 0 {
            let start = row.trailing_zeros() as usize;
            let length = (row >> start).trailing_ones() as usize;
            out.push(region(xs[start], band[0], xs[start + length], band[1]));
            row &= !((u128::MAX >> (128 - length)) << start);
        }
    }
    out
}

/// Overlapping window-sized rects at scattered positions.
fn window_pile(count: usize) -> Vec<PixelRegion> {
    (0..count)
        .map(|i| PixelRegion {
            x: (i * 397 % 1900) as i32,
            y: (i * 211 % 1000) as i32,
            width: 320 + (i * 53 % 320) as u32,
            height: 200 + (i * 31 % 240) as u32,
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_damage_union_variants() {
    type Union = fn(&[PixelRegion]) -> Vec<PixelRegion>;
    let variants: [(&str, Union); 11] = [
        ("current", |r| disjoint_union(r.to_vec())),
        ("no_intersect_precheck", |r| subtract_all(r, false)),
        ("recursive_carve", union_recursive),
        ("covered_skip", union_covered_skip),
        ("union_bounds_precheck", union_bounds_precheck),
        ("prefiltered_neighbours", union_prefiltered),
        ("largest_first", union_largest_first),
        ("y_bands", union_bands),
        ("x_bands", union_columns),
        ("compressed_cell_grid", union_cell_grid),
        ("u128_row_masks", union_bit_rows),
    ];
    for (shape, rects) in [
        ("trail", trail(4, 16)),
        ("trail", trail(16, 16)),
        ("trail", trail(64, 16)),
        ("pile", window_pile(4)),
        ("pile", window_pile(16)),
        ("pile", window_pile(64)),
    ] {
        let count = rects.len();
        let expected = canonical(&rects);
        for (name, union) in variants {
            let got = union(&rects);
            assert_eq!(canonical(&got), expected, "{name} {shape} {count}");
            for (i, &a) in got.iter().enumerate() {
                assert!(
                    got[i + 1..].iter().all(|&b| !a.intersects(b)),
                    "{name} {shape} {count}: overlapping pieces"
                );
            }
            harness::bench("disjoint_union", &format!("{name}_{shape}"), count, || {
                black_box(union(black_box(&rects)));
            });
        }
    }
}

type Flags = Option<(Vec<bool>, Vec<bool>)>;
type Lcs = fn(&[PaintCommand], &[PaintCommand]) -> Flags;

/// Production's `TILE_DIFF_MAX_EDITS`, private to its module.
const MAX_EDITS: usize = 1024;

trait Trace {
    fn put(&mut self, x: usize);
    fn at(&self, index: usize) -> usize;
}

impl Trace for Vec<usize> {
    fn put(&mut self, x: usize) {
        self.push(x);
    }
    fn at(&self, index: usize) -> usize {
        self[index]
    }
}

impl Trace for Vec<u32> {
    fn put(&mut self, x: usize) {
        self.push(x as u32);
    }
    fn at(&self, index: usize) -> usize {
        self[index] as usize
    }
}

impl Trace for Vec<u16> {
    fn put(&mut self, x: usize) {
        self.push(x as u16);
    }
    fn at(&self, index: usize) -> usize {
        usize::from(self[index])
    }
}

impl Trace for std::collections::VecDeque<usize> {
    fn put(&mut self, x: usize) {
        self.push_back(x);
    }
    fn at(&self, index: usize) -> usize {
        self[index]
    }
}

/// One allocation per edit distance.
impl Trace for Vec<Vec<usize>> {
    fn put(&mut self, x: usize) {
        let full = self.last().is_none_or(|row| row.len() == self.len());
        if full {
            self.push(Vec::with_capacity(self.len() + 1));
        }
        if let Some(row) = self.last_mut() {
            row.push(x);
        }
    }
    fn at(&self, index: usize) -> usize {
        let d = ((8 * index + 1).isqrt() - 1) / 2;
        self[d][index - d * (d + 1) / 2]
    }
}

/// Production's trim and Myers walk; `snake` returns the matched run starting at `(x, y)`.
fn myers<T: Trace>(
    old: &[PaintCommand],
    new: &[PaintCommand],
    mut trace: T,
    mut snake: impl FnMut(&[PaintCommand], &[PaintCommand], usize, usize) -> usize,
) -> Flags {
    let pre = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suf = old[pre..]
        .iter()
        .rev()
        .zip(new[pre..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_end, new_end) = (old.len() - suf, new.len() - suf);
    let (a, b) = (&old[pre..old_end], &new[pre..new_end]);
    let (rows, cols) = (a.len(), b.len());
    if rows.abs_diff(cols) > MAX_EDITS {
        return None;
    }
    let row_start = |d: usize| d * (d + 1) / 2;
    let step = |trace: &T, d: usize, i: usize| {
        if d == 0 {
            return (true, 0);
        }
        let prev = row_start(d - 1);
        if i == 0 || (i != d && trace.at(prev + i - 1) < trace.at(prev + i)) {
            (true, trace.at(prev + i))
        } else {
            (false, trace.at(prev + i - 1) + 1)
        }
    };
    let (mut edits, mut diagonal) = 'search: {
        for d in 0..=(rows + cols).min(MAX_EDITS) {
            for i in 0..=d {
                let (_, mut x) = step(&trace, d, i);
                let y = x + d - 2 * i;
                if x < rows && y < cols {
                    x += snake(a, b, x, y);
                }
                trace.put(x);
                if x >= rows && x + d - 2 * i >= cols {
                    break 'search (d, i);
                }
            }
        }
        return None;
    };
    let mut old_changed = vec![true; old.len()];
    let mut new_changed = vec![true; new.len()];
    old_changed[..pre].fill(false);
    new_changed[..pre].fill(false);
    old_changed[old_end..].fill(false);
    new_changed[new_end..].fill(false);
    loop {
        let (inserted, start) = step(&trace, edits, diagonal);
        for x in start..trace.at(row_start(edits) + diagonal) {
            old_changed[pre + x] = false;
            new_changed[pre + x + edits - 2 * diagonal] = false;
        }
        if edits == 0 {
            break;
        }
        edits -= 1;
        if !inserted {
            diagonal -= 1;
        }
    }
    Some((old_changed, new_changed))
}

fn snake_loop(a: &[PaintCommand], b: &[PaintCommand], mut x: usize, mut y: usize) -> usize {
    let from = x;
    while x < a.len() && y < b.len() && a[x] == b[y] {
        x += 1;
        y += 1;
    }
    x - from
}

fn snake_zip(a: &[PaintCommand], b: &[PaintCommand], x: usize, y: usize) -> usize {
    a[x..]
        .iter()
        .zip(&b[y..])
        .take_while(|(p, q)| p == q)
        .count()
}

/// Compares whole blocks of four before finishing one by one.
fn snake_chunked(a: &[PaintCommand], b: &[PaintCommand], x: usize, y: usize) -> usize {
    let blocks = a[x..]
        .chunks_exact(4)
        .zip(b[y..].chunks_exact(4))
        .take_while(|(p, q)| p == q)
        .count();
    blocks * 4 + snake_zip(a, b, x + blocks * 4, y + blocks * 4)
}

fn intern<'a>(unique: &mut Vec<&'a PaintCommand>, command: &'a PaintCommand) -> usize {
    unique
        .iter()
        .position(|&known| known == command)
        .unwrap_or_else(|| {
            unique.push(command);
            unique.len() - 1
        })
}

fn lcs_interned(old: &[PaintCommand], new: &[PaintCommand]) -> Flags {
    let mut unique = Vec::new();
    let pre = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let old_ids: Vec<usize> = old[pre..].iter().map(|c| intern(&mut unique, c)).collect();
    let new_ids: Vec<usize> = new[pre..].iter().map(|c| intern(&mut unique, c)).collect();
    myers(old, new, Vec::<usize>::new(), |a, b, x, y| {
        old_ids[x..a.len()]
            .iter()
            .zip(&new_ids[y..b.len()])
            .take_while(|(p, q)| p == q)
            .count()
    })
}

fn lcs_memo_eq(old: &[PaintCommand], new: &[PaintCommand]) -> Flags {
    let mut memo = std::collections::HashMap::new();
    myers(old, new, Vec::<usize>::new(), move |a, b, mut x, mut y| {
        let from = x;
        while x < a.len() && y < b.len() && *memo.entry((x, y)).or_insert_with(|| a[x] == b[y]) {
            x += 1;
            y += 1;
        }
        x - from
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_command_lcs() {
    let variants: [(&str, Lcs); 11] = [
        ("flat_usize", |o, n| {
            myers(o, n, Vec::<usize>::new(), snake_loop)
        }),
        ("flat_u32", |o, n| {
            myers(o, n, Vec::<u32>::new(), snake_loop)
        }),
        ("flat_u16", |o, n| {
            myers(o, n, Vec::<u16>::new(), snake_loop)
        }),
        ("deque_trace", |o, n| {
            myers(o, n, std::collections::VecDeque::<usize>::new(), snake_loop)
        }),
        ("nested_rows", |o, n| {
            myers(o, n, Vec::<Vec<usize>>::new(), snake_loop)
        }),
        ("presized_trace", |o, n| {
            myers(o, n, Vec::<usize>::with_capacity(4096), snake_loop)
        }),
        ("zip_snake", |o, n| {
            myers(o, n, Vec::<usize>::new(), snake_zip)
        }),
        ("chunked_snake", |o, n| {
            myers(o, n, Vec::<usize>::new(), snake_chunked)
        }),
        ("discriminant_first", |o, n| {
            myers(o, n, Vec::<usize>::new(), |a, b, x, y| {
                a[x..]
                    .iter()
                    .zip(&b[y..])
                    .take_while(|(p, q)| {
                        std::mem::discriminant(*p) == std::mem::discriminant(*q) && p == q
                    })
                    .count()
            })
        }),
        ("interned_ids", lcs_interned),
        ("memo_equality", lcs_memo_eq),
    ];
    for (count, changes) in CASES {
        let old = scene(count);
        let mut new = recoloured(count, changes);
        // One insertion shifts every later command, which defeats index pairing.
        new.insert(1, fill(5, 90));
        let variant = |name: &str| format!("{name}_changes{changes}");
        let expected = unmatched_command_flags(&old, &new);
        harness::bench("command_lcs", &variant("current"), count, || {
            black_box(unmatched_command_flags(black_box(&old), black_box(&new)));
        });
        for (name, lcs) in variants {
            assert_eq!(lcs(&old, &new), expected, "{name} {count} {changes}");
            harness::bench("command_lcs", &variant(name), count, || {
                black_box(lcs(black_box(&old), black_box(&new)));
            });
        }
    }
}

type Diff = fn(&[PaintCommand], &[PaintCommand]) -> Option<Vec<PixelRegion>>;

fn changed_pairs<'a>(
    old: &'a [PaintCommand],
    new: &'a [PaintCommand],
) -> impl Iterator<Item = &'a PaintCommand> {
    old.iter()
        .zip(new)
        .filter(|(before, after)| before != after)
        .flat_map(|(before, after)| [before, after])
}

fn changed_bounds(command: &PaintCommand) -> Option<PixelRegion> {
    if matches!(
        command,
        PaintCommand::PushClip { .. } | PaintCommand::PopClip
    ) {
        return None;
    }
    command_bounds_at(command, VIEWPORT, 1.0)
}

fn push_unique(regions: &mut Vec<PixelRegion>, bounds: PixelRegion) {
    if !regions.contains(&bounds) {
        regions.push(bounds);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_command_diff() {
    let variants: [(&str, Diff); 9] = [
        ("regions_hashed", regions_hashed),
        ("iterator_try_fold", |o, n| {
            changed_pairs(o, n)
                .try_fold(Vec::new(), |mut regions, command| {
                    push_unique(&mut regions, changed_bounds(command)?);
                    Some(regions)
                })
                .map(disjoint_union)
        }),
        ("no_dedup", |o, n| {
            changed_pairs(o, n)
                .map(changed_bounds)
                .collect::<Option<Vec<_>>>()
                .map(disjoint_union)
        }),
        ("collect_then_dedup", |o, n| {
            let all: Vec<_> = changed_pairs(o, n)
                .map(changed_bounds)
                .collect::<Option<_>>()?;
            let mut regions = Vec::new();
            for bounds in all {
                push_unique(&mut regions, bounds);
            }
            Some(disjoint_union(regions))
        }),
        ("reverse_contains", |o, n| {
            let mut regions: Vec<PixelRegion> = Vec::new();
            for command in changed_pairs(o, n) {
                let bounds = changed_bounds(command)?;
                if !regions.iter().rev().any(|&known| known == bounds) {
                    regions.push(bounds);
                }
            }
            Some(disjoint_union(regions))
        }),
        ("btreeset_seen", |o, n| {
            let mut seen = std::collections::BTreeSet::new();
            let mut regions = Vec::new();
            for command in changed_pairs(o, n) {
                let b = changed_bounds(command)?;
                if seen.insert((b.x, b.y, b.width, b.height)) {
                    regions.push(b);
                }
            }
            Some(disjoint_union(regions))
        }),
        ("indexed_loop", |o, n| {
            let mut regions = Vec::new();
            for i in 0..o.len().min(n.len()) {
                if o[i] != n[i] {
                    push_unique(&mut regions, changed_bounds(&o[i])?);
                    push_unique(&mut regions, changed_bounds(&n[i])?);
                }
            }
            Some(disjoint_union(regions))
        }),
        ("skip_equal_blocks", |o, n| {
            let mut regions = Vec::new();
            for (a, b) in o.chunks(16).zip(n.chunks(16)) {
                if a == b {
                    continue;
                }
                for command in changed_pairs(a, b) {
                    push_unique(&mut regions, changed_bounds(command)?);
                }
            }
            Some(disjoint_union(regions))
        }),
        ("index_list_first", |o, n| {
            let changed: Vec<usize> = (0..o.len().min(n.len()))
                .filter(|&i| o[i] != n[i])
                .collect();
            let mut regions = Vec::with_capacity(changed.len() * 2);
            for i in changed {
                push_unique(&mut regions, changed_bounds(&o[i])?);
                push_unique(&mut regions, changed_bounds(&n[i])?);
            }
            Some(disjoint_union(regions))
        }),
    ];
    for (count, changes) in [(200, 1), (200, 32), (2000, 32), (2000, 1000)] {
        let old = scene(count);
        let new = recoloured(count, changes);
        let variant = |name: &str| format!("{name}_changes{changes}");
        let expected = diff_command_regions_at(&old, &new, VIEWPORT, 1.0);
        harness::bench("command_diff", &variant("current_union"), count, || {
            black_box(diff_commands_at(
                black_box(&old),
                black_box(&new),
                VIEWPORT,
                1.0,
            ));
        });
        harness::bench("command_diff", &variant("current"), count, || {
            black_box(diff_command_regions_at(
                black_box(&old),
                black_box(&new),
                VIEWPORT,
                1.0,
            ));
        });
        for (name, diff) in variants {
            assert_eq!(diff(&old, &new), expected, "{name} {count} {changes}");
            harness::bench("command_diff", &variant(name), count, || {
                black_box(diff(black_box(&old), black_box(&new)));
            });
        }
    }
}

/// The rect-only pixel XOR over `region`, into a fresh vector.
fn xor_fresh(
    old: &[PaintCommand],
    new: &[PaintCommand],
    region: PixelRegion,
) -> Option<Vec<PixelRegion>> {
    let mut out = Vec::new();
    stroke_coverage_xor_into(old, new, 1.0, region, VIEWPORT, &mut out)?;
    Some(out)
}

/// The part of `region` under any changed command; pixels outside it cannot differ.
fn changed_area(old: &[PaintCommand], new: &[PaintCommand], region: PixelRegion) -> PixelRegion {
    let union = changed_pairs(old, new)
        .filter_map(|command| command_bounds_at(command, VIEWPORT, 1.0))
        .fold(None, |union, bounds| Some(merge_region(union, bounds)));
    let Some(u) = union else {
        return region;
    };
    let (x0, y0) = (u.x.max(region.x), u.y.max(region.y));
    let x1 = (u.x + u.width as i32).min(region.x + region.width as i32);
    let y1 = (u.y + u.height as i32).min(region.y + region.height as i32);
    PixelRegion {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0) as u32,
        height: (y1 - y0).max(0) as u32,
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
        let mut expected = Vec::new();
        assert!(
            region_strips_into(&old, &new, 1.0, region, VIEWPORT, &mut expected).is_some(),
            "no strips"
        );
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
        let mut scratch = Vec::new();
        let mut kept = Vec::new();
        let mut memo: Option<(Vec<PaintCommand>, Vec<PaintCommand>, Vec<PixelRegion>)> = None;
        let mut run = |name: &str, variant: &mut dyn FnMut() -> Vec<PixelRegion>| {
            assert_eq!(variant(), expected, "{name} {width}x{height}");
            harness::bench("coverage_xor", name, scale, || {
                black_box(variant());
            });
        };
        run("xor_fresh_vec", &mut || {
            xor_fresh(black_box(&old), black_box(&new), region).unwrap_or_default()
        });
        run("xor_presized_vec", &mut || {
            let mut out = Vec::with_capacity(4096);
            let _ = stroke_coverage_xor_into(&old, &new, 1.0, region, VIEWPORT, &mut out);
            out
        });
        run("reused_scratch_then_clone", &mut || {
            let _ = stroke_coverage_xor_into(&old, &new, 1.0, region, VIEWPORT, &mut scratch);
            scratch.clone()
        });
        run("reused_scratch_then_extend", &mut || {
            let _ = region_strips_into(&old, &new, 1.0, region, VIEWPORT, &mut kept);
            let mut out = Vec::new();
            out.extend_from_slice(&kept);
            out
        });
        run("equal_lists_early_out", &mut || {
            if black_box(&old) == black_box(&new) {
                return Vec::new();
            }
            xor_fresh(&old, &new, region).unwrap_or_default()
        });
        run("memo_last_frame", &mut || {
            if let Some((o, n, strips)) = &memo
                && *o == old
                && *n == new
            {
                return strips.clone();
            }
            let strips = xor_fresh(&old, &new, region).unwrap_or_default();
            memo = Some((old.clone(), new.clone(), strips.clone()));
            strips
        });
        run("changed_bounds_region", &mut || {
            let area = changed_area(&old, &new, region);
            xor_fresh(&old, &new, area).unwrap_or_default()
        });
        run("viewport_clamped_region", &mut || {
            let clamped = PixelRegion {
                width: region.width.min(VIEWPORT.0),
                height: region.height.min(VIEWPORT.1),
                ..region
            };
            xor_fresh(&old, &new, clamped).unwrap_or_default()
        });
        run("bounds_strips_precheck", &mut || {
            if command_bounds_strips_at(&old, &new, 1.0, VIEWPORT)
                .is_some_and(|rects| rects.is_empty())
            {
                return Vec::new();
            }
            xor_fresh(&old, &new, region).unwrap_or_default()
        });
    }
}
