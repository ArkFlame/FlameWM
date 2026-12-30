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

type Ranges = fn(&str, &[String]) -> Vec<(usize, usize)>;

fn live(terms: &[String]) -> impl Iterator<Item = &str> {
    terms.iter().map(String::as_str).filter(|t| !t.is_empty())
}

/// Every non-overlapping occurrence of every term, unsorted.
fn hits(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let lower = name.to_ascii_lowercase();
    live(terms)
        .flat_map(|term| {
            lower
                .match_indices(term)
                .map(|(at, found)| (at, at + found.len()))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn merge(sorted: impl IntoIterator<Item = (usize, usize)>) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (start, end) in sorted {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

fn mask_runs(len: usize, is_set: impl Fn(usize) -> bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for at in 0..=len {
        let set = at < len && is_set(at);
        match (start, set) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                out.push((from, at));
                start = None;
            }
            _ => {}
        }
    }
    out
}

fn ranges_match_sort(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut all = hits(name, terms);
    all.sort_unstable();
    merge(all)
}

fn ranges_bool_mask(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut mask = vec![false; name.len()];
    for (start, end) in hits(name, terms) {
        mask[start..end].fill(true);
    }
    mask_runs(name.len(), |at| mask[at])
}

/// Names of at most 64 bytes.
fn ranges_bit_mask(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mask = hits(name, terms)
        .into_iter()
        .fold(0u64, |mask, (start, end)| {
            mask | ((u64::MAX >> (64 - (end - start))) << start)
        });
    mask_runs(name.len(), |at| mask >> at & 1 == 1)
}

fn ranges_diff_array(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut diff = vec![0i32; name.len() + 1];
    for (start, end) in hits(name, terms) {
        diff[start] += 1;
        diff[end] -= 1;
    }
    let mut depth = 0;
    let covered: Vec<bool> = diff
        .iter()
        .map(|step| {
            depth += step;
            depth > 0
        })
        .collect();
    mask_runs(name.len(), |at| covered[at])
}

fn ranges_btree(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut map = BTreeMap::new();
    for (start, end) in hits(name, terms) {
        let kept = map.entry(start).or_insert(end);
        *kept = end.max(*kept);
    }
    merge(map)
}

fn ranges_heap(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut heap: BinaryHeap<_> = hits(name, terms).into_iter().map(Reverse).collect();
    merge(std::iter::from_fn(|| heap.pop().map(|hit| hit.0)))
}

fn ranges_window_scan(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut all = Vec::new();
    for term in live(terms) {
        let mut next = 0;
        for (at, window) in name.as_bytes().windows(term.len()).enumerate() {
            if at >= next && window.eq_ignore_ascii_case(term.as_bytes()) {
                next = at + term.len();
                all.push((at, next));
            }
        }
    }
    all.sort_unstable();
    merge(all)
}

fn ranges_sorted_insert(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut all: Vec<(usize, usize)> = Vec::new();
    for hit in hits(name, terms) {
        let at = all.partition_point(|kept| *kept < hit);
        all.insert(at, hit);
    }
    merge(all)
}

fn ranges_event_sweep(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut events: Vec<(usize, i32)> = hits(name, terms)
        .into_iter()
        .flat_map(|(start, end)| [(start, -1), (end, 1)])
        .collect();
    // Opens sort before closes at the same position, so touching ranges join.
    events.sort_unstable();
    let (mut depth, mut from) = (0, 0);
    let mut out = Vec::new();
    for (at, kind) in events {
        if kind < 0 {
            if depth == 0 {
                from = at;
            }
            depth += 1;
        } else {
            depth -= 1;
            if depth == 0 {
                out.push((from, at));
            }
        }
    }
    out
}

fn ranges_absorb(name: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let mut set: Vec<(usize, usize)> = Vec::new();
    for (mut start, mut end) in hits(name, terms) {
        set.retain(|&(s, e)| {
            let touches = s <= end && start <= e;
            if touches {
                start = start.min(s);
                end = end.max(e);
            }
            !touches
        });
        set.push((start, end));
    }
    set.sort_unstable();
    set
}

const RANGES: [(&str, Ranges); 10] = [
    ("match_sort", ranges_match_sort),
    ("bool_mask", ranges_bool_mask),
    ("bit_mask", ranges_bit_mask),
    ("diff_array", ranges_diff_array),
    ("btree", ranges_btree),
    ("heap", ranges_heap),
    ("window_scan", ranges_window_scan),
    ("sorted_insert", ranges_sorted_insert),
    ("event_sweep", ranges_event_sweep),
    ("absorb", ranges_absorb),
];

/// Splits `name` at `ranges` into at most six pieces, folding the rest into the last.
fn pieces(name: &str, ranges: &[(usize, usize)]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut at = 0;
    for &(start, end) in ranges {
        if start > at {
            out.push((name[at..start].to_owned(), false));
        }
        out.push((name[start..end].to_owned(), true));
        at = end;
    }
    if at < name.len() {
        out.push((name[at..].to_owned(), false));
    }
    if out.len() > 6 {
        let rest: String = out.drain(5..).map(|piece| piece.0).collect();
        out.push((rest, false));
    }
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_finder_highlight_variants() {
    let terms = vec!["inv".to_owned(), "2026".to_owned()];
    let cases: [(&str, &[&str]); 5] = [
        ("Invoice-2026-final-invoice-copy.pdf", &["inv", "2026"]),
        ("aaaaa-inv.txt", &["aa", "a-i"]),
        ("abababab", &["ab", "ba", ""]),
        ("plain", &["zz"]),
        ("", &["a"]),
    ];
    for (name, words) in cases {
        let words: Vec<String> = words.iter().map(|&w| w.to_owned()).collect();
        let (mut lower, mut ranges, mut tail) = (String::new(), Vec::new(), String::new());
        let mut out = [Segment::EMPTY; 6];
        let count = search::segments_into(
            name,
            &words,
            &mut out,
            &mut lower,
            &mut ranges,
            &mut tail,
            6,
        );
        let current: Vec<(String, bool)> = out[..count]
            .iter()
            .map(|segment| (segment.text.to_owned(), segment.hit))
            .collect();
        for (label, find) in RANGES {
            assert_eq!(pieces(name, &find(name, &words)), current, "{label} {name}");
        }
    }
    let name = cases[0].0;
    for (label, find) in RANGES {
        harness::bench("finder_highlight", label, 1, || {
            black_box(pieces(name, &find(black_box(name), &terms)));
        });
    }
}

type Parsed = (Vec<String>, Vec<String>, Option<String>);
type Parse = fn(&str, &str) -> Parsed;

fn scope_of(folder: &str, home: &str) -> Option<String> {
    let folder = match folder.strip_prefix('~') {
        Some(rest) if home == "/" => format!("/{}", rest.trim_start_matches('/')),
        Some(rest) => format!("{}{rest}", home.trim_end_matches('/')),
        None => folder.to_owned(),
    };
    let trimmed = folder.trim_end_matches('/');
    if !trimmed.is_empty() {
        Some(trimmed.to_owned())
    } else if folder.is_empty() {
        None
    } else {
        Some("/".to_owned())
    }
}

fn keyword<'a>(token: &'a str, word: &str) -> Option<&'a str> {
    let (head, tail) = token.as_bytes().split_at_checked(word.len())?;
    head.eq_ignore_ascii_case(word.as_bytes())
        .then(|| &token[token.len() - tail.len()..])
}

fn feed(mut parsed: Parsed, token: &str, home: &str) -> Parsed {
    if let Some(ext) = keyword(token, "type:") {
        let ext = ext.trim_start_matches('.');
        if !ext.is_empty() {
            parsed.1.push(ext.to_lowercase());
        }
    } else if let Some(folder) = keyword(token, "in:") {
        if let Some(scope) = scope_of(folder, home) {
            parsed.2 = Some(scope);
        }
    } else if !token.is_empty() {
        parsed.0.push(token.to_lowercase());
    }
    parsed
}

fn parse_fold(input: &str, home: &str) -> Parsed {
    input
        .split_whitespace()
        .fold(Parsed::default(), |parsed, token| feed(parsed, token, home))
}

fn parse_split_predicate(input: &str, home: &str) -> Parsed {
    let mut parsed = Parsed::default();
    for token in input.split(char::is_whitespace).filter(|t| !t.is_empty()) {
        parsed = feed(parsed, token, home);
    }
    parsed
}

fn parse_char_indices(input: &str, home: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut start = 0;
    for (at, ch) in input.char_indices() {
        if ch.is_whitespace() {
            parsed = feed(parsed, &input[start..at], home);
            start = at + ch.len_utf8();
        }
    }
    feed(parsed, &input[start..], home)
}

fn parse_find_loop(input: &str, home: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut rest = input.trim_start();
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        parsed = feed(parsed, &rest[..end], home);
        rest = rest[end..].trim_start();
    }
    parsed
}

