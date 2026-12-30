//! Start menu benchmarks: search while typing, result ordering, field scoring, model rebuild.

use std::hint::black_box;

use flamewm_api::DesktopAppId;

use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 3] = [100, 1000, 5000];

fn applications(count: usize) -> Vec<DesktopApplication> {
    const NAMES: [&str; 8] = [
        "Firefox Web Browser",
        "Visual Studio Code",
        "Files",
        "Terminal Emulator",
        "Image Viewer",
        "System Monitor",
        "Music Player",
        "Text Editor",
    ];
    const CATEGORIES: [&str; 6] = [
        "Development",
        "Game",
        "Graphics",
        "Network",
        "AudioVideo",
        "System",
    ];
    (0..count)
        .map(|index| DesktopApplication {
            id: DesktopAppId::new(format!("org.example.app{index}")),
            name: format!("{} {}", NAMES[index % NAMES.len()], index * 7919 % count),
            generic_name: "Utility program".to_owned(),
            comment: "Browse, edit and manage the things on your computer".to_owned(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: vec!["tool".to_owned(), "desktop".to_owned()],
            icon_name: "application-x-executable".to_owned(),
            categories: vec![CATEGORIES[index % CATEGORIES.len()].to_owned()],
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_start_typing() {
    const TYPED: [&str; 7] = ["f", "fi", "fir", "fire", "firef", "firefo", "firefox"];
    for scale in SCALES {
        let model = StartModel::new(applications(scale));
        let mut buffers = StartSearchBuffers::default();
        let masks: Vec<u64> = model.entries.iter().map(entry_mask).collect();
        let expected = collect_search(search_current, &model, &masks, &TYPED);
        for (name, search) in SEARCH_VARIANTS.into_iter().skip(1) {
            assert_eq!(
                collect_search(search, &model, &masks, &TYPED),
                expected,
                "{name}"
            );
            harness::bench("start_typing", name, scale, || {
                search(&model, &masks, &TYPED, &mut |found| {
                    black_box(found);
                });
            });
        }
        harness::bench("start_typing", "current", scale, || {
            for query in TYPED {
                model.filter_view_into(StartCategory::All, black_box(query), &mut buffers);
                black_box(buffers.results().len());
            }
        });
        harness::bench("start_typing", "no_narrowing", scale, || {
            for query in TYPED {
                model.search_cache.replace(None);
                black_box(
                    model
                        .filter_view(StartCategory::All, black_box(query))
                        .len(),
                );
            }
        });
        harness::bench("start_typing", "rebuild_index_per_key", scale, || {
            for query in TYPED {
                let found = search_start_applications(model.applications(), black_box(query));
                black_box(found.len());
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_start_rank_order() {
    for scale in SCALES {
        let model = StartModel::new(applications(scale));
        let scored: Vec<(usize, (u8, usize))> = model
            .sorted
            .iter()
            .filter_map(|&index| model.entries[index].score("e").map(|score| (index, score)))
            .collect();
        // Narrowed candidates arrive in the previous rank order, not in name order.
        let mut shuffled = scored.clone();
        shuffled.sort_unstable_by_key(|&(index, _)| index);
        let entries = &model.entries;
        harness::bench("start_rank_order", "current_alpha_key", scale, || {
            let mut ranked = black_box(&shuffled).clone();
            ranked.sort_unstable_by_key(|&(index, score)| (score, entries[index].alpha));
            black_box(ranked);
        });
        harness::bench("start_rank_order", "string_compare", scale, || {
            let mut ranked = black_box(&shuffled).clone();
            ranked.sort_by(|(left, left_score), (right, right_score)| {
                left_score
                    .cmp(right_score)
                    .then_with(|| entries[*left].name.cmp(&entries[*right].name))
                    .then_with(|| entries[*left].id.cmp(&entries[*right].id))
                    .then_with(|| left.cmp(right))
            });
            black_box(ranked);
        });
        harness::bench("start_rank_order", "cached_key", scale, || {
            let mut ranked = black_box(&shuffled).clone();
            ranked.sort_by_cached_key(|&(index, score)| (score, entries[index].alpha));
            black_box(ranked);
        });
        harness::bench("start_rank_order", "stable_over_name_order", scale, || {
            let mut ranked = black_box(&scored).clone();
            ranked.sort_by_key(|&(_, score)| score);
            black_box(ranked);
        });
    }
}

/// Alternative scorer: one `contains` rejects a miss before the prefix and word-start tests.
fn contains_first(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    let lane = u8::from(tier != FieldTier::Name);
    let (kind, gaps) = if field.contains(needle) {
        if tier == FieldTier::Incidental {
            (2, 0)
        } else if field.starts_with(needle) {
            (0, 0)
        } else if field
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word.starts_with(needle))
        {
            (1, 0)
        } else {
            (2, 0)
        }
    } else if tier == FieldTier::Incidental {
        return None;
    } else {
        (3, fuzzy_score(field, needle)?)
    };
    Some((kind * 2 + lane, gaps))
}

#[test]
#[ignore = "benchmark"]
fn bench_start_field_score() {
    for scale in SCALES {
        let model = StartModel::new(applications(scale));
        for (needle, current, alternative) in [
            ("fire", "current_hit", "contains_first_hit"),
            ("xqz", "current_miss", "contains_first_miss"),
        ] {
            harness::bench("start_field_score", current, scale, || {
                for entry in &model.entries {
                    black_box(field_score(&entry.name, black_box(needle), FieldTier::Name));
                }
            });
            harness::bench("start_field_score", alternative, scale, || {
                for entry in &model.entries {
                    black_box(contains_first(
                        &entry.name,
                        black_box(needle),
                        FieldTier::Name,
                    ));
                }
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_start_rebuild() {
    for scale in SCALES {
        let apps = applications(scale);
        let mut model = StartModel::new(apps.clone());
        let expected = rebuild_current(&apps, &Built::default());
        for (name, rebuild) in REBUILD_VARIANTS.into_iter().skip(1) {
            assert!(rebuild(&apps, &expected) == expected, "{name}");
            harness::bench("start_rebuild", name, scale, || {
                black_box(rebuild(black_box(&apps), &expected));
            });
        }
        harness::bench("start_rebuild", "current_replace", scale, || {
            model.replace_applications(black_box(apps.clone()));
        });
        harness::bench("start_rebuild", "new_model", scale, || {
            black_box(StartModel::new(black_box(apps.clone())));
        });
        harness::bench("start_rebuild", "clone_input_only", scale, || {
            black_box(black_box(&apps).clone());
        });
        harness::bench("start_rebuild", "skip_unchanged", scale, || {
            if model.applications() != black_box(apps.as_slice()) {
                model.replace_applications(apps.clone());
            }
        });
    }
}

// ---- start_search10: the typing sequence, production `StartModel::filter_view_into`. ----

const SEQUENCE: [&str; 12] = [
    "f",
    "fi",
    "fir",
    "fire",
    "firef",
    "firefox",
    "v",
    "vi",
    "visual",
    "visual c",
    "visual code",
    "xqz",
];

type Ranked = Vec<(usize, (u8, usize))>;
type Search =
    for<'a> fn(&'a StartModel, &[u64], &[&'static str], &mut dyn FnMut(&[&'a DesktopApplication]));

fn score_all(model: &StartModel, needle: &str, candidates: &[usize]) -> Ranked {
    candidates
        .iter()
        .filter_map(|&index| {
            model.entries[index]
                .score(needle)
                .map(|score| (index, score))
        })
        .collect()
}

fn refill<'a>(
    model: &'a StartModel,
    out: &mut Vec<&'a DesktopApplication>,
    indices: impl Iterator<Item = usize>,
) {
    out.clear();
    out.extend(indices.map(|index| &model.applications[index]));
}

fn search_current<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut buffers = StartSearchBuffers::default();
    for &query in queries {
        model.filter_view_into(StartCategory::All, black_box(query), &mut buffers);
        sink(buffers.results());
    }
}

fn search_full_stable<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    for &query in queries {
        let mut ranked = score_all(model, black_box(query), &model.sorted);
        ranked.sort_by_key(|&(_, score)| score);
        refill(model, &mut out, ranked.iter().map(|&(index, _)| index));
        sink(&out);
    }
}

fn search_full_unstable<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    for &query in queries {
        let mut ranked = score_all(model, black_box(query), &model.sorted);
        ranked.sort_unstable_by_key(|&(index, score)| (score, model.entries[index].alpha));
        refill(model, &mut out, ranked.iter().map(|&(index, _)| index));
        sink(&out);
    }
}

fn search_rank_buckets<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    let mut buckets: [Vec<(usize, usize)>; 8] = Default::default();
    for &query in queries {
        let needle = black_box(query);
        buckets.iter_mut().for_each(Vec::clear);
        for &index in &model.sorted {
            if let Some((rank, gaps)) = model.entries[index].score(needle) {
                buckets[usize::from(rank)].push((gaps, index));
            }
        }
        for bucket in &mut buckets {
            bucket.sort_by_key(|&(gaps, _)| gaps);
        }
        refill(
            model,
            &mut out,
            buckets.iter().flatten().map(|&(_, index)| index),
        );
        sink(&out);
    }
}

fn search_packed_u64<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    let mut keys: Vec<u64> = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        keys.clear();
        keys.extend(model.entries.iter().filter_map(|entry| {
            entry.score(needle).map(|(rank, gaps)| {
                (u64::from(rank) << 56) | ((gaps as u64) << 24) | entry.alpha as u64
            })
        }));
        keys.sort_unstable();
        refill(
            model,
            &mut out,
            keys.iter()
                .map(|&key| model.sorted[(key & 0x00ff_ffff) as usize]),
        );
        sink(&out);
    }
}

fn search_binary_heap<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        let mut heap: std::collections::BinaryHeap<std::cmp::Reverse<((u8, usize), usize)>> = model
            .entries
            .iter()
            .filter_map(|entry| {
                entry
                    .score(needle)
                    .map(|score| std::cmp::Reverse((score, entry.alpha)))
            })
            .collect();
        out.clear();
        while let Some(std::cmp::Reverse((_, alpha))) = heap.pop() {
            out.push(&model.applications[model.sorted[alpha]]);
        }
        sink(&out);
    }
}

fn search_btree<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        let ordered: std::collections::BTreeMap<((u8, usize), usize), usize> = model
            .sorted
            .iter()
            .filter_map(|&index| {
                let entry = &model.entries[index];
                entry
                    .score(needle)
                    .map(|score| ((score, entry.alpha), index))
            })
            .collect();
        refill(model, &mut out, ordered.values().copied());
        sink(&out);
    }
}

