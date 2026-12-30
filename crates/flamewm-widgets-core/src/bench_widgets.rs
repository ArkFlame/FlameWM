use std::collections::HashMap;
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
    }
}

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
    }
}
