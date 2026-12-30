//! Benchmarks for window open, snap, overview and work-area policy (`scripts/bench-areas`).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::hint::black_box;

use flamewm_api::{Rect, Size};

use crate::SnapTarget;
use crate::dock_reserve::{ReserveEdge, cut_dock, reserve_edge};
use crate::geometry_memory::GeometryMemory;
use crate::keyboard_tile::Direction;
use crate::overview_layout::{CELL_GAP, SCREEN_MARGIN, grid_layout, neighbor};
use crate::tiling::{nearest_snap_target, workspace_tiles};
use crate::window_rules::{WindowRule, match_rule, pattern_matches};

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

type Variants<'a, R> = Vec<(&'a str, Box<dyn FnMut() -> R + 'a>)>;

/// Asserts that every variant answers like the first one, then times each.
fn race<R: PartialEq + Debug>(area: &str, scale: usize, mut variants: Variants<'_, R>) {
    let want = (variants[0].1)();
    for (name, run) in &mut variants {
        assert_eq!(run(), want, "{area}/{name}");
        harness::bench(area, name, scale, || {
            black_box(run());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_window_rules() {
    for n in [8, 1000] {
        let rules: Vec<WindowRule> = (0..n)
            .map(|i| WindowRule::new(format!("org.example.app{i}")))
            .collect();
        let rules = &rules;
        let exact: HashMap<&str, &WindowRule> =
            rules.iter().map(|r| (r.app_id.as_str(), r)).collect();
        let exact = &exact;
        let tree: BTreeMap<&str, &WindowRule> =
            rules.iter().map(|r| (r.app_id.as_str(), r)).collect();
        let tree = &tree;
        let mut sorted: Vec<&WindowRule> = rules.iter().collect();
        sorted.sort_by(|a, b| a.app_id.cmp(&b.app_id));
        let sorted = &sorted;
        let last = format!("org.example.app{}", n - 1);
        for (area, app) in [
            ("rules_miss", "org.other.app"),
            ("rules_last", last.as_str()),
        ] {
            let variants: Variants<'_, Option<&WindowRule>> = vec![
                (
                    "current_linear",
                    Box::new(move || match_rule(black_box(rules), black_box(app))),
                ),
                // Exact patterns only: a wildcard rule set would still need the ordered scan.
                (
                    "exact_hashmap",
                    Box::new(move || exact.get(black_box(app)).copied()),
                ),
                (
                    "exact_btree",
                    Box::new(move || tree.get(black_box(app)).copied()),
                ),
                (
                    "sorted_binary_search",
                    Box::new(move || {
                        sorted
                            .binary_search_by(|r| r.app_id.as_str().cmp(black_box(app)))
                            .ok()
                            .map(|at| sorted[at])
                    }),
                ),
                (
                    "exact_compare_scan",
                    Box::new(move || rules.iter().find(|r| r.app_id == black_box(app))),
                ),
                (
                    "position_then_index",
                    Box::new(move || {
                        rules
                            .iter()
                            .position(|r| pattern_matches(&r.app_id, black_box(app)))
                            .map(|at| &rules[at])
                    }),
                ),
                (
                    "for_loop",
                    Box::new(move || {
                        for rule in rules {
                            if pattern_matches(&rule.app_id, black_box(app)) {
                                return Some(rule);
                            }
                        }
                        None
                    }),
                ),
                (
                    "filter_next",
                    Box::new(move || {
                        rules
                            .iter()
                            .filter(|r| pattern_matches(&r.app_id, black_box(app)))
                            .next()
                    }),
                ),
                (
                    "reverse_fold_keeps_first",
                    Box::new(move || {
                        rules.iter().rev().fold(None, |best, r| {
                            if pattern_matches(&r.app_id, black_box(app)) {
                                Some(r)
                            } else {
                                best
                            }
                        })
                    }),
                ),
                (
                    "chunks8",
                    Box::new(move || {
                        rules.chunks(8).find_map(|chunk| {
                            chunk
                                .iter()
                                .find(|r| pattern_matches(&r.app_id, black_box(app)))
                        })
                    }),
                ),
            ];
            race(area, n, variants);
        }
    }
}

fn parse_numbers_array(value: &str) -> Option<Rect> {
    let mut parts = value.split_whitespace();
    let mut out = [0_i32; 4];
    for slot in &mut out {
        *slot = parts.next()?.parse().ok()?;
    }
    parts
        .next()
        .is_none()
        .then(|| Rect::new(out[0], out[1], out[2], out[3]))
}

fn parse_numbers_vec(value: &str) -> Option<Rect> {
    let numbers: Option<Vec<i32>> = value
        .split_ascii_whitespace()
        .map(|part| part.parse().ok())
        .collect();
    match numbers?.as_slice() {
        &[x, y, w, h] => Some(Rect::new(x, y, w, h)),
        _ => None,
    }
}

fn parse_line(line: &str) -> Option<(&str, Rect)> {
    if line.trim().is_empty() || line.starts_with('#') {
        return None;
    }
    let (id, value) = line.split_once('=')?;
    Some((
        id.strip_suffix(' ').unwrap_or(id),
        parse_numbers_array(value)?,
    ))
}

fn remember_all<'a>(rows: impl Iterator<Item = (&'a str, Rect)>) -> GeometryMemory {
    let mut memory = GeometryMemory::default();
    for (id, rect) in rows {
        memory.remember(id, rect);
    }
    memory
}

fn parse_variants(text: &str) -> Variants<'_, GeometryMemory> {
    vec![
        (
            "current",
            Box::new(move || GeometryMemory::parse(black_box(text))),
        ),
        (
            "array_numbers",
            Box::new(move || remember_all(black_box(text).lines().filter_map(parse_line))),
        ),
        (
            "split_terminator",
            Box::new(move || {
                remember_all(
                    black_box(text)
                        .split_terminator('\n')
                        .map(|l| l.strip_suffix('\r').unwrap_or(l))
                        .filter_map(parse_line),
                )
            }),
        ),
        (
            "collect_rows_first",
            Box::new(move || {
                let rows: Vec<(&str, Rect)> =
                    black_box(text).lines().filter_map(parse_line).collect();
                remember_all(rows.into_iter())
            }),
        ),
        (
            "fold_remember",
            Box::new(move || {
                black_box(text).lines().filter_map(parse_line).fold(
                    GeometryMemory::default(),
                    |mut memory, (id, rect)| {
                        memory.remember(id, rect);
                        memory
                    },
                )
            }),
        ),
        (
            "ascii_whitespace_vec",
            Box::new(move || {
                remember_all(black_box(text).lines().filter_map(|line| {
                    if line.starts_with('#') {
                        return None;
                    }
                    let (id, value) = line.split_once('=')?;
                    Some((
                        id.strip_suffix(' ').unwrap_or(id),
                        parse_numbers_vec(value)?,
                    ))
                }))
            }),
        ),
        (
            "byte_position_separator",
            Box::new(move || {
                remember_all(black_box(text).lines().filter_map(|line| {
                    if line.starts_with('#') {
                        return None;
                    }
                    let at = line.bytes().position(|b| b == b'=')?;
                    let id = &line[..at];
                    Some((
                        id.strip_suffix(' ').unwrap_or(id),
                        parse_numbers_array(&line[at + 1..])?,
                    ))
                }))
            }),
        ),
        (
            "match_indices_lines",
            Box::new(move || {
                let text = black_box(text);
                let mut start = 0;
                let mut memory = GeometryMemory::default();
                for (end, _) in text.match_indices('\n') {
                    if let Some((id, rect)) = parse_line(&text[start..end]) {
                        memory.remember(id, rect);
                    }
                    start = end + 1;
                }
                if let Some((id, rect)) = parse_line(&text[start..]) {
                    memory.remember(id, rect);
                }
                memory
            }),
        ),
        (
            "splitn_separator",
            Box::new(move || {
                remember_all(black_box(text).lines().filter_map(|line| {
                    if line.starts_with('#') {
                        return None;
                    }
                    let mut halves = line.splitn(2, '=');
                    let id = halves.next()?;
                    let value = halves.next()?;
                    Some((
                        id.strip_suffix(' ').unwrap_or(id),
                        parse_numbers_array(value)?,
                    ))
                }))
            }),
        ),
        (
            "char_split_numbers",
            Box::new(move || {
                remember_all(black_box(text).lines().filter_map(|line| {
                    if line.starts_with('#') {
                        return None;
                    }
                    let (id, value) = line.split_once('=')?;
                    let mut n = value
                        .split(|c: char| c.is_whitespace())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.parse::<i32>().ok());
                    let rect = Rect::new(n.next()??, n.next()??, n.next()??, n.next()??);
                    n.next()
                        .is_none()
                        .then(|| (id.strip_suffix(' ').unwrap_or(id), rect))
                }))
            }),
        ),
    ]
}

