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