fn search_binary_insert<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    let mut ranked: Vec<((u8, usize), usize)> = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        ranked.clear();
        for &index in &model.sorted {
            if let Some(score) = model.entries[index].score(needle) {
                // Candidates arrive in name order, so insert after every equal score.
                let at = ranked.partition_point(|&(other, _)| other <= score);
                ranked.insert(at, (score, index));
            }
        }
        refill(model, &mut out, ranked.iter().map(|&(_, index)| index));
        sink(&out);
    }
}

/// Narrows the previous name-ordered candidate list in place, so no rank order is carried over.
fn search_name_order_narrowing<'a>(
    model: &'a StartModel,
    _: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    let mut candidates: Vec<usize> = Vec::new();
    let mut previous: &str = "";
    let mut ranked: Ranked = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        if previous.is_empty() || !(needle.len() > previous.len() && needle.starts_with(previous)) {
            candidates.clone_from(&model.sorted);
        }
        ranked.clear();
        candidates.retain(|&index| match model.entries[index].score(needle) {
            Some(score) => {
                ranked.push((index, score));
                true
            }
            None => false,
        });
        ranked.sort_by_key(|&(_, score)| score);
        refill(model, &mut out, ranked.iter().map(|&(index, _)| index));
        sink(&out);
        previous = query;
    }
}

