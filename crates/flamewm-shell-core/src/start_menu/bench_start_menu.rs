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
