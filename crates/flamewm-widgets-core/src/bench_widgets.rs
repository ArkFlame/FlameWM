#![allow(clippy::type_complexity)] // bench scaffolding
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hint::black_box;

use flamewm_api::Rect;

use crate::widget_grid::{GridMetrics, Placement, Span};
use crate::widget_text::{
    Placeholders, SpanStyle, expand_placeholders, parse_cpu_times, parse_markup,
};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_grid_nearest_free() {
    let metrics = GridMetrics::for_work_area(Rect::new(0, 0, 3840, 2160), 100);
    for count in [4_usize, 16, 64] {
        let occupied = (0..count as i32)
            .map(|index| Placement::left(index % 16, index / 16, Span::SINGLE))
            .collect::<Vec<_>>();
        let want = Placement::left(0, 0, Span::LARGE);
        harness::bench("grid-nearest-free", "current-resolved-rects", count, || {
            black_box(metrics.nearest_free(black_box(want), &occupied));
        });
        harness::bench("grid-nearest-free", "collides-per-pair", count, || {
            let found = (0..=metrics.rows - want.span.h)
                .flat_map(|row| {
                    (0..=metrics.cols - want.span.w)
                        .map(move |col| Placement::left(col, row, want.span))
                })
                .filter(|candidate| {
                    occupied
                        .iter()
                        .all(|other| !metrics.collides(*candidate, *other))
                })
                .min_by_key(|c| {
                    (
                        (c.col - want.col).abs() + (c.row - want.row).abs(),
                        c.row,
                        c.col,
                    )
                });
            black_box(found);
        });
        harness::bench("grid-nearest-free", "cell-bitmask", count, || {
            let mut rows = [0_u64; 32];
            for other in &occupied {
                for row in other.row..other.row + other.span.h {
                    rows[row as usize] |= ((1_u64 << other.span.w) - 1) << other.col;
                }
            }
            let mut best = None;
            for row in 0..=metrics.rows - want.span.h {
                for col in 0..=metrics.cols - want.span.w {
                    let mask = ((1_u64 << want.span.w) - 1) << col;
                    let free = (row..row + want.span.h).all(|r| rows[r as usize] & mask == 0);
                    let key = ((col - want.col).abs() + (row - want.row).abs(), row, col);
                    if free && best.is_none_or(|current| key < current) {
                        best = Some(key);
                    }
                }
            }
            black_box(best);
        });
        let cell = |p: Placement| (p.col, p.row);
        let expected = metrics.nearest_free(want, &occupied).map(cell);
        let key = |col: i32, row: i32| ((col - want.col).abs() + (row - want.row).abs(), row, col);
        let (max_col, max_row) = (metrics.cols - want.span.w, metrics.rows - want.span.h);
        let cells = || (0..=max_row).flat_map(move |row| (0..=max_col).map(move |col| (col, row)));
        let overlaps = |col: i32, row: i32, other: &Placement| {
            col < other.col + other.span.w
                && other.col < col + want.span.w
                && row < other.row + other.span.h
                && other.row < row + want.span.h
        };
        let free = |col: i32, row: i32| occupied.iter().all(|o| !overlaps(col, row, o));
        let taken_cells = || {
            occupied.iter().flat_map(|o| {
                (o.row..o.row + o.span.h)
                    .flat_map(move |row| (o.col..o.col + o.span.w).map(move |col| (col, row)))
            })
        };
        let window = |col: i32, row: i32| {
            (row..row + want.span.h)
                .flat_map(move |r| (col..col + want.span.w).map(move |c| (c, r)))
        };
        let by_cell_overlap = || {
            cells()
                .filter(|&(c, r)| free(c, r))
                .min_by_key(|&(c, r)| key(c, r))
        };
        let by_rings = || {
            (0..=metrics.cols + metrics.rows).find_map(|distance| {
                (0..=max_row).find_map(|row| {
                    let dx = distance - (row - want.row).abs();
                    if dx < 0 {
                        return None;
                    }
                    [want.col - dx, want.col + dx]
                        .into_iter()
                        .find(|&col| (0..=max_col).contains(&col) && free(col, row))
                        .map(|col| (col, row))
                })
            })
        };
        let by_sorted = || {
            let mut all: Vec<(i32, i32)> = cells().collect();
            all.sort_unstable_by_key(|&(c, r)| key(c, r));
            all.into_iter().find(|&(c, r)| free(c, r))
        };
        let by_hash_cells = || {
            let used: HashSet<(i32, i32)> = taken_cells().collect();
            cells()
                .filter(|&(c, r)| window(c, r).all(|at| !used.contains(&at)))
                .min_by_key(|&(c, r)| key(c, r))
        };
        let by_btree_cells = || {
            let used: BTreeSet<(i32, i32)> = taken_cells().collect();
            cells()
                .filter(|&(c, r)| window(c, r).all(|at| !used.contains(&at)))
                .min_by_key(|&(c, r)| key(c, r))
        };
        let by_bool_grid = || {
            // Sized to cover occupants that sit past the grid edge.
            let width = taken_cells()
                .map(|(c, _)| c + 1)
                .fold(metrics.cols, i32::max) as usize;
            let height = taken_cells()
                .map(|(_, r)| r + 1)
                .fold(metrics.rows, i32::max) as usize;
            let mut used = vec![false; width * height];
            for (c, r) in taken_cells() {
                used[r as usize * width + c as usize] = true;
            }
            cells()
                .filter(|&(c, r)| window(c, r).all(|(x, y)| !used[y as usize * width + x as usize]))
                .min_by_key(|&(c, r)| key(c, r))
        };
        let by_blocked_starts = || {
            let blocked: HashSet<(i32, i32)> = occupied
                .iter()
                .flat_map(|o| {
                    (o.row - want.span.h + 1..o.row + o.span.h).flat_map(move |row| {
                        (o.col - want.span.w + 1..o.col + o.span.w).map(move |col| (col, row))
                    })
                })
                .collect();
            cells()
                .filter(|at| !blocked.contains(at))
                .min_by_key(|&(c, r)| key(c, r))
        };
        let variants: [(&str, &dyn Fn() -> Option<(i32, i32)>); 7] = [
            ("cell-overlap", &by_cell_overlap),
            ("distance-rings", &by_rings),
            ("sorted-candidates", &by_sorted),
            ("hash-cells", &by_hash_cells),
            ("btree-cells", &by_btree_cells),
            ("bool-grid", &by_bool_grid),
            ("blocked-starts", &by_blocked_starts),
        ];
        for (name, variant) in variants {
            assert_eq!(variant(), expected, "{name}");
            harness::bench("grid-nearest-free", name, count, || {
                black_box(variant());
            });
        }
    }
}