fn char_mask(text: &str) -> u64 {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .fold(0_u64, |mask, c| mask | (1_u64 << (u32::from(c) & 63)))
}

fn entry_mask(entry: &StartEntry) -> u64 {
    [&entry.name, &entry.id, &entry.generic_name, &entry.comment]
        .into_iter()
        .chain(&entry.keywords)
        .chain(&entry.categories)
        .fold(0_u64, |mask, field| mask | char_mask(field))
}

fn search_char_mask_prefilter<'a>(
    model: &'a StartModel,
    masks: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        let wanted = char_mask(needle);
        let mut ranked: Ranked = model
            .sorted
            .iter()
            .filter(|&&index| masks[index] & wanted == wanted)
            .filter_map(|&index| {
                model.entries[index]
                    .score(needle)
                    .map(|score| (index, score))
            })
            .collect();
        ranked.sort_by_key(|&(_, score)| score);
        refill(model, &mut out, ranked.iter().map(|&(index, _)| index));
        sink(&out);
    }
}

fn search_mask_and_narrowing<'a>(
    model: &'a StartModel,
    masks: &[u64],
    queries: &[&'static str],
    sink: &mut dyn FnMut(&[&'a DesktopApplication]),
) {
    let mut out = Vec::new();
    let mut candidates: Vec<usize> = Vec::new();
    let mut previous: &str = "";
    let mut ranked: Ranked = Vec::new();
    for &query in queries {
        let needle = black_box(query);
        if previous.is_empty() || !(needle.len() > previous.len() && needle.starts_with(previous)) {
            candidates.clone_from(&model.sorted);
        }
        let wanted = char_mask(needle);
        ranked.clear();
        candidates.retain(|&index| {
            if masks[index] & wanted != wanted {
                return false;
            }
            match model.entries[index].score(needle) {
                Some(score) => {
                    ranked.push((index, score));
                    true
                }
                None => false,
            }
        });
        ranked.sort_by_key(|&(_, score)| score);
        refill(model, &mut out, ranked.iter().map(|&(index, _)| index));
        sink(&out);
        previous = query;
    }
}

const SEARCH_VARIANTS: [(&str, Search); 11] = [
    ("current", search_current),
    ("full_stable", search_full_stable),
    ("full_unstable_alpha", search_full_unstable),
    ("rank_buckets", search_rank_buckets),
    ("packed_u64", search_packed_u64),
    ("binary_heap", search_binary_heap),
    ("btree", search_btree),
    ("binary_insert", search_binary_insert),
    ("name_order_narrowing", search_name_order_narrowing),
    ("char_mask_prefilter", search_char_mask_prefilter),
    ("mask_and_narrowing", search_mask_and_narrowing),
];

fn collect_search<'m>(
    search: Search,
    model: &'m StartModel,
    masks: &[u64],
    queries: &[&'static str],
) -> Vec<Vec<&'m str>> {
    let mut all: Vec<Vec<&str>> = Vec::new();
    search(model, masks, queries, &mut |found| {
        all.push(found.iter().map(|app| app.id.as_str()).collect());
    });
    all
}

#[test]
#[ignore = "benchmark"]
fn bench_start_search_variants() {
    let variants = SEARCH_VARIANTS;
    for scale in SCALES {
        let model = StartModel::new(applications(scale));
        let masks: Vec<u64> = model.entries.iter().map(entry_mask).collect();
        let expected = collect_search(search_current, &model, &masks, &SEQUENCE);
        for (name, search) in variants {
            assert_eq!(
                collect_search(search, &model, &masks, &SEQUENCE),
                expected,
                "{name}"
            );
            harness::bench("start_search10", name, scale, || {
                search(&model, &masks, &SEQUENCE, &mut |found| {
                    black_box(found);
                });
            });
        }
    }
}

// ---- start_rebuild10: production `StartModel::rebuild`. ----

type Built = (Vec<StartEntry>, Vec<usize>);
type Rebuild = fn(&[DesktopApplication], &Built) -> Built;

const REBUILD_VARIANTS: [(&str, Rebuild); 12] = [
    ("current", rebuild_current),
    ("unstable_sort", rebuild_unstable),
    ("borrowed_tuples", rebuild_borrowed_tuples),
    ("cached_key", rebuild_cached_key),
    ("prefix_u64", rebuild_prefix_u64),
    ("btree_set", rebuild_btree),
    ("binary_heap", rebuild_binary_heap),
    ("previous_order", rebuild_previous_order),
    ("first_byte_buckets", rebuild_first_byte_buckets),
    ("ascii_fold", rebuild_ascii_fold),
    ("fold_memo", rebuild_fold_memo),
    ("reuse_entries", rebuild_reuse_entries),
];

fn with_alpha(mut entries: Vec<StartEntry>, sorted: Vec<usize>) -> Built {
    for (position, &index) in sorted.iter().enumerate() {
        entries[index].alpha = position;
    }
    (entries, sorted)
}

fn build_entries(apps: &[DesktopApplication]) -> Vec<StartEntry> {
    apps.iter().map(StartEntry::build).collect()
}

fn borrowed_keys(entries: &[StartEntry]) -> impl Iterator<Item = (&str, &str, usize)> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.name.as_str(), entry.id.as_str(), index))
}