#[test]
#[ignore = "benchmark"]
fn bench_geometry_memory() {
    for n in [16, 256] {
        let mut memory = GeometryMemory::default();
        let mut rows: Vec<(String, Rect)> = Vec::new();
        for i in 0..n {
            let id = format!("org.example.app{i}");
            memory.remember(&id, Rect::new(1, 2, 300, 200));
            rows.push((id, Rect::new(1, 2, 300, 200)));
        }
        let text = memory.serialize();
        let memory = &memory;
        let rows = &rows;
        let map: HashMap<&str, Rect> = rows.iter().map(|(id, r)| (id.as_str(), *r)).collect();
        let tree: BTreeMap<&str, Rect> = rows.iter().map(|(id, r)| (id.as_str(), *r)).collect();
        let (map, tree) = (&map, &tree);
        let mut sorted: Vec<(&str, Rect)> = rows.iter().map(|(id, r)| (id.as_str(), *r)).collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        let sorted = &sorted;
        let ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
        let rects: Vec<Rect> = rows.iter().map(|(_, r)| *r).collect();
        let (ids, rects) = (&ids, &rects);
        let app = format!("org.example.app{}", n - 1);
        let app = app.as_str();
        let recall: Variants<'_, Option<Rect>> = vec![
            (
                "current_linear",
                Box::new(move || memory.recall(black_box(app))),
            ),
            (
                "hashmap",
                Box::new(move || map.get(black_box(app)).copied()),
            ),
            ("btree", Box::new(move || tree.get(black_box(app)).copied())),
            (
                "sorted_binary_search",
                Box::new(move || {
                    sorted
                        .binary_search_by(|e| e.0.cmp(black_box(app)))
                        .ok()
                        .map(|at| sorted[at].1)
                }),
            ),
            (
                "newest_first",
                Box::new(move || {
                    rows.iter()
                        .rev()
                        .find(|(id, _)| id == black_box(app))
                        .map(|(_, r)| *r)
                }),
            ),
            (
                "soa_position",
                Box::new(move || {
                    ids.iter()
                        .position(|id| *id == black_box(app))
                        .map(|at| rects[at])
                }),
            ),
            (
                "soa_zip",
                Box::new(move || {
                    ids.iter()
                        .zip(rects)
                        .find_map(|(id, r)| (*id == black_box(app)).then_some(*r))
                }),
            ),
            (
                "length_prefilter",
                Box::new(move || {
                    let app = black_box(app);
                    rows.iter()
                        .find(|(id, _)| id.len() == app.len() && id == app)
                        .map(|(_, r)| *r)
                }),
            ),
            (
                "suffix_first_compare",
                Box::new(move || {
                    let app = black_box(app).as_bytes();
                    rows.iter()
                        .find(|(id, _)| id.as_bytes().last() == app.last() && id.as_bytes() == app)
                        .map(|(_, r)| *r)
                }),
            ),
            (
                "for_loop",
                Box::new(move || {
                    for (id, rect) in rows {
                        if id == black_box(app) {
                            return Some(*rect);
                        }
                    }
                    None
                }),
            ),
        ];
        race("geometry_recall", n, recall);
        race("geometry_parse", n, parse_variants(&text));
    }
}