/// The tokens the fixture template uses, spelled as the product formats them.
fn token(values: &Placeholders, name: &str) -> Option<String> {
    let percent = |value: Option<u8>| value.map_or_else(|| "--%".into(), |v| format!("{v}%"));
    match name {
        "username" => Some(values.username.clone()),
        "time" => Some(values.time.clone()),
        "cpu" => Some(percent(values.cpu_percent)),
        "memory" => Some(percent(values.memory_percent)),
        _ => None,
    }
}

/// Expansion routes for templates made of literal text and known `%name%` tokens.
fn expand_variants(text: &str, values: &Placeholders, lines: usize) {
    type Expand = fn(&str, &Placeholders) -> String;
    let variants: [(&str, Expand); 7] = [
        ("split_percent_alternate", |text, values| {
            text.split('%')
                .enumerate()
                .map(|(i, part)| match token(values, part) {
                    Some(value) if i % 2 == 1 => value,
                    _ => part.to_owned(),
                })
                .collect()
        }),
        ("sequential_replace", |text, values| {
            let mut out = text.to_owned();
            for name in ["username", "time", "cpu", "memory"] {
                if let Some(value) = token(values, name) {
                    out = out.replace(&format!("%{name}%"), &value);
                }
            }
            out
        }),
        ("char_state_machine", |text, values| {
            let mut out = String::new();
            let mut name: Option<String> = None;
            for ch in text.chars() {
                match (ch, name.as_mut()) {
                    ('%', None) => name = Some(String::new()),
                    ('%', Some(found)) => {
                        out.push_str(&token(values, found).unwrap_or_default());
                        name = None;
                    }
                    (_, Some(found)) => found.push(ch),
                    (_, None) => out.push(ch),
                }
            }
            out
        }),
        ("match_indices_pairs", |text, values| {
            let mut out = String::with_capacity(text.len());
            let mut marks = text.match_indices('%').map(|(at, _)| at);
            let mut copied = 0;
            while let (Some(open), Some(close)) = (marks.next(), marks.next()) {
                out.push_str(&text[copied..open]);
                out.push_str(&token(values, &text[open + 1..close]).unwrap_or_default());
                copied = close + 1;
            }
            out.push_str(&text[copied..]);
            out
        }),
        ("split_once_loop", |text, values| {
            let mut out = String::with_capacity(text.len());
            let mut rest = text;
            while let Some((head, tail)) = rest.split_once('%') {
                let Some((name, after)) = tail.split_once('%') else {
                    break;
                };
                out.push_str(head);
                out.push_str(&token(values, name).unwrap_or_default());
                rest = after;
            }
            out.push_str(rest);
            out
        }),
        ("values_resolved_once", |text, values| {
            let table = ["username", "time", "cpu", "memory"]
                .map(|name| (name, token(values, name).unwrap_or_default()));
            let mut out = String::with_capacity(text.len());
            for (i, part) in text.split('%').enumerate() {
                match table.iter().find(|entry| i % 2 == 1 && entry.0 == part) {
                    Some(entry) => out.push_str(&entry.1),
                    None => out.push_str(part),
                }
            }
            out
        }),
        ("one_line_then_repeat", |text, values| {
            let unit = text.find("\\n").map_or(text.len(), |at| at + 2);
            let line: String = text[..unit]
                .split('%')
                .enumerate()
                .map(|(i, part)| match token(values, part) {
                    Some(value) if i % 2 == 1 => value,
                    _ => part.to_owned(),
                })
                .collect();
            line.repeat(text.len() / unit)
        }),
    ];
    let want = expand_placeholders(text, values);
    for (name, expand) in variants {
        assert_eq!(expand(text, values), want, "{name}");
        harness::bench("custom-text", name, lines, || {
            black_box(expand(black_box(text), values));
        });
    }
}