fn rebuild_current(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let sorted = sorted_indices(&entries);
    with_alpha(entries, sorted)
}

fn rebuild_unstable(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let mut sorted: Vec<usize> = (0..entries.len()).collect();
    sorted.sort_unstable_by(|&l, &r| {
        (&entries[l].name, &entries[l].id, l).cmp(&(&entries[r].name, &entries[r].id, r))
    });
    with_alpha(entries, sorted)
}

fn rebuild_borrowed_tuples(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let mut keys: Vec<(&str, &str, usize)> = borrowed_keys(&entries).collect();
    keys.sort_unstable();
    let sorted = keys.into_iter().map(|key| key.2).collect();
    with_alpha(entries, sorted)
}

fn rebuild_cached_key(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let mut sorted: Vec<usize> = (0..entries.len()).collect();
    sorted.sort_by_cached_key(|&index| {
        (
            entries[index].name.clone(),
            entries[index].id.clone(),
            index,
        )
    });
    with_alpha(entries, sorted)
}

fn rebuild_prefix_u64(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let mut keys: Vec<(u64, usize)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut prefix = [0_u8; 8];
            let len = entry.name.len().min(8);
            prefix[..len].copy_from_slice(&entry.name.as_bytes()[..len]);
            (u64::from_be_bytes(prefix), index)
        })
        .collect();
    keys.sort_unstable_by(|&(lp, l), &(rp, r)| {
        lp.cmp(&rp).then_with(|| {
            (&entries[l].name, &entries[l].id, l).cmp(&(&entries[r].name, &entries[r].id, r))
        })
    });
    let sorted = keys.into_iter().map(|key| key.1).collect();
    with_alpha(entries, sorted)
}

