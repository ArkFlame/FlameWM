//! In-process benchmarks of settings snapshots and shortcut preparation.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::Arc;

use flamewm_api::chord::{canonical_chord, join_chord};

use crate::services::settings::to_api_snapshot;
use crate::services::shortcuts::effective_registry;
use crate::settings::default_settings;
use crate::shortcuts::validate_binding;

#[test]
#[ignore = "benchmark"]
fn bench_settings_snapshot() {
    for scale in [2, 64] {
        let mut settings = default_settings().clone();
        for index in 0..scale {
            settings.per_output_scale.insert(format!("DP-{index}"), 125);
        }
        let snapshot = to_api_snapshot(&settings);
        let shared = Arc::new(snapshot.clone());
        bench("settings_snapshot", "rebuild", scale, || {
            black_box(to_api_snapshot(black_box(&settings)));
        });
        bench("settings_snapshot", "current_clone", scale, || {
            black_box(black_box(&snapshot).clone());
        });
        bench("settings_snapshot", "arc_clone", scale, || {
            black_box(Arc::clone(black_box(&shared)));
        });
        bench("settings_snapshot", "borrowed_key", scale, || {
            black_box(black_box(&snapshot).values.get("accent"));
        });
        let changed = {
            let mut next = snapshot.clone();
            next.revision += 1;
            next
        };
        bench("settings_diff", "full_equality", scale, || {
            black_box(black_box(&snapshot.values) == black_box(&changed.values));
        });
        bench("settings_diff", "changed_keys", scale, || {
            black_box(
                changed
                    .values
                    .iter()
                    .filter(|(key, value)| snapshot.values.get(*key) != Some(*value))
                    .count(),
            );
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_shortcut_prepare() {
    let chord = "Super+Shift+Left";
    bench("chord_validate", "current_validate", 1, || {
        black_box(validate_binding(black_box(chord)).is_ok());
    });
    bench("chord_validate", "join_compare", 1, || {
        black_box(join_chord(black_box(chord)) == chord);
    });
    bench("chord_validate", "canonical", 1, || {
        black_box(canonical_chord(black_box(chord)));
    });
    for scale in [0, 64] {
        let persisted: BTreeMap<String, String> = (0..scale)
            .map(|index| (format!("Action{index}"), format!("Super+F{index}")))
            .collect();
        bench("shortcut_registry", "current", scale, || {
            black_box(effective_registry(black_box(&persisted), true).is_ok());
        });
        bench("shortcut_registry", "clone_persisted_only", scale, || {
            black_box(black_box(&persisted).clone());
        });
    }
}