fn template(lines: usize) -> String {
    "<gold><b>%username%</b></gold> at <aqua>%time%</aqua> cpu %cpu% ram %memory%\\n".repeat(lines)
}

#[test]
#[ignore = "benchmark"]
fn bench_custom_text() {
    let values = Placeholders {
        username: "user".into(),
        hostname: "host".into(),
        time: "12:34".into(),
        date: "1 January".into(),
        weekday: "Monday".into(),
        cpu_percent: Some(12),
        memory_percent: Some(55),
        uptime: "1h 2m".into(),
    };
    for lines in [1_usize, 6, 60] {
        let text = template(lines);
        harness::bench("custom-text", "current-expand-then-parse", lines, || {
            let expanded = expand_placeholders(black_box(&text), &values);
            black_box(parse_markup(&expanded, SpanStyle::default()));
        });
        harness::bench("custom-text", "current-expand-only", lines, || {
            black_box(expand_placeholders(black_box(&text), &values));
        });
        let mut cache = HashMap::new();
        cache.insert(
            expand_placeholders(&text, &values),
            parse_markup(&expand_placeholders(&text, &values), SpanStyle::default()),
        );
        harness::bench("custom-text", "cached-parse-by-expansion", lines, || {
            let expanded = expand_placeholders(black_box(&text), &values);
            black_box(cache.get(&expanded));
        });
        expand_variants(&text, &values, lines);
    }
}

/// `(busy, total)` from the first eight fields; idle and iowait are fields 3 and 4.
fn busy_total(fields: impl Iterator<Item = u64>) -> Option<(u64, u64)> {
    let mut values = [0_u64; 8];
    for (slot, value) in values.iter_mut().zip(fields) {
        *slot = value;
    }
    let total: u64 = values.iter().sum();
    Some((total - values[3] - values[4], total))
}

fn first_line(stat: &str) -> &str {
    stat.split_once('\n').map_or(stat, |(line, _)| line)
}

fn digits(field: &[u8]) -> u64 {
    field
        .iter()
        .fold(0, |n, &b| n * 10 + u64::from(b.wrapping_sub(b'0')))
}

