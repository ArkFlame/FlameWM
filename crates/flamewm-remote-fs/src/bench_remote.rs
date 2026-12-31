//! Parsing a large remote listing: the per-row cost of `ls` output.
//!
#![allow(
    clippy::unused_enumerate_index,
    clippy::ignored_unit_patterns,
    clippy::map_flatten
)] // bench scaffolding

use std::hint::black_box;

use crate::entry::{parse_longname, parse_ls_numeric};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [200, 20_000];

#[test]
#[ignore = "benchmark"]
fn bench_remote_listing_parse() {
    for n in SCALES {
        let numeric: Vec<String> = (0..n)
            .map(|i| format!("-rw-r--r--  1 1000 1000 {i} 1700000000 holiday photo {i}.jpg"))
            .collect();
        let long: Vec<String> = (0..n)
            .map(|i| format!("-rw-r--r--    1 user group {i} Dec 27 10:00 holiday photo {i}.jpg"))
            .collect();
        let numeric_expected: Vec<_> = numeric.iter().filter_map(|l| parse_ls_numeric(l)).collect();
        let long_expected: Vec<_> = long
            .iter()
            .filter_map(|l| parse_longname(l, 2026))
            .collect();
        let numeric_map: Vec<_> = numeric
            .iter()
            .map(|l| parse_ls_numeric(l))
            .flatten()
            .collect();
        assert_eq!(numeric_map, numeric_expected);
        let numeric_loop: Vec<_> = {
            let mut rows = Vec::new();
            for line in &numeric {
                if let Some(row) = parse_ls_numeric(line) {
                    rows.push(row);
                }
            }
            rows
        };
        assert_eq!(numeric_loop, numeric_expected);
        let numeric_fold = numeric.iter().fold(Vec::new(), |mut rows, line| {
            if let Some(row) = parse_ls_numeric(line) {
                rows.push(row);
            }
            rows
        });
        assert_eq!(numeric_fold, numeric_expected);
        let numeric_filter_map: Vec<_> =
            numeric.iter().filter_map(|l| parse_ls_numeric(l)).collect();
        assert_eq!(numeric_filter_map, numeric_expected);
        let numeric_rev: Vec<_> = numeric
            .iter()
            .rev()
            .filter_map(|l| parse_ls_numeric(l))
            .collect();
        let numeric_rev: Vec<_> = numeric_rev.into_iter().rev().collect();
        assert_eq!(numeric_rev, numeric_expected);
        let numeric_chunks: Vec<_> = numeric
            .chunks(64)
            .flat_map(|chunk| chunk.iter().filter_map(|l| parse_ls_numeric(l)))
            .collect();
        assert_eq!(numeric_chunks, numeric_expected);
        let numeric_enumerate: Vec<_> = numeric
            .iter()
            .enumerate()
            .filter_map(|(_, l)| parse_ls_numeric(l))
            .collect();
        assert_eq!(numeric_enumerate, numeric_expected);
        let numeric_flat_map: Vec<_> = numeric
            .iter()
            .flat_map(|l| parse_ls_numeric(l).into_iter())
            .collect();
        assert_eq!(numeric_flat_map, numeric_expected);
        let numeric_scan: Vec<_> = numeric
            .iter()
            .scan((), |_, l| Some(parse_ls_numeric(l)))
            .flatten()
            .collect();
        assert_eq!(numeric_scan, numeric_expected);
        harness::bench("remote_parse_numeric", "current", n, || {
            let rows: Vec<_> = numeric.iter().filter_map(|l| parse_ls_numeric(l)).collect();
            black_box(rows);
        });
        harness::bench("remote_parse_numeric", "map_flatten", n, || {
            black_box(
                numeric
                    .iter()
                    .map(|l| parse_ls_numeric(l))
                    .flatten()
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_numeric", "explicit_loop", n, || {
            let mut rows = Vec::new();
            for line in &numeric {
                if let Some(row) = parse_ls_numeric(line) {
                    rows.push(row);
                }
            }
            black_box(rows);
        });
        harness::bench("remote_parse_numeric", "fold_push", n, || {
            black_box(numeric.iter().fold(Vec::new(), |mut rows, line| {
                if let Some(row) = parse_ls_numeric(line) {
                    rows.push(row);
                }
                rows
            }));
        });
        harness::bench("remote_parse_numeric", "reserved_loop", n, || {
            let mut rows = Vec::with_capacity(numeric.len());
            for line in &numeric {
                if let Some(row) = parse_ls_numeric(line) {
                    rows.push(row);
                }
            }
            black_box(rows);
        });
        harness::bench("remote_parse_numeric", "reverse_restore", n, || {
            let rows: Vec<_> = numeric
                .iter()
                .rev()
                .filter_map(|l| parse_ls_numeric(l))
                .collect();
            black_box(rows.into_iter().rev().collect::<Vec<_>>());
        });
        harness::bench("remote_parse_numeric", "chunks_64", n, || {
            black_box(
                numeric
                    .chunks(64)
                    .flat_map(|chunk| chunk.iter().filter_map(|l| parse_ls_numeric(l)))
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_numeric", "enumerate_filter", n, || {
            black_box(
                numeric
                    .iter()
                    .enumerate()
                    .filter_map(|(_, l)| parse_ls_numeric(l))
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_numeric", "flat_map_option", n, || {
            black_box(
                numeric
                    .iter()
                    .flat_map(|l| parse_ls_numeric(l).into_iter())
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_numeric", "scan_flatten", n, || {
            black_box(
                numeric
                    .iter()
                    .scan((), |_, l| Some(parse_ls_numeric(l)))
                    .flatten()
                    .collect::<Vec<_>>(),
            );
        });
        let long_map: Vec<_> = long
            .iter()
            .map(|l| parse_longname(l, 2026))
            .flatten()
            .collect();
        assert_eq!(long_map, long_expected);
        let long_loop: Vec<_> = {
            let mut rows = Vec::new();
            for line in &long {
                if let Some(row) = parse_longname(line, 2026) {
                    rows.push(row);
                }
            }
            rows
        };
        assert_eq!(long_loop, long_expected);
        let long_fold = long.iter().fold(Vec::new(), |mut rows, line| {
            if let Some(row) = parse_longname(line, 2026) {
                rows.push(row);
            }
            rows
        });
        assert_eq!(long_fold, long_expected);
        let long_filter_map: Vec<_> = long
            .iter()
            .filter_map(|l| parse_longname(l, 2026))
            .collect();
        assert_eq!(long_filter_map, long_expected);
        let long_rev: Vec<_> = long
            .iter()
            .rev()
            .filter_map(|l| parse_longname(l, 2026))
            .collect();
        let long_rev: Vec<_> = long_rev.into_iter().rev().collect();
        assert_eq!(long_rev, long_expected);
        let long_chunks: Vec<_> = long
            .chunks(64)
            .flat_map(|chunk| chunk.iter().filter_map(|l| parse_longname(l, 2026)))
            .collect();
        assert_eq!(long_chunks, long_expected);
        let long_enumerate: Vec<_> = long
            .iter()
            .enumerate()
            .filter_map(|(_, l)| parse_longname(l, 2026))
            .collect();
        assert_eq!(long_enumerate, long_expected);
        let long_flat_map: Vec<_> = long
            .iter()
            .flat_map(|l| parse_longname(l, 2026).into_iter())
            .collect();
        assert_eq!(long_flat_map, long_expected);
        let long_scan: Vec<_> = long
            .iter()
            .scan((), |_, l| Some(parse_longname(l, 2026)))
            .flatten()
            .collect();
        assert_eq!(long_scan, long_expected);
        harness::bench("remote_parse_longname", "current", n, || {
            let rows: Vec<_> = long
                .iter()
                .filter_map(|l| parse_longname(l, 2026))
                .collect();
            black_box(rows);
        });
        harness::bench("remote_parse_longname", "map_flatten", n, || {
            black_box(
                long.iter()
                    .map(|l| parse_longname(l, 2026))
                    .flatten()
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_longname", "explicit_loop", n, || {
            let mut rows = Vec::new();
            for line in &long {
                if let Some(row) = parse_longname(line, 2026) {
                    rows.push(row);
                }
            }
            black_box(rows);
        });
        harness::bench("remote_parse_longname", "fold_push", n, || {
            black_box(long.iter().fold(Vec::new(), |mut rows, line| {
                if let Some(row) = parse_longname(line, 2026) {
                    rows.push(row);
                }
                rows
            }));
        });
        harness::bench("remote_parse_longname", "reserved_loop", n, || {
            let mut rows = Vec::with_capacity(long.len());
            for line in &long {
                if let Some(row) = parse_longname(line, 2026) {
                    rows.push(row);
                }
            }
            black_box(rows);
        });
        harness::bench("remote_parse_longname", "reverse_restore", n, || {
            let rows: Vec<_> = long
                .iter()
                .rev()
                .filter_map(|l| parse_longname(l, 2026))
                .collect();
            black_box(rows.into_iter().rev().collect::<Vec<_>>());
        });
        harness::bench("remote_parse_longname", "chunks_64", n, || {
            black_box(
                long.chunks(64)
                    .flat_map(|chunk| chunk.iter().filter_map(|l| parse_longname(l, 2026)))
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_longname", "enumerate_filter", n, || {
            black_box(
                long.iter()
                    .enumerate()
                    .filter_map(|(_, l)| parse_longname(l, 2026))
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_longname", "flat_map_option", n, || {
            black_box(
                long.iter()
                    .flat_map(|l| parse_longname(l, 2026).into_iter())
                    .collect::<Vec<_>>(),
            );
        });
        harness::bench("remote_parse_longname", "scan_flatten", n, || {
            black_box(
                long.iter()
                    .scan((), |_, l| Some(parse_longname(l, 2026)))
                    .flatten()
                    .collect::<Vec<_>>(),
            );
        });
    }
}
