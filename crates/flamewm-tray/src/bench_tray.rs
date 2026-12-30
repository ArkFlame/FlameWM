//! Tray benchmarks: menu reduction on open, icon fingerprint and cache on updates, registry reads.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::hint::black_box;

use crate::icon_cache::{IconCache, IconCacheKey};
use crate::item::{IconPixmap, ItemKey};
use crate::menu::{self, MenuNode, MenuValue};
use crate::registry::Registry;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn pixmap(edge: u32, seed: u8) -> IconPixmap {
    IconPixmap {
        width: edge,
        height: edge,
        argb: vec![seed; (edge * edge * 4) as usize],
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_menu() {
    for scale in [8_usize, 256] {
        let root = MenuNode {
            id: 0,
            props: BTreeMap::new(),
            children: (0..scale)
                .map(|id| MenuNode {
                    id: id as i32,
                    props: BTreeMap::from([(
                        "label".to_owned(),
                        MenuValue::Str(format!("_Open item number {id}")),
                    )]),
                    children: Vec::new(),
                })
                .collect(),
        };
        let parsed = menu::parse_layout(&root);
        harness::bench("tray_menu", "parse_layout", scale, || {
            black_box(menu::parse_layout(black_box(&root)));
        });
        harness::bench("tray_menu", "menu_rows", scale, || {
            black_box(menu::menu_rows(black_box(&parsed)));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_label() {
    for scale in [16_usize, 1024] {
        let label = "_a".repeat(scale / 2);
        harness::bench("tray_label", "current_chars", scale, || {
            black_box(menu::clean_label(black_box(&label)));
        });
        harness::bench("tray_label", "copy_without_underscore_check", scale, || {
            black_box(black_box(&label).to_owned());
        });
        harness::bench("tray_label", "replace_chain", scale, || {
            black_box(
                black_box(&label)
                    .replace("__", "\u{0}")
                    .replace('_', "")
                    .replace('\u{0}', "_"),
            );
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_fingerprint() {
    for edge in [22_u32, 128] {
        let icon = pixmap(edge, 7);
        let scale = edge as usize;
        harness::bench("tray_fingerprint", "current_word_fnv", scale, || {
            black_box(IconCacheKey::for_pixmap(black_box(&icon)));
        });
        harness::bench("tray_fingerprint", "byte_fnv", scale, || {
            let hash = black_box(&icon)
                .argb
                .iter()
                .fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
                });
            black_box(hash);
        });
        harness::bench("tray_fingerprint", "std_siphash", scale, || {
            let mut hasher = DefaultHasher::new();
            black_box(&icon).argb.hash(&mut hasher);
            black_box(hasher.finish());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_icon_cache() {
    for scale in [4_usize, 64] {
        let icons: Vec<IconPixmap> = (0..scale).map(|seed| pixmap(22, seed as u8)).collect();
        let pinned = BTreeSet::new();
        let mut cache = IconCache::new();
        harness::bench("tray_icon_cache", "admit_hit", scale, || {
            for icon in &icons {
                black_box(cache.admit(black_box(icon), &pinned));
            }
        });
        let keys: Vec<IconCacheKey> = icons.iter().map(IconCacheKey::for_pixmap).collect();
        harness::bench("tray_icon_cache", "get_by_key", scale, || {
            for key in &keys {
                black_box(cache.get(black_box(key)).map(|icon| icon.width));
            }
        });
        harness::bench("tray_icon_cache", "peek_by_key", scale, || {
            for key in &keys {
                black_box(cache.peek(black_box(key)).map(|icon| icon.width));
            }
        });
        let mut tight = IconCache::with_budget(2_100 * scale / 2);
        harness::bench("tray_icon_cache", "admit_evicting", scale, || {
            for icon in &icons {
                black_box(tight.admit(black_box(icon), &pinned));
            }
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_registry() {
    for scale in [8_usize, 64] {
        let mut registry = Registry::default();
        let mut keys = Vec::new();
        for index in 0..scale {
            if let Ok(key) = ItemKey::new(&format!(":1.{index}"), "/StatusNotifierItem") {
                if registry.register_item(key.clone()).is_ok() {
                    keys.push(key);
                }
            }
        }
        harness::bench("tray_registry", "iterate_items", scale, || {
            black_box(black_box(&registry).items().count());
        });
        harness::bench("tray_registry", "registered_strings", scale, || {
            black_box(black_box(&registry).registered_strings());
        });
        harness::bench("tray_registry", "lookup_each", scale, || {
            for key in &keys {
                black_box(registry.get(black_box(key)).is_some());
            }
        });
    }
}