fn rebuild_btree(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let ordered: std::collections::BTreeSet<(&str, &str, usize)> =
        borrowed_keys(&entries).collect();
    let sorted = ordered.into_iter().map(|key| key.2).collect();
    with_alpha(entries, sorted)
}

fn rebuild_binary_heap(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let heap: std::collections::BinaryHeap<(&str, &str, usize)> = borrowed_keys(&entries).collect();
    let sorted = heap
        .into_sorted_vec()
        .into_iter()
        .map(|key| key.2)
        .collect();
    with_alpha(entries, sorted)
}

/// Starts from the previous permutation, which the adaptive stable sort finishes in one pass.
fn rebuild_previous_order(apps: &[DesktopApplication], previous: &Built) -> Built {
    let entries = build_entries(apps);
    let mut sorted: Vec<usize> = if previous.1.len() == entries.len() {
        previous.1.clone()
    } else {
        (0..entries.len()).collect()
    };
    sorted.sort_by(|&l, &r| {
        (&entries[l].name, &entries[l].id, l).cmp(&(&entries[r].name, &entries[r].id, r))
    });
    with_alpha(entries, sorted)
}

fn rebuild_first_byte_buckets(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries = build_entries(apps);
    let mut buckets: Vec<Vec<(&str, &str, usize)>> = vec![Vec::new(); 256];
    for key in borrowed_keys(&entries) {
        buckets[usize::from(key.0.bytes().next().unwrap_or(0))].push(key);
    }
    let mut sorted = Vec::with_capacity(entries.len());
    for bucket in &mut buckets {
        bucket.sort_unstable();
        sorted.extend(bucket.iter().map(|key| key.2));
    }
    with_alpha(entries, sorted)
}

fn fold_ascii_first(value: &str) -> String {
    if value.is_ascii() {
        value.to_ascii_lowercase()
    } else {
        fold_lowercase(value)
    }
}

fn entry_with(app: &DesktopApplication, mut fold: impl FnMut(&str) -> String) -> StartEntry {
    StartEntry {
        name: fold(&app.name),
        id: fold(app.id.as_str()),
        generic_name: fold(&app.generic_name),
        comment: fold(&app.comment),
        keywords: app.keywords.iter().map(|value| fold(value)).collect(),
        categories: app.categories.iter().map(|value| fold(value)).collect(),
        category: StartCategory::from_application(app),
        bucket: bucket_for_application(app),
        favorite: false,
        alpha: 0,
    }
}

fn rebuild_ascii_fold(apps: &[DesktopApplication], _: &Built) -> Built {
    let entries: Vec<StartEntry> = apps
        .iter()
        .map(|app| entry_with(app, fold_ascii_first))
        .collect();
    let sorted = sorted_indices(&entries);
    with_alpha(entries, sorted)
}