fn overlap(a: Rect, b: Rect) -> i64 {
    let w = a.right().min(b.right()) - a.x.max(b.x);
    let h = a.bottom().min(b.bottom()) - a.y.max(b.y);
    i64::from(w.max(0)) * i64::from(h.max(0))
}

fn area_of(r: Rect) -> i64 {
    i64::from(r.width.max(0)) * i64::from(r.height.max(0))
}

/// `(overlap, union)` of `tile` against one snap rect.
fn iou(tile: Rect, canonical: Rect) -> (i64, i64) {
    let shared = overlap(tile, canonical);
    (shared, area_of(tile) + area_of(canonical) - shared)
}

fn ratio(tile: Rect, canonical: Rect) -> f64 {
    let (shared, union) = iou(tile, canonical);
    shared as f64 / union as f64
}

const TARGETS: [SnapTarget; 8] = [
    SnapTarget::LeftHalf,
    SnapTarget::RightHalf,
    SnapTarget::TopHalf,
    SnapTarget::BottomHalf,
    SnapTarget::TopLeftQuarter,
    SnapTarget::TopRightQuarter,
    SnapTarget::BottomLeftQuarter,
    SnapTarget::BottomRightQuarter,
];

fn canonical_of(target: SnapTarget) -> Rect {
    crate::snap_geometry(target, WORK, Size::new(WORK.width, WORK.height))
}

/// Keeps the earliest of the best-scoring entries.
fn first_best(scored: impl Iterator<Item = (SnapTarget, f64)>) -> SnapTarget {
    let mut best = (SnapTarget::LeftHalf, -1.0_f64);
    for (target, score) in scored {
        if score > best.1 {
            best = (target, score);
        }
    }
    best.0
}

