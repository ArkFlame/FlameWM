//! In-process benchmarks of settings snapshots and shortcut preparation.
//!
#![allow(clippy::single_element_loop, clippy::manual_assert_eq)] // bench scaffolding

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
use flamewm_api::settings::SettingsSnapshot;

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
    for scale in [0] {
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

#[test]
#[ignore = "benchmark"]
fn bench_chord_join_compare_variants() {
    use flamewm_api::chord::chord_tokens;

    let inputs = [
        "Super+Shift+Left",
        "Ctrl++",
        "Ctrl++Alt",
        "Ctrl+",
        " Super + A",
        "",
    ];
    macro_rules! chord {
        ($name:expr, $check:expr) => {{
            let check = $check;
            for input in inputs {
                assert_eq!(
                    check(input),
                    join_chord(input) == input,
                    "{} {input:?}",
                    $name
                );
            }
            bench("chord_validate", $name, 1, || {
                black_box(check(black_box("Super+Shift+Left")));
            });
        }};
    }
    chord!("token_cursor", |raw: &str| {
        let mut rest = raw;
        let mut first = true;
        let mut after_plus = false;
        for token in chord_tokens(raw) {
            if !first && !after_plus {
                let Some(next) = rest.strip_prefix('+') else {
                    return false;
                };
                rest = next;
            }
            let Some(next) = rest.strip_prefix(token) else {
                return false;
            };
            rest = next;
            first = false;
            after_plus = token == "+";
        }
        rest.is_empty()
    });
    chord!("byte_iterator", |raw: &str| {
        let mut after_plus = true;
        raw.bytes().eq(chord_tokens(raw).flat_map(|token| {
            let separator = if after_plus { "" } else { "+" };
            after_plus = token == "+";
            separator.bytes().chain(token.bytes())
        }))
    });
    chord!("char_iterator", |raw: &str| {
        let mut after_plus = true;
        raw.chars().eq(chord_tokens(raw).flat_map(|token| {
            let separator = if after_plus { "" } else { "+" };
            after_plus = token == "+";
            separator.chars().chain(token.chars())
        }))
    });
    chord!("length_then_join", |raw: &str| {
        let mut after_plus = true;
        let length: usize = chord_tokens(raw)
            .map(|token| {
                let separator = usize::from(!after_plus);
                after_plus = token == "+";
                separator + token.len()
            })
            .sum();
        length == raw.len() && join_chord(raw) == raw
    });
    chord!("collect_tokens", |raw: &str| {
        let tokens: Vec<&str> = chord_tokens(raw).collect();
        let mut joined = String::new();
        for (index, token) in tokens.iter().enumerate() {
            if index > 0 && tokens[index - 1] != "+" {
                joined.push('+');
            }
            joined.push_str(token);
        }
        joined == raw
    });
    chord!("parts_concat", |raw: &str| {
        let mut parts: Vec<&str> = Vec::new();
        for token in chord_tokens(raw) {
            if parts.last().is_some_and(|last| *last != "+") {
                parts.push("+");
            }
            parts.push(token);
        }
        parts.concat() == raw
    });
    chord!("fold_string", |raw: &str| {
        chord_tokens(raw)
            .fold((String::new(), true), |(mut joined, after_plus), token| {
                if !after_plus {
                    joined.push('+');
                }
                joined.push_str(token);
                (joined, token == "+")
            })
            .0
            == raw
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_settings_variants() {
    for scale in [2, 64] {
        let mut settings = default_settings().clone();
        for index in 0..scale {
            settings.per_output_scale.insert(format!("DP-{index}"), 125);
        }
        let snapshot = to_api_snapshot(&settings);
        let shared = Arc::new(snapshot.clone());
        let mut reused = snapshot.clone();
        macro_rules! snap {
            ($name:expr, $body:expr) => {{
                assert_eq!($body, snapshot, "{}", $name);
                bench("settings_snapshot", $name, scale, || {
                    black_box($body);
                });
            }};
        }
        snap!(
            "arc_deep_clone",
            Arc::unwrap_or_clone(Arc::clone(black_box(&shared)))
        );
        snap!("collect_pairs", {
            let mut next = SettingsSnapshot::new(snapshot.revision);
            next.values = black_box(&snapshot)
                .values
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            next
        });
        snap!("insert_each", {
            let mut next = SettingsSnapshot::new(snapshot.revision);
            for (key, value) in &black_box(&snapshot).values {
                next.values.insert(key.clone(), value.clone());
            }
            next
        });
        snap!("reverse_insert", {
            let mut next = SettingsSnapshot::new(snapshot.revision);
            for (key, value) in black_box(&snapshot).values.iter().rev() {
                next.values.insert(key.clone(), value.clone());
            }
            next
        });
        snap!("append_clone", {
            let mut next = SettingsSnapshot::new(snapshot.revision);
            next.values.append(&mut black_box(&snapshot).values.clone());
            next
        });
        bench("settings_snapshot", "clone_from_reused", scale, || {
            reused.clone_from(black_box(&snapshot));
            black_box(&reused);
        });
        assert_eq!(reused, snapshot, "clone_from_reused");

        let mut changed = snapshot.clone();
        changed.revision += 1;
        if let Some(value) = changed.values.values_mut().next() {
            *value = flamewm_api::settings::SettingValue::Text("changed".to_owned());
        }
        let expected = changed
            .values
            .iter()
            .filter(|(key, value)| snapshot.values.get(*key) != Some(*value))
            .count();
        let old: std::collections::HashMap<_, _> = snapshot.values.iter().collect();
        let old_vec: Vec<_> = snapshot.values.iter().collect();
        macro_rules! diff {
            ($name:expr, $body:expr) => {{
                assert_eq!($body, expected, "{}", $name);
                bench("settings_diff", $name, scale, || {
                    black_box($body);
                });
            }};
        }
        diff!("hashmap_probe", {
            black_box(&changed)
                .values
                .iter()
                .filter(|(key, value)| old.get(key) != Some(value))
                .count()
        });
        diff!("binary_search_vec", {
            black_box(&changed)
                .values
                .iter()
                .filter(|(key, value)| {
                    old_vec
                        .binary_search_by(|entry| entry.0.cmp(key))
                        .map_or(true, |at| old_vec[at].1 != *value)
                })
                .count()
        });
        diff!("merge_walk", {
            let mut rest = black_box(&snapshot).values.iter().peekable();
            changed
                .values
                .iter()
                .filter(|(key, value)| {
                    while rest.next_if(|entry| entry.0 < *key).is_some() {}
                    rest.peek() != Some(&(*key, *value))
                })
                .count()
        });
        diff!("zip_same_keys", {
            // Both snapshots hold the same key set, so the ordered walks line up.
            black_box(&changed)
                .values
                .values()
                .zip(snapshot.values.values())
                .filter(|(next, previous)| next != previous)
                .count()
        });
        diff!("subtract_unchanged", {
            black_box(&changed).values.len()
                - changed
                    .values
                    .iter()
                    .filter(|(key, value)| snapshot.values.get(*key) == Some(*value))
                    .count()
        });
        diff!("equality_shortcut", {
            if black_box(&changed).values == snapshot.values {
                0
            } else {
                changed
                    .values
                    .iter()
                    .filter(|(key, value)| snapshot.values.get(*key) != Some(*value))
                    .count()
            }
        });
        diff!("collect_changed_keys", {
            black_box(&changed)
                .values
                .iter()
                .filter(|(key, value)| snapshot.values.get(*key) != Some(*value))
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>()
                .len()
        });
        diff!("contains_pair", {
            black_box(&changed)
                .values
                .iter()
                .filter(|(key, value)| !snapshot.values.get(*key).is_some_and(|v| v == *value))
                .count()
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_shortcut_registry_cache_variants() {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock, RwLock};

    for scale in [0] {
        let persisted: BTreeMap<String, String> = (0..scale)
            .map(|index| (format!("Action{index}"), format!("Super+F{index}")))
            .collect();
        let expected = effective_registry(&persisted, true).expect("registry");
        let arc = Arc::new(expected.clone());
        let pair = (persisted.clone(), Arc::clone(&arc));
        let hashed = HashMap::from([(persisted.clone(), Arc::clone(&arc))]);
        let tree = BTreeMap::from([(persisted.clone(), Arc::clone(&arc))]);
        let mutex = Mutex::new(Arc::clone(&arc));
        let rwlock = RwLock::new(Arc::clone(&arc));
        let once = OnceLock::new();
        macro_rules! registry {
            ($name:expr, $body:expr) => {{
                assert_eq!(*$body, expected, "{}", $name);
                bench("shortcut_registry", $name, scale, || {
                    black_box($body);
                });
            }};
        }
        registry!("cached_arc", Arc::clone(black_box(&arc)));
        registry!("cached_clone", Box::new(black_box(&expected).clone()));
        registry!("memo_compare_input", {
            assert!(*black_box(&persisted) == pair.0);
            Arc::clone(&pair.1)
        });
        registry!("memo_hashmap", Arc::clone(&hashed[black_box(&persisted)]));
        registry!("memo_btreemap", Arc::clone(&tree[black_box(&persisted)]));
        registry!("memo_mutex", Arc::clone(&mutex.lock().expect("lock")));
        registry!("memo_rwlock", Arc::clone(&rwlock.read().expect("lock")));
        registry!(
            "memo_once_lock",
            Arc::clone(once.get_or_init(|| Arc::clone(&arc)))
        );
    }
}