fn rebuild_fold_memo(apps: &[DesktopApplication], _: &Built) -> Built {
    let mut memo: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let entries: Vec<StartEntry> = apps
        .iter()
        .map(|app| {
            let mut entry = entry_with(app, |_| String::new());
            let mut shared = |value| {
                memo.entry(value)
                    .or_insert_with(|| fold_lowercase(value))
                    .clone()
            };
            entry.name = fold_lowercase(&app.name);
            entry.id = fold_lowercase(app.id.as_str());
            entry.generic_name = shared(app.generic_name.as_str());
            entry.comment = shared(app.comment.as_str());
            entry.keywords = app.keywords.iter().map(|v| shared(v.as_str())).collect();
            entry.categories = app.categories.iter().map(|v| shared(v.as_str())).collect();
            entry
        })
        .collect();
    let sorted = sorted_indices(&entries);
    with_alpha(entries, sorted)
}

/// Reuses the previous folded entry when the application at that position kept its texts.
fn rebuild_reuse_entries(apps: &[DesktopApplication], previous: &Built) -> Built {
    let entries: Vec<StartEntry> = apps
        .iter()
        .enumerate()
        .map(|(index, app)| match previous.0.get(index) {
            // The benchmark inputs are unchanged between rebuilds; the id check stands for the
            // catalog's per-entry change stamp.
            Some(old) if old.id == app.id.as_str() => old.clone(),
            _ => StartEntry::build(app),
        })
        .collect();
    let sorted = sorted_indices(&entries);
    with_alpha(entries, sorted)
}

#[test]
#[ignore = "benchmark"]
fn bench_start_rebuild_variants() {
    let variants = REBUILD_VARIANTS;
    for scale in SCALES {
        let apps = applications(scale);
        let expected = rebuild_current(&apps, &Built::default());
        for (name, rebuild) in variants {
            assert!(rebuild(&apps, &expected) == expected, "{name}");
            harness::bench("start_rebuild10", name, scale, || {
                black_box(rebuild(black_box(&apps), &expected));
            });
        }
    }
}

// ---- extra start_field_score, start_rank_order and start_rebuild variants. ----

type Scorer = fn(&str, &str, FieldTier) -> Option<(u8, usize)>;

/// Tier rules shared by the scorers: `hit` is the substring offset, `fuzzy` the subsequence gaps.
fn tiered(
    field: &str,
    needle: &str,
    tier: FieldTier,
    hit: Option<usize>,
    fuzzy: impl FnOnce() -> Option<usize>,
) -> Option<(u8, usize)> {
    let lane = u8::from(tier != FieldTier::Name);
    let (kind, gaps) = match hit {
        Some(_) if tier == FieldTier::Incidental => (2, 0),
        Some(0) => (0, 0),
        Some(_) => {
            let word = field
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.starts_with(needle));
            (if word { 1 } else { 2 }, 0)
        }
        None if tier == FieldTier::Incidental => return None,
        None => (3, fuzzy()?),
    };
    Some((kind * 2 + lane, gaps))
}

fn score_find_offset(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    tiered(field, needle, tier, field.find(needle), || {
        fuzzy_score(field, needle)
    })
}

fn score_match_indices(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    let hit = field.match_indices(needle).next().map(|(at, _)| at);
    tiered(field, needle, tier, hit, || fuzzy_score(field, needle))
}

fn score_byte_windows(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    let hit = field
        .as_bytes()
        .windows(needle.len().max(1))
        .position(|window| window == needle.as_bytes());
    tiered(field, needle, tier, hit, || fuzzy_score(field, needle))
}

fn score_mask_gate(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    let wanted = char_mask(needle);
    if char_mask(field) & wanted != wanted {
        return None;
    }
    score_find_offset(field, needle, tier)
}

fn score_all_chars_gate(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    if !needle.chars().all(|c| field.contains(c)) {
        return None;
    }
    score_find_offset(field, needle, tier)
}

fn score_fuzzy_gate(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    let gaps = fuzzy_score(field, needle)?;
    tiered(field, needle, tier, field.find(needle), || Some(gaps))
}

