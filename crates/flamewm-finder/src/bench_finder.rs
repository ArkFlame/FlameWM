//! Finder benchmarks: ranking per keystroke, query parsing, highlighting, row text, index build.

use std::collections::BinaryHeap;
use std::hint::black_box;

use crate::format;
use crate::index::{Entry, Index};
use crate::search::{self, Query, Segment};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [5_000, 100_000];
const NOW: i64 = 1_800_000_000;

fn entries(count: usize) -> Vec<Entry> {
    const STEMS: [&str; 6] = ["report", "photo", "notes", "main", "invoice", "readme"];
    (0..count)
        .map(|index| {
            Entry::new(
                format!(
                    "/home/user/projects/p{}/src/{}-{index}.txt",
                    index % 97,
                    STEMS[index % STEMS.len()]
                ),
                false,
                index as u64,
                NOW - index as i64,
            )
        })
        .collect::<Vec<_>>()
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_rank() {
    for scale in SCALES {
        let index = Index::new(entries(scale), false);
        for (text, current, sorted, selected) in [
            (
                "e",
                "broad_current_heap",
                "broad_full_sort",
                "broad_select_nth",
            ),
            (
                "invoice",
                "narrow_current_heap",
                "narrow_full_sort",
                "narrow_select_nth",
            ),
        ] {
            let query = Query::parse(text, "/home/user");
            harness::bench("finder_rank", current, scale, || {
                black_box(search::rank_pool(
                    black_box(&index),
                    &query,
                    NOW,
                    None,
                    &|| false,
                ));
            });
            let scored = || {
                black_box(&index)
                    .entries
                    .iter()
                    .enumerate()
                    .filter_map(|(at, entry)| {
                        search::score(entry, &query, NOW)
                            .map(|score| (score, std::cmp::Reverse(&*entry.path), at))
                    })
                    .collect::<Vec<_>>()
            };
            harness::bench("finder_rank", sorted, scale, || {
                let mut all = scored();
                all.sort_unstable_by(|left, right| right.cmp(left));
                all.truncate(search::DISPLAY_LIMIT);
                black_box(all);
            });
            harness::bench("finder_rank", selected, scale, || {
                let mut all = scored();
                if all.len() > search::DISPLAY_LIMIT {
                    all.select_nth_unstable_by(search::DISPLAY_LIMIT, |left, right| {
                        right.cmp(left)
                    });
                    all.truncate(search::DISPLAY_LIMIT);
                }
                all.sort_unstable_by(|left, right| right.cmp(left));
                black_box(all);
            });
        }
        harness::bench("finder_rank", "score_only_heap_of_scores", scale, || {
            let query = Query::parse("e", "/home/user");
            let best: BinaryHeap<i64> = index
                .entries
                .iter()
                .filter_map(|entry| search::score(entry, &query, NOW))
                .collect();
            black_box(best.peek().copied());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_narrowing() {
    for scale in SCALES {
        let index = Index::new(entries(scale), false);
        let previous = Query::parse("invo", "/home/user");
        let next = Query::parse("invoi", "/home/user");
        let Some(first) = search::rank_pool(&index, &previous, NOW, None, &|| false) else {
            return;
        };
        harness::bench("finder_narrowing", "current_pool", scale, || {
            assert!(search::narrows(black_box(&previous), &next));
            black_box(search::rank_pool(
                &index,
                &next,
                NOW,
                Some(&first.matches),
                &|| false,
            ));
        });
        harness::bench("finder_narrowing", "full_rescan", scale, || {
            black_box(search::rank_pool(
                black_box(&index),
                &next,
                NOW,
                None,
                &|| false,
            ));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_term_score() {
    for scale in SCALES {
        let entries = entries(scale);
        for (term, current, plain) in [
            ("inv", "current_fuzzy", "substring_only"),
            ("zq", "current_short_miss", "substring_only_miss"),
        ] {
            harness::bench("finder_term_score", current, scale, || {
                for entry in &entries {
                    black_box(search::term_score(
                        &entry.lower,
                        entry.name_at,
                        black_box(term),
                    ));
                }
            });
            harness::bench("finder_term_score", plain, scale, || {
                for entry in &entries {
                    black_box(entry.lower.contains(black_box(term)));
                }
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_query_parse() {
    for (scale, text) in [(1, "report"), (4, "report 2026 type:pdf in:~/Documents")] {
        harness::bench("finder_query_parse", "current", scale, || {
            black_box(Query::parse(black_box(text), "/home/user"));
        });
        harness::bench("finder_query_parse", "split_lowercase_only", scale, || {
            let terms: Vec<String> = black_box(text)
                .split_whitespace()
                .map(str::to_lowercase)
                .collect();
            black_box(terms);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_highlight() {
    let terms = vec!["inv".to_owned(), "2026".to_owned()];
    let name = "Invoice-2026-final-invoice-copy.pdf";
    let mut lower = String::new();
    let mut ranges = Vec::new();
    let mut tail = String::new();
    harness::bench("finder_highlight", "current_reused_buffers", 1, || {
        let mut out = [Segment::EMPTY; 6];
        black_box(search::segments_into(
            black_box(name),
            &terms,
            &mut out,
            &mut lower,
            &mut ranges,
            &mut tail,
            6,
        ));
    });
    harness::bench("finder_highlight", "fresh_buffers", 1, || {
        let mut out = [Segment::EMPTY; 6];
        let mut lower = String::new();
        let mut ranges = Vec::new();
        let mut tail = String::new();
        black_box(search::segments_into(
            black_box(name),
            &terms,
            &mut out,
            &mut lower,
            &mut ranges,
            &mut tail,
            6,
        ));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_row_text() {
    let path = "/home/user/projects/flamewm/src/search.rs";
    let mut out = String::new();
    harness::bench("finder_row_text", "current_reused", 1, || {
        out.clear();
        format::parent_for_display_into(black_box(path), "/home/user", &mut out);
        format::relative_time_into(NOW - 7200, NOW, &mut out);
        format::bytes_into(black_box(1_234_567), &mut out);
        black_box(out.len());
    });
    harness::bench("finder_row_text", "owned_strings", 1, || {
        black_box(format::parent_for_display(black_box(path), "/home/user"));
        black_box(format::relative_time(NOW - 7200, NOW));
        black_box(format::bytes(black_box(1_234_567)));
    });
    harness::bench("finder_row_text", "count_thousands", 1, || {
        black_box(format::count(black_box(1_234_567)));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_index_build() {
    for scale in SCALES {
        let rows = entries(scale);
        harness::bench("finder_index_build", "current_new", scale, || {
            black_box(Index::new(black_box(rows.clone()), false));
        });
        harness::bench("finder_index_build", "clone_input_only", scale, || {
            black_box(black_box(&rows).clone());
        });
    }
}
