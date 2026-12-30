//! Finder benchmarks: ranking per keystroke, query parsing, highlighting, row text, index build.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::hint::black_box;
use std::sync::Arc;

use crate::format;
use crate::index::{Entry, Index, RECENT_LIMIT};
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

type Row<'a> = (i64, Reverse<&'a str>, usize);
type Select = for<'a> fn(Vec<Row<'a>>) -> Vec<Row<'a>>;

fn pick_full_sort(mut all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    all.sort_unstable_by(|left, right| right.cmp(left));
    all.truncate(search::DISPLAY_LIMIT);
    all
}

fn pick_stable_sort(mut all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    all.sort_by(|left, right| right.cmp(left));
    all.truncate(search::DISPLAY_LIMIT);
    all
}

fn pick_select_nth(mut all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    if all.len() > search::DISPLAY_LIMIT {
        all.select_nth_unstable_by(search::DISPLAY_LIMIT, |left, right| right.cmp(left));
        all.truncate(search::DISPLAY_LIMIT);
    }
    pick_full_sort(all)
}

fn pick_min_heap(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let mut heap = BinaryHeap::with_capacity(search::DISPLAY_LIMIT + 1);
    for row in all {
        heap.push(Reverse(row));
        if heap.len() > search::DISPLAY_LIMIT {
            heap.pop();
        }
    }
    heap.into_sorted_vec()
        .into_iter()
        .map(|row| row.0)
        .collect()
}

fn pick_heapify_pop(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let mut heap = BinaryHeap::from(all);
    std::iter::from_fn(|| heap.pop())
        .take(search::DISPLAY_LIMIT)
        .collect()
}

fn pick_btree_set(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let mut set = BTreeSet::new();
    for row in all {
        set.insert(row);
        if set.len() > search::DISPLAY_LIMIT {
            set.pop_first();
        }
    }
    set.into_iter().rev().collect()
}

fn pick_sorted_insert(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let mut best: Vec<Row<'_>> = Vec::with_capacity(search::DISPLAY_LIMIT + 1);
    for row in all {
        let at = best.partition_point(|kept| *kept > row);
        if at < search::DISPLAY_LIMIT {
            best.insert(at, row);
            best.truncate(search::DISPLAY_LIMIT);
        }
    }
    best
}

fn pick_rolling_buffer(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let mut buffer = Vec::with_capacity(search::DISPLAY_LIMIT * 2);
    for row in all {
        buffer.push(row);
        if buffer.len() == search::DISPLAY_LIMIT * 2 {
            buffer = pick_select_nth(buffer);
        }
    }
    pick_full_sort(buffer)
}

fn pick_chunk_winners(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let winners = all
        .chunks(1024)
        .flat_map(|chunk| pick_select_nth(chunk.to_vec()))
        .collect();
    pick_full_sort(winners)
}

fn pick_score_buckets(all: Vec<Row<'_>>) -> Vec<Row<'_>> {
    let mut buckets: BTreeMap<i64, Vec<Row<'_>>> = BTreeMap::new();
    for row in all {
        buckets.entry(row.0).or_default().push(row);
    }
    let mut best = Vec::new();
    for (_, mut bucket) in buckets.into_iter().rev() {
        bucket.sort_unstable_by(|left, right| right.cmp(left));
        best.extend(bucket);
        if best.len() >= search::DISPLAY_LIMIT {
            break;
        }
    }
    best.truncate(search::DISPLAY_LIMIT);
    best
}

const SELECTS: [(&str, Select); 10] = [
    ("full_sort", pick_full_sort),
    ("stable_sort", pick_stable_sort),
    ("select_nth", pick_select_nth),
    ("min_heap", pick_min_heap),
    ("heapify_pop", pick_heapify_pop),
    ("btree_set", pick_btree_set),
    ("sorted_insert", pick_sorted_insert),
    ("rolling_buffer", pick_rolling_buffer),
    ("chunk_winners", pick_chunk_winners),
    ("score_buckets", pick_score_buckets),
];

fn scored<'a>(index: &'a Index, query: &Query, pool: Option<&[usize]>) -> Vec<Row<'a>> {
    let row = |at: usize| {
        let entry = &index.entries[at];
        search::score(entry, query, NOW).map(|score| (score, Reverse(&*entry.path), at))
    };
    match pool {
        Some(pool) => pool.iter().copied().filter_map(row).collect(),
        None => (0..index.entries.len()).filter_map(row).collect(),
    }
}