fn snap_all<'a>(
    tiles: &'a [Rect],
    mut one: impl FnMut(Rect) -> SnapTarget + 'a,
) -> Box<dyn FnMut() -> Vec<SnapTarget> + 'a> {
    Box::new(move || black_box(tiles).iter().map(|&t| one(t)).collect())
}

fn snap_variants(tiles: &[Rect]) -> Variants<'_, Vec<SnapTarget>> {
    let rects = TARGETS.map(canonical_of);
    let pairs = TARGETS.map(|t| (t, canonical_of(t)));
    let areas = rects.map(area_of);
    vec![
        ("current", snap_all(tiles, |t| nearest_snap_target(t, WORK))),
        (
            "precomputed_pairs",
            snap_all(tiles, move |t| {
                first_best(pairs.iter().map(|&(s, c)| (s, ratio(t, c))))
            }),
        ),
        (
            "recomputed_iter",
            snap_all(tiles, |t| {
                first_best(TARGETS.iter().map(|&s| (s, ratio(t, canonical_of(s)))))
            }),
        ),
        (
            "max_by_reversed",
            snap_all(tiles, move |t| {
                pairs
                    .iter()
                    .rev()
                    .max_by(|a, b| ratio(t, a.1).total_cmp(&ratio(t, b.1)))
                    .map_or(SnapTarget::LeftHalf, |p| p.0)
            }),
        ),
        (
            "min_by_negated",
            snap_all(tiles, move |t| {
                pairs
                    .iter()
                    .min_by(|a, b| ratio(t, b.1).total_cmp(&ratio(t, a.1)))
                    .map_or(SnapTarget::LeftHalf, |p| p.0)
            }),
        ),
        (
            "integer_cross_multiply",
            snap_all(tiles, move |t| {
                let mut best = (SnapTarget::LeftHalf, -1_i64, 1_i64);
                for &(s, c) in &pairs {
                    let (shared, union) = iou(t, c);
                    if union > 0
                        && i128::from(shared) * i128::from(best.2)
                            > i128::from(best.1) * i128::from(union)
                    {
                        best = (s, shared, union);
                    }
                }
                best.0
            }),
        ),
        (
            "exact_match_shortcut",
            snap_all(tiles, move |t| {
                pairs.iter().find(|p| p.1 == t).map_or_else(
                    || first_best(pairs.iter().map(|&(s, c)| (s, ratio(t, c)))),
                    |p| p.0,
                )
            }),
        ),
        (
            "soa_cached_areas",
            snap_all(tiles, move |t| {
                let tile_area = area_of(t);
                first_best((0..8).map(|i| {
                    let shared = overlap(t, rects[i]);
                    let union = tile_area + areas[i] - shared;
                    (TARGETS[i], shared as f64 / union as f64)
                }))
            }),
        ),
        (
            "score_array_then_scan",
            snap_all(tiles, move |t| {
                let scores = rects.map(|c| ratio(t, c));
                first_best(TARGETS.into_iter().zip(scores))
            }),
        ),
        (
            "skip_disjoint",
            snap_all(tiles, move |t| {
                first_best(
                    pairs
                        .iter()
                        .filter(|p| overlap(t, p.1) > 0)
                        .map(|&(s, c)| (s, ratio(t, c))),
                )
            }),
        ),
    ]
}

/// One master on the left half, the other `n - 1` windows stacked on the right.
fn master_w() -> i32 {
    (WORK.width as f32 * 0.5).round() as i32
}

fn stack_row(n: usize, row: usize) -> Rect {
    let count = (n - 1) as i32;
    let row = row as i32;
    let (base, rem) = (WORK.height / count, WORK.height % count);
    Rect::new(
        WORK.x + master_w(),
        WORK.y + row * base + row.min(rem),
        WORK.width - master_w(),
        base + i32::from(row < rem),
    )
}

fn master_rect() -> Rect {
    Rect::new(WORK.x, WORK.y, master_w(), WORK.height)
}

fn tile_at(n: usize, i: usize) -> Rect {
    if i == 0 {
        master_rect()
    } else {
        stack_row(n, i - 1)
    }
}