type CpuVariant = fn(&str) -> Option<(u64, u64)>;

const CPU_VARIANTS: [(&str, CpuVariant); 8] = [
    ("first-line-split-once", |stat| {
        let rest = first_line(stat).strip_prefix("cpu ")?;
        busy_total(rest.split_ascii_whitespace().filter_map(|f| f.parse().ok()))
    }),
    ("first-line-lines-next", |stat| {
        let rest = stat.lines().next()?.strip_prefix("cpu ")?;
        busy_total(rest.split_whitespace().filter_map(|f| f.parse().ok()))
    }),
    ("split-space-skip-empty", |stat| {
        let rest = first_line(stat).strip_prefix("cpu ")?;
        busy_total(
            rest.split(' ')
                .filter(|f| !f.is_empty())
                .filter_map(|f| f.parse().ok()),
        )
    }),
    ("byte-split", |stat| {
        let rest = first_line(stat).strip_prefix("cpu ")?;
        busy_total(
            rest.as_bytes()
                .split(|&b| b == b' ')
                .filter(|f| !f.is_empty())
                .map(digits),
        )
    }),
    ("byte-state-machine", |stat| {
        let rest = first_line(stat).strip_prefix("cpu ")?;
        let mut values = [0_u64; 16];
        let (mut at, mut inside) = (0_usize, false);
        for &b in rest.as_bytes() {
            if b.is_ascii_digit() {
                values[at] = values[at] * 10 + u64::from(b - b'0');
                inside = true;
            } else if inside {
                at += 1;
                inside = false;
            }
        }
        busy_total(values.into_iter())
    }),
    ("collect-vec-first-line", |stat| {
        let values: Vec<u64> = first_line(stat)
            .split_ascii_whitespace()
            .skip(1)
            .filter_map(|f| f.parse().ok())
            .collect();
        busy_total(values.into_iter())
    }),
    ("subtract-idle-while-summing", |stat| {
        let rest = first_line(stat).strip_prefix("cpu ")?;
        let mut busy = 0;
        let mut total = 0;
        for (index, field) in rest.split_ascii_whitespace().take(8).enumerate() {
            let value: u64 = field.parse().ok()?;
            total += value;
            if index != 3 && index != 4 {
                busy += value;
            }
        }
        Some((busy, total))
    }),
    ("try-fold", |stat| {
        let rest = first_line(stat).strip_prefix("cpu ")?;
        rest.split_ascii_whitespace().take(8).enumerate().try_fold(
            (0_u64, 0_u64),
            |(busy, total), (index, field)| {
                let value: u64 = field.parse().ok()?;
                let active = if matches!(index, 3 | 4) { 0 } else { value };
                Some((busy + active, total + value))
            },
        )
    }),
];

#[test]
#[ignore = "benchmark"]
fn bench_cpu_stat_parse() {
    for cpus in [8_usize, 256] {
        let mut stat = String::from("cpu  100 2 300 4000 50 0 6 0 0 0\n");
        for index in 0..cpus {
            stat.push_str(&format!("cpu{index} 10 0 30 400 5 0 0 0 0 0\n"));
        }
        harness::bench("cpu-stat", "current", cpus, || {
            black_box(parse_cpu_times(black_box(&stat)));
        });
        harness::bench("cpu-stat", "streaming-no-vec", cpus, || {
            let line = black_box(&stat)
                .lines()
                .find(|line| line.starts_with("cpu "));
            let sums = line.map(|line| {
                line.split_ascii_whitespace()
                    .skip(1)
                    .take(8)
                    .map(|field| field.parse::<u64>().unwrap_or(0))
                    .enumerate()
                    .fold((0_u64, 0_u64), |(total, idle), (index, value)| {
                        let idle_part = if index == 3 || index == 4 { value } else { 0 };
                        (total + value, idle + idle_part)
                    })
            });
            black_box(sums);
        });
        let want = parse_cpu_times(&stat).map(|times| (times.busy, times.total));
        for (name, variant) in CPU_VARIANTS {
            assert_eq!(variant(&stat), want, "{name}");
            harness::bench("cpu-stat", name, cpus, || {
                black_box(variant(black_box(&stat)));
            });
        }
    }
}