fn parse_reverse(input: &str, home: &str) -> Parsed {
    let tokens: Vec<&str> = input.split_whitespace().rev().collect();
    tokens
        .iter()
        .rev()
        .fold(Parsed::default(), |parsed, token| feed(parsed, token, home))
}

fn parse_char_buffer(input: &str, home: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut token = String::new();
    for ch in input.chars().chain([' ']) {
        if ch.is_whitespace() {
            parsed = feed(parsed, &token, home);
            token.clear();
        } else {
            token.push(ch);
        }
    }
    parsed
}

fn parse_three_passes(input: &str, home: &str) -> Parsed {
    let tokens = || input.split_whitespace();
    let terms = tokens()
        .filter(|t| keyword(t, "type:").is_none() && keyword(t, "in:").is_none())
        .map(str::to_lowercase)
        .collect();
    let types = tokens()
        .filter_map(|t| keyword(t, "type:"))
        .map(|ext| ext.trim_start_matches('.').to_lowercase())
        .filter(|ext| !ext.is_empty())
        .collect();
    let scope = tokens()
        .rev()
        .filter_map(|t| keyword(t, "in:"))
        .find_map(|folder| scope_of(folder, home));
    (terms, types, scope)
}

fn parse_partition(input: &str, home: &str) -> Parsed {
    let (filters, terms): (Vec<&str>, Vec<&str>) = input
        .split_whitespace()
        .partition(|t| keyword(t, "type:").is_some() || keyword(t, "in:").is_some());
    let mut parsed = filters
        .into_iter()
        .fold(Parsed::default(), |parsed, token| feed(parsed, token, home));
    parsed.0 = terms.into_iter().map(str::to_lowercase).collect();
    parsed
}