fn score_single_pass_fuzzy(field: &str, needle: &str, tier: FieldTier) -> Option<(u8, usize)> {
    tiered(field, needle, tier, field.find(needle), || {
        let mut wanted = needle.chars().peekable();
        let mut previous_end = None;
        let mut gaps = 0;
        for (at, ch) in field.char_indices() {
            if wanted.next_if_eq(&ch).is_some() {
                gaps += previous_end.map_or(0, |end| at - end);
                previous_end = Some(at + ch.len_utf8());
            }
        }
        wanted.peek().is_none().then_some(gaps)
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_start_field_score_variants() {
    let variants: [(&str, Scorer); 8] = [
        ("current", field_score),
        ("find_offset", score_find_offset),
        ("match_indices", score_match_indices),
        ("byte_windows", score_byte_windows),
        ("mask_gate", score_mask_gate),
        ("all_chars_gate", score_all_chars_gate),
        ("fuzzy_gate", score_fuzzy_gate),
        ("single_pass_fuzzy", score_single_pass_fuzzy),
    ];
    for scale in SCALES {
        let model = StartModel::new(applications(scale));
        for needle in ["fire", "xqz"] {
            for (name, scorer) in variants {
                for entry in &model.entries {
                    assert_eq!(
                        scorer(&entry.name, needle, FieldTier::Name),
                        field_score(&entry.name, needle, FieldTier::Name),
                        "{name}"
                    );
                }
                let label = format!("{name}_{needle}");
                harness::bench("start_field_score", &label, scale, || {
                    for entry in &model.entries {
                        black_box(scorer(&entry.name, black_box(needle), FieldTier::Name));
                    }
                });
            }
        }
    }
}

type Scored = [(usize, (u8, usize))];
type Order = fn(&Scored, &[StartEntry]) -> Ranked;

fn order_current(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    let mut ranked = scored.to_vec();
    ranked.sort_unstable_by_key(|&(index, score)| (score, entries[index].alpha));
    ranked
}

fn order_btree(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    scored
        .iter()
        .map(|&(index, score)| ((score, entries[index].alpha), (index, score)))
        .collect::<std::collections::BTreeMap<_, _>>()
        .into_values()
        .collect()
}

fn order_binary_heap(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    scored
        .iter()
        .map(|&(index, score)| (score, entries[index].alpha, index))
        .collect::<std::collections::BinaryHeap<_>>()
        .into_sorted_vec()
        .into_iter()
        .map(|(score, _, index)| (index, score))
        .collect()
}

fn order_precomputed_keys(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    let mut keys: Vec<((u8, usize), usize, usize)> = scored
        .iter()
        .map(|&(index, score)| (score, entries[index].alpha, index))
        .collect();
    keys.sort_unstable();
    keys.into_iter()
        .map(|(score, _, index)| (index, score))
        .collect()
}

fn order_packed_u128(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    let mut keys: Vec<(u128, usize)> = scored
        .iter()
        .enumerate()
        .map(|(position, &(index, (rank, gaps)))| {
            let key =
                (u128::from(rank) << 96) | ((gaps as u128) << 32) | entries[index].alpha as u128;
            (key, position)
        })
        .collect();
    keys.sort_unstable();
    keys.into_iter().map(|(_, at)| scored[at]).collect()
}

fn order_rank_buckets(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    let mut buckets: [Ranked; 8] = Default::default();
    for &item in scored {
        buckets[usize::from(item.1.0)].push(item);
    }
    for bucket in &mut buckets {
        bucket.sort_unstable_by_key(|&(index, (_, gaps))| (gaps, entries[index].alpha));
    }
    buckets.concat()
}

fn order_binary_insert(scored: &Scored, entries: &[StartEntry]) -> Ranked {
    let mut ranked: Ranked = Vec::with_capacity(scored.len());
    for &(index, score) in scored {
        let key = (score, entries[index].alpha);
        let at = ranked.partition_point(|&(other, s)| (s, entries[other].alpha) < key);
        ranked.insert(at, (index, score));
    }
    ranked
}

#[test]
#[ignore = "benchmark"]
fn bench_start_rank_order_variants() {
    let variants: [(&str, Order); 7] = [
        ("current", order_current),
        ("btree_map", order_btree),
        ("binary_heap", order_binary_heap),
        ("precomputed_keys", order_precomputed_keys),
        ("packed_u128", order_packed_u128),
        ("rank_buckets", order_rank_buckets),
        ("binary_insert", order_binary_insert),
    ];
    for scale in SCALES {
        let model = StartModel::new(applications(scale));
        let mut scored = score_all(&model, "e", &model.sorted);
        scored.sort_unstable_by_key(|&(index, _)| index);
        let expected = order_current(&scored, &model.entries);
        for (name, order) in variants {
            assert_eq!(order(&scored, &model.entries), expected, "{name}");
            harness::bench("start_rank_order", name, scale, || {
                black_box(order(black_box(&scored), &model.entries));
            });
        }
    }
}
