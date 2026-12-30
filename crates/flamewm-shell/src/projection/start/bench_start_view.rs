//! Start menu open and navigation benchmarks: category rail, slot window, row lookups.

use std::hint::black_box;

use super::*;
use flamewm_api::DesktopAppId;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 3] = [100, 1000, 5000];
const SLOTS: usize = 16;

fn model(count: usize) -> StartModel {
    // No games: the Games row is the worst case, one full scan that finds nothing.
    const CATEGORIES: [&str; 5] = ["Development", "Graphics", "Network", "AudioVideo", "System"];
    StartModel::new(
        (0..count)
            .map(|index| DesktopApplication {
                id: DesktopAppId::new(format!("org.example.app{index}")),
                name: format!("Application {index}"),
                generic_name: String::new(),
                comment: String::new(),
                startup_wm_class: String::new(),
                argv: Vec::new(),
                keywords: Vec::new(),
                icon_name: String::new(),
                categories: vec![CATEGORIES[index % CATEGORIES.len()].to_owned()],
            })
            .collect(),
    )
}

type RailScan = fn(&StartModel, &SessionCapabilities) -> Vec<StartCategory>;

/// Shared filter: bucket categories ask `present`, the rest keep the production rule.
fn rail_with(
    model: &StartModel,
    session: &SessionCapabilities,
    mut present: impl FnMut(StartBucket) -> bool,
) -> Vec<StartCategory> {
    PRESENTATION_CATEGORIES
        .iter()
        .map(|&(_, category)| category)
        .filter(|&category| match category_bucket(category) {
            Some(bucket) => present(bucket),
            None => start_category_visible(category, model, session),
        })
        .collect()
}

fn buckets(model: &StartModel) -> impl DoubleEndedIterator<Item = StartBucket> + '_ {
    (0..model.applications().len()).map(|index| model.bucket_at(index))
}

fn rail_bucket_at_any(model: &StartModel, session: &SessionCapabilities) -> Vec<StartCategory> {
    rail_with(model, session, |wanted| buckets(model).any(|b| b == wanted))
}

fn rail_reverse_scan(model: &StartModel, session: &SessionCapabilities) -> Vec<StartCategory> {
    rail_with(model, session, |wanted| {
        buckets(model).rev().any(|b| b == wanted)
    })
}

fn rail_full_count(model: &StartModel, session: &SessionCapabilities) -> Vec<StartCategory> {
    rail_with(model, session, |wanted| {
        buckets(model).filter(|&b| b == wanted).count() > 0
    })
}

fn rail_collect_buckets(model: &StartModel, session: &SessionCapabilities) -> Vec<StartCategory> {
    let all: Vec<StartBucket> = buckets(model).collect();
    rail_with(model, session, |wanted| all.contains(&wanted))
}

fn rail_distinct_single_pass(
    model: &StartModel,
    session: &SessionCapabilities,
) -> Vec<StartCategory> {
    let mut seen: Vec<StartBucket> = Vec::with_capacity(8);
    for bucket in buckets(model) {
        if !seen.contains(&bucket) {
            seen.push(bucket);
        }
    }
    rail_with(model, session, |wanted| seen.contains(&wanted))
}

/// One lazy cursor shared by every category: each app is read at most once.
fn rail_lazy_cursor(model: &StartModel, session: &SessionCapabilities) -> Vec<StartCategory> {
    let mut cursor = buckets(model);
    let mut seen: Vec<StartBucket> = Vec::with_capacity(8);
    rail_with(model, session, |wanted| {
        if seen.contains(&wanted) {
            return true;
        }
        for bucket in cursor.by_ref() {
            if !seen.contains(&bucket) {
                seen.push(bucket);
            }
            if bucket == wanted {
                return true;
            }
        }
        false
    })
}

fn rail_derive_from_apps(model: &StartModel, session: &SessionCapabilities) -> Vec<StartCategory> {
    rail_with(model, session, |wanted| {
        model
            .applications()
            .iter()
            .any(|app| bucket_for_application(app) == wanted)
    })
}

const RAIL_VARIANTS: [(&str, RailScan); 7] = [
    ("bucket_at_any", rail_bucket_at_any),
    ("reverse_scan", rail_reverse_scan),
    ("full_count", rail_full_count),
    ("collect_buckets", rail_collect_buckets),
    ("distinct_single_pass", rail_distinct_single_pass),
    ("lazy_shared_cursor", rail_lazy_cursor),
    ("derive_from_apps", rail_derive_from_apps),
];

#[test]
#[ignore = "benchmark"]
fn bench_start_category_rail() {
    let session = SessionCapabilities::default();
    for scale in SCALES {
        let model = model(scale);
        harness::bench(
            "start_category_rail",
            "current_cached_bucket",
            scale,
            || {
                black_box(visible_categories_uncached(black_box(&model), &session));
            },
        );
        harness::bench("start_category_rail", "derive_per_app", scale, || {
            for (_, category) in PRESENTATION_CATEGORIES {
                black_box(
                    black_box(&model)
                        .applications()
                        .iter()
                        .any(|app| application_matches_category(app, category)),
                );
            }
        });
        harness::bench("start_category_rail", "memoized", scale, || {
            // The production memo is off under test, so model its hit: compare key, clone list.
            let cached = vec![StartCategory::Development; 6];
            black_box(black_box(&cached).clone());
        });
        let expected = visible_categories_uncached(&model, &session);
        for (name, scan) in RAIL_VARIANTS {
            assert_eq!(scan(&model, &session), expected, "{name}");
            harness::bench("start_category_rail", name, scale, || {
                black_box(scan(black_box(&model), &session));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_start_selectable_window() {
    for scale in SCALES {
        let mut model = model(scale);
        model.view = StartView::AllPrograms;
        harness::bench("start_selectable_window", "current_count", scale, || {
            black_box(start_selectable_window(
                black_box(&model),
                StartCategory::All,
                "",
                0,
                SLOTS,
            ));
        });
        harness::bench("start_selectable_window", "collect_rows", scale, || {
            let rows = start_visible_results(black_box(&model), StartCategory::All, "");
            let end = SLOTS.min(rows.len());
            let flags: Vec<bool> = rows[..end]
                .iter()
                .map(|&app| ProgramRow::App(app).is_selectable())
                .collect();
            black_box(flags);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_start_slot_fill() {
    for scale in SCALES {
        let model = model(scale);
        for (query, category, per_slot, collected) in [
            (
                "",
                StartCategory::Development,
                "category_per_slot",
                "category_collect_once",
            ),
            (
                "app",
                StartCategory::All,
                "search_per_slot",
                "search_collect_once",
            ),
        ] {
            harness::bench("start_slot_fill", per_slot, scale, || {
                for slot in 0..SLOTS {
                    black_box(start_program_row_at(
                        black_box(&model),
                        category,
                        query,
                        slot,
                    ));
                }
            });
            harness::bench("start_slot_fill", collected, scale, || {
                let rows = start_program_rows(black_box(&model), category, query);
                for slot in 0..SLOTS {
                    black_box(rows.get(slot));
                }
            });
        }
    }
}