fn parse_split_colon(input: &str, home: &str) -> Parsed {
    let mut parsed = Parsed::default();
    for token in input.split_whitespace() {
        match token.split_once(':') {
            Some((head, ext)) if head.eq_ignore_ascii_case("type") => {
                let ext = ext.trim_start_matches('.');
                if !ext.is_empty() {
                    parsed.1.push(ext.to_lowercase());
                }
            }
            Some((head, folder)) if head.eq_ignore_ascii_case("in") => {
                parsed.2 = scope_of(folder, home).or(parsed.2);
            }
            _ => parsed.0.push(token.to_lowercase()),
        }
    }
    parsed
}

fn parse_lower_classify(input: &str, home: &str) -> Parsed {
    let mut parsed = Parsed::default();
    for token in input.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if let Some(ext) = lower.strip_prefix("type:") {
            let ext = token[token.len() - ext.len()..].trim_start_matches('.');
            if !ext.is_empty() {
                parsed.1.push(ext.to_lowercase());
            }
        } else if let Some(folder) = lower.strip_prefix("in:") {
            parsed.2 = scope_of(&token[token.len() - folder.len()..], home).or(parsed.2);
        } else {
            parsed.0.push(token.to_lowercase());
        }
    }
    parsed
}

const PARSES: [(&str, Parse); 10] = [
    ("fold", parse_fold),
    ("split_predicate", parse_split_predicate),
    ("char_indices", parse_char_indices),
    ("find_loop", parse_find_loop),
    ("reverse", parse_reverse),
    ("char_buffer", parse_char_buffer),
    ("three_passes", parse_three_passes),
    ("partition", parse_partition),
    ("split_colon", parse_split_colon),
    ("lower_classify", parse_lower_classify),
];

#[test]
#[ignore = "benchmark"]
fn bench_finder_query_parse_variants() {
    let cases = [
        "",
        "report",
        "report 2026 type:pdf in:~/Documents",
        "  TYPE:.PDF\tIn:/// in: type: Ünïcode  in:~",
        "in:/a/ in:b type:..tar.gz x:y",
    ];
    for home in ["/home/user", "/"] {
        for text in cases {
            let current = Query::parse(text, home);
            let current: Parsed = (current.terms, current.types, current.scope);
            for (name, parse) in PARSES {
                assert_eq!(parse(text, home), current, "{name} {text:?}");
            }
        }
    }
    for (scale, text) in [(1, cases[1]), (4, cases[2])] {
        for (name, parse) in PARSES {
            harness::bench("finder_query_parse", name, scale, || {
                black_box(parse(black_box(text), "/home/user"));
            });
        }
    }
}