/// All of the below assume `n >= 2`.
fn tile_variants<'a>(n: usize) -> Variants<'a, Vec<Rect>> {
    vec![
        (
            "current",
            Box::new(move || workspace_tiles(black_box(WORK), black_box(n))),
        ),
        (
            "index_map",
            Box::new(move || {
                let n = black_box(n);
                (0..n).map(|i| tile_at(n, i)).collect()
            }),
        ),
        (
            "chain_once",
            Box::new(move || {
                let n = black_box(n);
                std::iter::once(master_rect())
                    .chain((0..n - 1).map(|row| stack_row(n, row)))
                    .collect()
            }),
        ),
        (
            "with_capacity_push",
            Box::new(move || {
                let n = black_box(n);
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    out.push(tile_at(n, i));
                }
                out
            }),
        ),
        (
            "running_y",
            Box::new(move || {
                let n = black_box(n);
                let count = (n - 1) as i32;
                let (base, rem) = (WORK.height / count, WORK.height % count);
                let mut out = Vec::with_capacity(n);
                out.push(master_rect());
                let mut y = WORK.y;
                for i in 0..count {
                    let height = base + i32::from(i < rem);
                    out.push(Rect::new(
                        WORK.x + master_w(),
                        y,
                        WORK.width - master_w(),
                        height,
                    ));
                    y += height;
                }
                out
            }),
        ),
        (
            "successors_rows",
            Box::new(move || {
                let n = black_box(n);
                let rows =
                    std::iter::successors(Some(0), move |&row| (row + 2 < n).then_some(row + 1));
                std::iter::once(master_rect())
                    .chain(rows.map(|row| stack_row(n, row)))
                    .collect()
            }),
        ),
        (
            "fill_then_overwrite",
            Box::new(move || {
                let n = black_box(n);
                let mut out = vec![master_rect(); n];
                for (row, slot) in out.iter_mut().skip(1).enumerate() {
                    *slot = stack_row(n, row);
                }
                out
            }),
        ),
        (
            "reverse_build",
            Box::new(move || {
                let n = black_box(n);
                let mut out: Vec<Rect> = (0..n).rev().map(|i| tile_at(n, i)).collect();
                out.reverse();
                out
            }),
        ),
        (
            "extend_array_head",
            Box::new(move || {
                let n = black_box(n);
                let mut out = Vec::from([master_rect()]);
                out.extend((1..n).map(|i| tile_at(n, i)));
                out
            }),
        ),
        (
            "edge_differences",
            Box::new(move || {
                let n = black_box(n);
                let count = (n - 1) as i32;
                let (base, rem) = (WORK.height / count, WORK.height % count);
                let edges: Vec<i32> = (0..=count)
                    .map(|i| WORK.y + i * base + i.min(rem))
                    .collect();
                let mut out = Vec::with_capacity(n);
                out.push(master_rect());
                out.extend(edges.windows(2).map(|e| {
                    Rect::new(
                        WORK.x + master_w(),
                        e[0],
                        WORK.width - master_w(),
                        e[1] - e[0],
                    )
                }));
                out
            }),
        ),
    ]
}

type Dock = Option<(ReserveEdge, i32)>;

fn cut_variant<'a>(mut run: impl FnMut(Rect, Dock) -> Rect + 'a) -> Box<dyn FnMut() -> Rect + 'a> {
    let dock: Dock = Some((ReserveEdge::Bottom, 52));
    Box::new(move || run(black_box(WORK), black_box(dock)))
}

/// `[left, right, top, bottom]` the dock takes.
fn insets(dock: Dock) -> [i32; 4] {
    let mut out = [0; 4];
    if let Some((edge, extent)) = dock {
        let at = match edge {
            ReserveEdge::Left => 0,
            ReserveEdge::Right => 1,
            ReserveEdge::Top => 2,
            ReserveEdge::Bottom => 3,
        };
        out[at] = extent.max(0);
    }
    out
}