fn assert_selects(index: &Index, query: &Query, pool: Option<&[usize]>) {
    let Some(current) = search::rank_pool(index, query, NOW, pool, &|| false) else {
        panic!("ranking cancelled");
    };
    for (name, select) in SELECTS {
        let all = scored(index, query, pool);
        assert_eq!(all.len(), current.hits.total, "{name}");
        let indices: Vec<usize> = select(all).iter().map(|row| row.2).collect();
        assert_eq!(indices, current.hits.indices, "{name}");
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_rank() {
    for scale in SCALES {
        let index = Index::new(entries(scale), false);
        for (text, label) in [("e", "broad"), ("invoice", "narrow")] {
            let query = Query::parse(text, "/home/user");
            assert_selects(&index, &query, None);
            harness::bench("finder_rank", &format!("{label}_current"), scale, || {
                black_box(search::rank_pool(
                    black_box(&index),
                    &query,
                    NOW,
                    None,
                    &|| false,
                ));
            });
            for (name, select) in SELECTS {
                harness::bench("finder_rank", &format!("{label}_{name}"), scale, || {
                    black_box(select(scored(black_box(&index), &query, None)));
                });
            }
        }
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
        let narrowed = search::rank_pool(&index, &next, NOW, Some(&first.matches), &|| false);
        let full = search::rank_pool(&index, &next, NOW, None, &|| false);
        assert_eq!(
            narrowed.map(|ranked| ranked.hits),
            full.map(|ranked| ranked.hits)
        );
        assert_selects(&index, &next, Some(&first.matches));
        harness::bench("finder_narrowing", "current", scale, || {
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
        for (name, select) in SELECTS {
            harness::bench("finder_narrowing", name, scale, || {
                assert!(search::narrows(black_box(&previous), &next));
                black_box(select(scored(&index, &next, Some(&first.matches))));
            });
        }
    }
}

type Find = fn(&str, &str) -> Option<usize>;

fn find_std(hay: &str, needle: &str) -> Option<usize> {
    hay.find(needle)
}

fn find_windows(hay: &str, needle: &str) -> Option<usize> {
    hay.as_bytes()
        .windows(needle.len())
        .position(|window| window == needle.as_bytes())
}

fn find_match_indices(hay: &str, needle: &str) -> Option<usize> {
    hay.match_indices(needle).next().map(|(at, _)| at)
}

fn find_split_once(hay: &str, needle: &str) -> Option<usize> {
    hay.split_once(needle).map(|(before, _)| before.len())
}

fn find_char_indices(hay: &str, needle: &str) -> Option<usize> {
    hay.char_indices()
        .map(|(at, _)| at)
        .find(|&at| hay[at..].starts_with(needle))
}

fn find_first_byte(hay: &str, needle: &str) -> Option<usize> {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    let mut from = 0;
    while let Some(skip) = hay[from..].iter().position(|&byte| byte == needle[0]) {
        if hay[from + skip..].starts_with(needle) {
            return Some(from + skip);
        }
        from += skip + 1;
    }
    None
}

fn find_horspool(hay: &str, needle: &str) -> Option<usize> {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    let len = needle.len();
    let mut shift = [len; 256];
    for (at, &byte) in needle[..len - 1].iter().enumerate() {
        shift[usize::from(byte)] = len - 1 - at;
    }
    let mut at = 0;
    while at + len <= hay.len() {
        if &hay[at..at + len] == needle {
            return Some(at);
        }
        at += shift[usize::from(hay[at + len - 1])];
    }
    None
}

fn find_kmp(hay: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    let mut table = vec![0usize; needle.len()];
    let mut matched = 0;
    for at in 1..needle.len() {
        while matched > 0 && needle[at] != needle[matched] {
            matched = table[matched - 1];
        }
        matched += usize::from(needle[at] == needle[matched]);
        table[at] = matched;
    }
    matched = 0;
    for (at, &byte) in hay.as_bytes().iter().enumerate() {
        while matched > 0 && byte != needle[matched] {
            matched = table[matched - 1];
        }
        matched += usize::from(byte == needle[matched]);
        if matched == needle.len() {
            return Some(at + 1 - matched);
        }
    }
    None
}

fn find_shift_or(hay: &str, needle: &str) -> Option<usize> {
    let mut masks = [!0u64; 256];
    for (at, &byte) in needle.as_bytes().iter().enumerate() {
        masks[usize::from(byte)] &= !(1 << at);
    }
    let done = 1u64 << (needle.len() - 1);
    let mut state = !0u64;
    for (at, &byte) in hay.as_bytes().iter().enumerate() {
        state = (state << 1) | masks[usize::from(byte)];
        if state & done == 0 {
            return Some(at + 1 - needle.len());
        }
    }
    None
}

fn find_rolling_sum(hay: &str, needle: &str) -> Option<usize> {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    let len = needle.len();
    if hay.len() < len {
        return None;
    }
    let sum = |bytes: &[u8]| bytes.iter().map(|&byte| u32::from(byte)).sum::<u32>();
    let wanted = sum(needle);
    let mut have = sum(&hay[..len]);
    for at in 0..=hay.len() - len {
        if have == wanted && &hay[at..at + len] == needle {
            return Some(at);
        }
        if at + len < hay.len() {
            have = have + u32::from(hay[at + len]) - u32::from(hay[at]);
        }
    }
    None
}

const FINDS: [(&str, Find); 11] = [
    ("std_find", find_std),
    ("windows", find_windows),
    ("match_indices", find_match_indices),
    ("split_once", find_split_once),
    ("char_indices", find_char_indices),
    ("first_byte", find_first_byte),
    ("horspool", find_horspool),
    ("kmp", find_kmp),
    ("shift_or", find_shift_or),
    ("rolling_sum", find_rolling_sum),
    ("index_scan", |hay, needle| {
        (0..hay.len()).find(|&at| hay.as_bytes()[at..].starts_with(needle.as_bytes()))
    }),
];

/// `term_score` with a swappable substring search and a `position`-based fuzzy walk.
fn term_score_with(lower: &str, name_at: usize, term: &str, find: Find) -> Option<i64> {
    let name = lower.get(name_at..)?;
    if name == term {
        return Some(1000);
    }
    if name.starts_with(term) {
        let extra = (name.len() - term.len()).min(200);
        return Some(800 - extra as i64);
    }
    if let Some(pos) = find(name, term) {
        return Some(600 - pos.min(200) as i64);
    }
    if find(lower, term).is_some() {
        return Some(300);
    }
    if term.chars().count() < 3 {
        return None;
    }
    let mut chars = name.chars();
    let mut gap = 0;
    for wanted in term.chars() {
        gap += chars.position(|ch| ch == wanted)?;
    }
    Some(100 - gap.min(90) as i64)
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_term_score() {
    for scale in SCALES {
        let entries = entries(scale);
        for (term, label) in [
            ("inv", "fuzzy"),
            ("zq", "short_miss"),
            ("rpt", "subsequence"),
        ] {
            for (name, find) in FINDS {
                for entry in &entries {
                    assert_eq!(
                        term_score_with(&entry.lower, entry.name_at, term, find),
                        search::term_score(&entry.lower, entry.name_at, term),
                        "{name} {term}"
                    );
                }
            }
            harness::bench(
                "finder_term_score",
                &format!("{label}_current"),
                scale,
                || {
                    for entry in &entries {
                        black_box(search::term_score(
                            &entry.lower,
                            entry.name_at,
                            black_box(term),
                        ));
                    }
                },
            );
            for (name, find) in FINDS {
                harness::bench(
                    "finder_term_score",
                    &format!("{label}_{name}"),
                    scale,
                    || {
                        for entry in &entries {
                            black_box(term_score_with(
                                &entry.lower,
                                entry.name_at,
                                black_box(term),
                                find,
                            ));
                        }
                    },
                );
            }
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

type Key<'a> = (Reverse<i64>, &'a str, usize);
type Recent = fn(&[Entry]) -> Vec<usize>;

fn keys(rows: &[Entry]) -> impl Iterator<Item = Key<'_>> {
    rows.iter()
        .enumerate()
        .filter(|(_, entry)| !entry.is_dir)
        .map(|(at, entry)| (Reverse(entry.modified), &*entry.path, at))
}

fn positions(keys: Vec<Key<'_>>) -> Vec<usize> {
    keys.into_iter()
        .take(RECENT_LIMIT)
        .map(|key| key.2)
        .collect()
}

fn recent_full_sort(rows: &[Entry]) -> Vec<usize> {
    let mut all: Vec<_> = keys(rows).collect();
    all.sort_unstable();
    positions(all)
}

fn recent_stable_sort(rows: &[Entry]) -> Vec<usize> {
    let mut all: Vec<_> = keys(rows).collect();
    all.sort();
    positions(all)
}

fn recent_select_nth(rows: &[Entry]) -> Vec<usize> {
    let mut all: Vec<_> = keys(rows).collect();
    if all.len() > RECENT_LIMIT {
        all.select_nth_unstable(RECENT_LIMIT);
        all.truncate(RECENT_LIMIT);
    }
    all.sort_unstable();
    positions(all)
}

fn recent_max_heap(rows: &[Entry]) -> Vec<usize> {
    let mut heap = BinaryHeap::new();
    for key in keys(rows) {
        heap.push(key);
        if heap.len() > RECENT_LIMIT {
            heap.pop();
        }
    }
    positions(heap.into_sorted_vec())
}

fn recent_btree(rows: &[Entry]) -> Vec<usize> {
    let mut set = BTreeSet::new();
    for key in keys(rows) {
        set.insert(key);
        if set.len() > RECENT_LIMIT {
            set.pop_last();
        }
    }
    positions(set.into_iter().collect())
}

fn recent_sorted_insert(rows: &[Entry]) -> Vec<usize> {
    let mut best = Vec::with_capacity(RECENT_LIMIT + 1);
    for key in keys(rows) {
        let at = best.partition_point(|kept| *kept < key);
        if at < RECENT_LIMIT {
            best.insert(at, key);
            best.truncate(RECENT_LIMIT);
        }
    }
    positions(best)
}

fn recent_threshold(rows: &[Entry]) -> Vec<usize> {
    let mut buffer: Vec<Key<'_>> = Vec::with_capacity(RECENT_LIMIT * 4);
    let mut worst: Option<Key<'_>> = None;
    for key in keys(rows) {
        if worst.is_some_and(|worst| key > worst) {
            continue;
        }
        buffer.push(key);
        if buffer.len() == RECENT_LIMIT * 4 {
            buffer.sort_unstable();
            buffer.truncate(RECENT_LIMIT);
            worst = buffer.last().copied();
        }
    }
    buffer.sort_unstable();
    positions(buffer)
}

fn recent_btree_bulk(rows: &[Entry]) -> Vec<usize> {
    positions(keys(rows).collect::<BTreeSet<_>>().into_iter().collect())
}

fn recent_heapify(rows: &[Entry]) -> Vec<usize> {
    let mut heap: BinaryHeap<_> = keys(rows).map(Reverse).collect();
    std::iter::from_fn(|| heap.pop())
        .take(RECENT_LIMIT)
        .map(|key| key.0.2)
        .collect()
}

fn recent_chunk_winners(rows: &[Entry]) -> Vec<usize> {
    let all: Vec<_> = keys(rows).collect();
    let mut winners: Vec<_> = all
        .chunks(1024)
        .flat_map(|chunk| {
            let mut chunk = chunk.to_vec();
            chunk.sort_unstable();
            chunk.truncate(RECENT_LIMIT);
            chunk
        })
        .collect();
    winners.sort_unstable();
    positions(winners)
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_index_build() {
    let recents: [(&str, Recent); 10] = [
        ("full_sort", recent_full_sort),
        ("stable_sort", recent_stable_sort),
        ("select_nth", recent_select_nth),
        ("max_heap", recent_max_heap),
        ("btree_bounded", recent_btree),
        ("sorted_insert", recent_sorted_insert),
        ("threshold", recent_threshold),
        ("btree_bulk", recent_btree_bulk),
        ("heapify", recent_heapify),
        ("chunk_winners", recent_chunk_winners),
    ];
    // Path-to-position map plus the recent view, the two structures `Index::new` builds.
    let build = |rows: Vec<Entry>, recent: Recent| {
        let map: BTreeMap<Arc<str>, usize> = rows
            .iter()
            .enumerate()
            .map(|(at, entry)| (Arc::clone(&entry.path), at))
            .collect();
        let recent = recent(&rows);
        (rows, map, recent)
    };
    for scale in SCALES {
        let rows = entries(scale);
        let current = Index::new(rows.clone(), false);
        for (name, recent) in recents {
            let (built, map, recent) = build(rows.clone(), recent);
            assert_eq!(built, current.entries, "{name}");
            assert_eq!(map.len(), current.entries.len(), "{name}");
            assert_eq!(recent, current.recent, "{name}");
        }
        harness::bench("finder_index_build", "current", scale, || {
            black_box(Index::new(black_box(rows.clone()), false));
        });
        for (name, recent) in recents {
            harness::bench("finder_index_build", name, scale, || {
                black_box(build(black_box(rows.clone()), recent));
            });
        }
    }
}
