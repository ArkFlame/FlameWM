//! Parsing a large remote listing: the per-row cost of `ls` output.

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
        harness::bench("remote_parse_numeric", "current", n, || {
            let rows: Vec<_> = numeric.iter().filter_map(|l| parse_ls_numeric(l)).collect();
            black_box(rows);
        });
        harness::bench("remote_parse_numeric", "split_whitespace_join", n, || {
            let rows: Vec<(String, u64, i64)> = numeric
                .iter()
                .filter_map(|line| {
                    let fields: Vec<&str> = line.split_ascii_whitespace().collect();
                    Some((
                        fields.get(6..)?.join(" "),
                        fields.get(4)?.parse().ok()?,
                        fields.get(5)?.parse().ok()?,
                    ))
                })
                .collect();
            black_box(rows);
        });
        harness::bench("remote_parse_longname", "current", n, || {
            let rows: Vec<_> = long
                .iter()
                .filter_map(|l| parse_longname(l, 2026))
                .collect();
            black_box(rows);
        });
        harness::bench("remote_parse_longname", "fields_only_no_alloc", n, || {
            let total: u64 = long
                .iter()
                .filter_map(|line| line.split_ascii_whitespace().nth(4)?.parse::<u64>().ok())
                .sum();
            black_box(total);
        });
    }
}