fn cut_variants<'a>() -> Variants<'a, Rect> {
    vec![
        ("current", cut_variant(cut_dock)),
        (
            "map_or",
            cut_variant(|w, d| d.map_or(w, |(e, x)| reserve_edge(w, e, x))),
        ),
        (
            "insets_array",
            cut_variant(|w, d| {
                let [l, r, t, b] = insets(d);
                Rect::new(
                    w.x + l,
                    w.y + t,
                    (w.width - l - r).max(0),
                    (w.height - t - b).max(0),
                )
            }),
        ),
        (
            "struct_update",
            cut_variant(|w, d| {
                let [l, r, t, b] = insets(d);
                Rect {
                    x: w.x.saturating_add(l),
                    y: w.y.saturating_add(t),
                    width: (w.width - l - r).max(0),
                    height: (w.height - t - b).max(0),
                }
            }),
        ),
        (
            "mutate_in_place",
            cut_variant(|mut w, d| {
                if let Some((edge, extent)) = d {
                    let extent = extent.max(0);
                    match edge {
                        ReserveEdge::Top => {
                            w.y += extent;
                            w.height = (w.height - extent).max(0);
                        }
                        ReserveEdge::Bottom => w.height = (w.height - extent).max(0),
                        ReserveEdge::Left => {
                            w.x += extent;
                            w.width = (w.width - extent).max(0);
                        }
                        ReserveEdge::Right => w.width = (w.width - extent).max(0),
                    }
                }
                w
            }),
        ),
        (
            "i64_math",
            cut_variant(|w, d| {
                let [l, r, t, b] = insets(d).map(i64::from);
                Rect::new(
                    (i64::from(w.x) + l) as i32,
                    (i64::from(w.y) + t) as i32,
                    (i64::from(w.width) - l - r).max(0) as i32,
                    (i64::from(w.height) - t - b).max(0) as i32,
                )
            }),
        ),
        (
            "edges_then_size",
            cut_variant(|w, d| {
                let [l, r, t, b] = insets(d);
                let (x0, y0) = (w.x + l, w.y + t);
                let (x1, y1) = (w.right() - r, w.bottom() - b);
                Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
            }),
        ),
        (
            "saturating_sub",
            cut_variant(|w, d| {
                let [l, r, t, b] = insets(d);
                Rect::new(
                    w.x.saturating_add(l),
                    w.y.saturating_add(t),
                    w.width.saturating_sub(l + r).max(0),
                    w.height.saturating_sub(t + b).max(0),
                )
            }),
        ),
        (
            "if_let_bottom_fast_path",
            cut_variant(|w, d| {
                if let Some((ReserveEdge::Bottom, extent)) = d {
                    Rect::new(w.x, w.y, w.width, (w.height - extent.max(0)).max(0))
                } else {
                    cut_dock(w, d)
                }
            }),
        ),
        (
            "fold_option",
            cut_variant(|w, d| d.into_iter().fold(w, |w, (e, x)| reserve_edge(w, e, x))),
        ),
    ]
}

#[test]
#[ignore = "benchmark"]
fn bench_tiling_and_snap() {
    for n in [4, 64] {
        race("workspace_tiles", n, tile_variants(n));
        let tiles = workspace_tiles(WORK, n);
        race("snap_target", n, snap_variants(&tiles));
    }
    race("work_area_cut", 1, cut_variants());
}

fn inner_of(screen: Rect) -> Rect {
    let m = if screen.width > 2 * SCREEN_MARGIN && screen.height > 2 * SCREEN_MARGIN {
        SCREEN_MARGIN
    } else {
        0
    };
    Rect::new(
        screen.x + m,
        screen.y + m,
        screen.width - 2 * m,
        screen.height - 2 * m,
    )
}

fn cell_of(inner: Rect, cols: usize, count: usize) -> Option<(i32, i32)> {
    let rows = count.div_ceil(cols) as i32;
    let cols = cols as i32;
    let w = (inner.width - CELL_GAP * (cols - 1)) / cols;
    let h = (inner.height - CELL_GAP * (rows - 1)) / rows;
    (w > 0 && h > 0).then_some((w, h))
}

fn fit(size: Size, (cw, ch): (i32, i32)) -> (i32, i32) {
    let w = f64::from(size.width.max(1));
    let h = f64::from(size.height.max(1));
    let scale = (f64::from(cw) / w).min(f64::from(ch) / h);
    (
        ((w * scale).round() as i32).clamp(1, cw),
        ((h * scale).round() as i32).clamp(1, ch),
    )
}

fn total_area(sizes: &[Size], cell: (i32, i32)) -> i64 {
    sizes
        .iter()
        .map(|&s| {
            let (w, h) = fit(s, cell);
            i64::from(w) * i64::from(h)
        })
        .sum()
}

fn place(sizes: &[Size], inner: Rect, cols: usize, index: usize) -> Rect {
    let count = sizes.len();
    let rows = count.div_ceil(cols);
    let (cw, ch) = cell_of(inner, cols, count).unwrap_or((1, 1));
    let (row, col) = (index / cols, index % cols);
    let in_row = cols.min(count - row * cols) as i32;
    let used_h = rows as i32 * ch + (rows as i32 - 1) * CELL_GAP;
    let top = inner.y + (inner.height - used_h) / 2;
    let left = inner.x + (inner.width - (in_row * cw + (in_row - 1) * CELL_GAP)) / 2;
    let (w, h) = fit(sizes[index], (cw, ch));
    Rect::new(
        left + col as i32 * (cw + CELL_GAP) + (cw - w) / 2,
        top + row as i32 * (ch + CELL_GAP) + (ch - h) / 2,
        w,
        h,
    )
}

/// Column count with the largest total thumbnail area, fewest columns on a tie.
fn scan_cols(sizes: &[Size], inner: Rect, cols: impl Iterator<Item = usize>) -> Option<usize> {
    let mut best: Option<(i64, usize)> = None;
    for c in cols {
        if let Some(cell) = cell_of(inner, c, sizes.len()) {
            let area = total_area(sizes, cell);
            if best.is_none_or(|(a, at)| area > a || (area == a && c < at)) {
                best = Some((area, c));
            }
        }
    }
    best.map(|b| b.1)
}