/// `(path, modified, size)` to the concatenated parent, age and size of one row.
type RowText = fn(&str, i64, u64) -> String;

const HOME: &str = "/home/user";

fn parent(path: &str) -> String {
    format::parent_for_display(path, HOME)
}

fn age(modified: i64) -> String {
    format::relative_time(modified, NOW)
}

fn row_format(path: &str, modified: i64, size: u64) -> String {
    format!("{}{}{}", parent(path), age(modified), format::bytes(size))
}

fn row_concat(path: &str, modified: i64, size: u64) -> String {
    [parent(path), age(modified), format::bytes(size)].concat()
}

fn row_add(path: &str, modified: i64, size: u64) -> String {
    parent(path) + &age(modified) + &format::bytes(size)
}

fn row_presized(path: &str, modified: i64, size: u64) -> String {
    let mut out = String::with_capacity(path.len() + 24);
    format::parent_for_display_into(path, HOME, &mut out);
    format::relative_time_into(modified, NOW, &mut out);
    format::bytes_into(size, &mut out);
    out
}

fn row_strip_prefix(path: &str, modified: i64, size: u64) -> String {
    let dir = path.rfind('/').map_or("", |at| &path[..at]);
    let mut out = match dir.strip_prefix(HOME) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ if dir.is_empty() => "/".to_owned(),
        _ => dir.to_owned(),
    };
    format::relative_time_into(modified, NOW, &mut out);
    format::bytes_into(size, &mut out);
    out
}

fn row_insert_front(path: &str, modified: i64, size: u64) -> String {
    let mut out = format::bytes(size);
    out.insert_str(0, &age(modified));
    out.insert_str(0, &parent(path));
    out
}

fn row_chars(path: &str, modified: i64, size: u64) -> String {
    parent(path)
        .chars()
        .chain(age(modified).chars())
        .chain(format::bytes(size).chars())
        .collect()
}

fn row_bytes(path: &str, modified: i64, size: u64) -> String {
    let mut out = parent(path).into_bytes();
    out.extend_from_slice(age(modified).as_bytes());
    out.extend_from_slice(format::bytes(size).as_bytes());
    String::from_utf8(out).unwrap_or_default()
}

fn row_display(path: &str, modified: i64, size: u64) -> String {
    struct Text<'a>(&'a str, i64, u64);
    impl std::fmt::Display for Text<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&parent(self.0))?;
            f.write_str(&age(self.1))?;
            f.write_str(&format::bytes(self.2))
        }
    }
    Text(path, modified, size).to_string()
}

fn row_thread_buffer(path: &str, modified: i64, size: u64) -> String {
    thread_local! {
        static BUFFER: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    BUFFER.with_borrow_mut(|out| {
        out.clear();
        format::parent_for_display_into(path, HOME, out);
        format::relative_time_into(modified, NOW, out);
        format::bytes_into(size, out);
        out.clone()
    })
}

const ROW_TEXTS: [(&str, RowText); 10] = [
    ("format", row_format),
    ("concat", row_concat),
    ("add", row_add),
    ("presized", row_presized),
    ("strip_prefix", row_strip_prefix),
    ("insert_front", row_insert_front),
    ("chars", row_chars),
    ("bytes", row_bytes),
    ("display", row_display),
    ("thread_buffer", row_thread_buffer),
];

#[test]
#[ignore = "benchmark"]
fn bench_finder_row_text_variants() {
    let path = "/home/user/projects/flamewm/src/search.rs";
    for path in [
        path,
        "/home/user/a",
        "/home/username/a",
        "/a",
        "a",
        "/etc/x/y",
    ] {
        for modified in [0, NOW, NOW - 7200, NOW - 90 * 86_400, 86_400] {
            for size in [0, 512, 1536, 1_234_567, u64::MAX] {
                let mut current = String::new();
                format::parent_for_display_into(path, HOME, &mut current);
                format::relative_time_into(modified, NOW, &mut current);
                format::bytes_into(size, &mut current);
                for (name, row) in ROW_TEXTS {
                    assert_eq!(row(path, modified, size), current, "{name} {path}");
                }
            }
        }
    }
    for (name, row) in ROW_TEXTS {
        harness::bench("finder_row_text", name, 1, || {
            black_box(row(black_box(path), NOW - 7200, black_box(1_234_567)));
        });
    }
}