fn layout_with<'a>(
    sizes: &'a [Size],
    mut pick: impl FnMut(&[Size], Rect) -> Option<usize> + 'a,
) -> Box<dyn FnMut() -> Vec<Rect> + 'a> {
    Box::new(move || {
        let sizes = black_box(sizes);
        let inner = inner_of(black_box(WORK));
        match pick(sizes, inner) {
            Some(cols) => (0..sizes.len())
                .map(|i| place(sizes, inner, cols, i))
                .collect(),
            None => Vec::new(),
        }
    })
}

fn layout_variants(sizes: &[Size]) -> Variants<'_, Vec<Rect>> {
    vec![
        (
            "current",
            Box::new(move || grid_layout(black_box(sizes), black_box(WORK))),
        ),
        (
            "ascending_scan",
            layout_with(sizes, |s, i| scan_cols(s, i, 1..=s.len())),
        ),
        (
            "descending_scan",
            layout_with(sizes, |s, i| scan_cols(s, i, (1..=s.len()).rev())),
        ),
        (
            "max_by_key_reversed",
            layout_with(sizes, |s, i| {
                (1..=s.len())
                    .rev()
                    .filter_map(|c| cell_of(i, c, s.len()).map(|cell| (total_area(s, cell), c)))
                    .max_by_key(|p| p.0)
                    .map(|p| p.1)
            }),
        ),
        (
            "min_by_reverse_key",
            layout_with(sizes, |s, i| {
                (1..=s.len())
                    .filter_map(|c| cell_of(i, c, s.len()).map(|cell| (total_area(s, cell), c)))
                    .min_by_key(|p| std::cmp::Reverse(p.0))
                    .map(|p| p.1)
            }),
        ),
        (
            "prune_by_cell_bound",
            layout_with(sizes, |s, i| {
                let mut best: Option<(i64, usize)> = None;
                for c in 1..=s.len() {
                    let Some(cell) = cell_of(i, c, s.len()) else {
                        continue;
                    };
                    let bound = i64::from(cell.0) * i64::from(cell.1) * s.len() as i64;
                    if best.is_some_and(|b| bound <= b.0) {
                        continue;
                    }
                    let area = total_area(s, cell);
                    if best.is_none_or(|b| area > b.0) {
                        best = Some((area, c));
                    }
                }
                best.map(|b| b.1)
            }),
        ),
        (
            "distinct_rows_only",
            layout_with(sizes, |s, i| {
                let n = s.len();
                // Only the fewest columns for a given row count can win or tie first.
                scan_cols(
                    s,
                    i,
                    (1..=n).filter(|&c| c == 1 || n.div_ceil(c) != n.div_ceil(c - 1)),
                )
            }),
        ),
        (
            "area_table_first",
            layout_with(sizes, |s, i| {
                let areas: Vec<Option<i64>> = (1..=s.len())
                    .map(|c| cell_of(i, c, s.len()).map(|cell| total_area(s, cell)))
                    .collect();
                let top = areas.iter().flatten().max()?;
                areas.iter().position(|a| *a == Some(*top)).map(|at| at + 1)
            }),
        ),
        (
            "place_with_push",
            Box::new(move || {
                let sizes = black_box(sizes);
                let inner = inner_of(black_box(WORK));
                let Some(cols) = scan_cols(sizes, inner, 1..=sizes.len()) else {
                    return Vec::new();
                };
                let mut out = Vec::with_capacity(sizes.len());
                for index in 0..sizes.len() {
                    out.push(place(sizes, inner, cols, index));
                }
                out
            }),
        ),
        (
            "fold_best",
            layout_with(sizes, |s, i| {
                (1..=s.len())
                    .fold(None, |best: Option<(i64, usize)>, c| {
                        match cell_of(i, c, s.len()).map(|cell| total_area(s, cell)) {
                            Some(a) if best.is_none_or(|b| a > b.0) => Some((a, c)),
                            _ => best,
                        }
                    })
                    .map(|b| b.1)
            }),
        ),
    ]
}

fn mid(r: Rect) -> (i64, i64) {
    (
        i64::from(r.x) + i64::from(r.width) / 2,
        i64::from(r.y) + i64::from(r.height) / 2,
    )
}

/// Cost of moving right from `o` to `c`, `None` when `c` is not to the right.
fn right_cost(o: (i64, i64), c: (i64, i64)) -> Option<i64> {
    let along = c.0 - o.0;
    (along > 0).then(|| along + 2 * (c.1 - o.1).abs())
}

fn neighbor_variants(thumbs: &[Rect]) -> Variants<'_, Option<usize>> {
    let centers: Vec<(i64, i64)> = thumbs.iter().map(|&r| mid(r)).collect();
    let (c1, c2, c3, c4) = (
        centers.clone(),
        centers.clone(),
        centers.clone(),
        centers.clone(),
    );
    vec![
        (
            "current",
            Box::new(move || neighbor(black_box(thumbs), black_box(0), Direction::Right)),
        ),
        (
            "cached_centers",
            Box::new(move || {
                let o = centers[black_box(0)];
                (1..centers.len())
                    .filter_map(|i| right_cost(o, centers[i]).map(|s| (s, i)))
                    .min()
                    .map(|p| p.1)
            }),
        ),
        (
            "for_loop_best",
            Box::new(move || {
                let o = c1[black_box(0)];
                let mut best: Option<(i64, usize)> = None;
                for (i, &c) in c1.iter().enumerate().skip(1) {
                    if let Some(s) = right_cost(o, c)
                        && best.is_none_or(|b| s < b.0)
                    {
                        best = Some((s, i));
                    }
                }
                best.map(|b| b.1)
            }),
        ),
        (
            "min_by_key",
            Box::new(move || {
                let o = c2[black_box(0)];
                c2.iter()
                    .enumerate()
                    .skip(1)
                    .filter_map(|(i, &c)| right_cost(o, c).map(|s| (i, s)))
                    .min_by_key(|p| p.1)
                    .map(|p| p.0)
            }),
        ),
        (
            "sentinel_scores",
            Box::new(move || {
                let o = c3[black_box(0)];
                let mut best = (i64::MAX, usize::MAX);
                for (i, &c) in c3.iter().enumerate().skip(1) {
                    best = best.min((right_cost(o, c).unwrap_or(i64::MAX), i));
                }
                (best.0 != i64::MAX).then_some(best.1)
            }),
        ),
        (
            "sorted_candidates",
            Box::new(move || {
                let o = c4[black_box(0)];
                let mut all: Vec<(i64, usize)> = (1..c4.len())
                    .filter_map(|i| right_cost(o, c4[i]).map(|s| (s, i)))
                    .collect();
                all.sort_unstable();
                all.first().map(|p| p.1)
            }),
        ),
        (
            "binary_heap",
            Box::new(move || {
                let thumbs = black_box(thumbs);
                let o = mid(thumbs[0]);
                let heap: std::collections::BinaryHeap<std::cmp::Reverse<(i64, usize)>> = (1
                    ..thumbs.len())
                    .filter_map(|i| {
                        right_cost(o, mid(thumbs[i])).map(|s| std::cmp::Reverse((s, i)))
                    })
                    .collect();
                heap.peek().map(|p| p.0.1)
            }),
        ),
        (
            "reverse_scan",
            Box::new(move || {
                let thumbs = black_box(thumbs);
                let o = mid(thumbs[0]);
                (1..thumbs.len())
                    .rev()
                    .filter_map(|i| right_cost(o, mid(thumbs[i])).map(|s| (s, i)))
                    .min()
                    .map(|p| p.1)
            }),
        ),
        (
            "fold",
            Box::new(move || {
                let thumbs = black_box(thumbs);
                let o = mid(thumbs[0]);
                thumbs
                    .iter()
                    .enumerate()
                    .skip(1)
                    .fold(
                        None,
                        |best: Option<(i64, usize)>, (i, &r)| match right_cost(o, mid(r)) {
                            Some(s) if best.is_none_or(|b| s < b.0) => Some((s, i)),
                            _ => best,
                        },
                    )
                    .map(|b| b.1)
            }),
        ),
        (
            "prune_by_along",
            Box::new(move || {
                let thumbs = black_box(thumbs);
                let o = mid(thumbs[0]);
                let mut best: Option<(i64, usize)> = None;
                for (i, &r) in thumbs.iter().enumerate().skip(1) {
                    let c = mid(r);
                    if best.is_some_and(|b| c.0 - o.0 >= b.0) {
                        continue;
                    }
                    if let Some(s) = right_cost(o, c)
                        && best.is_none_or(|b| s < b.0)
                    {
                        best = Some((s, i));
                    }
                }
                best.map(|b| b.1)
            }),
        ),
    ]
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
        race("overview_layout", n as usize, layout_variants(&sizes));
        let thumbs = grid_layout(&sizes, WORK);
        if !thumbs.is_empty() {
            race("overview_neighbor", n as usize, neighbor_variants(&thumbs));
        }
    }
}
