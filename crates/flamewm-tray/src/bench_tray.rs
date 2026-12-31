//! Tray benchmarks: menu reduction on open, icon fingerprint and cache on updates, registry reads.
//!
#![allow(
    clippy::collapsible_if,
    clippy::chunks_exact_to_as_chunks,
    clippy::map_clone,
    clippy::nonminimal_bool,
    clippy::match_wildcard_for_single_variants
)] // bench scaffolding

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::hint::black_box;

use crate::icon_cache::{IconCache, IconCacheKey};
use crate::item::{IconPixmap, ItemKey};
use crate::menu::{self, MenuEntry, MenuNode, MenuValue, TrayMenuRow, TrayRowKind};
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

/// Asserts `run` matches `expected`, then times it.
fn checked<T: PartialEq>(
    area: &str,
    name: &str,
    scale: usize,
    expected: &T,
    mut run: impl FnMut() -> T,
) {
    assert!(run() == *expected, "{area}/{name} differs from current");
    harness::bench(area, name, scale, || {
        black_box(run());
    });
}

const FNV_SEED: u64 = 0xcbf2_9ce4_8422_2325;

fn mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(0x0000_0100_0000_01b3)
}

fn word(bytes: &[u8]) -> u64 {
    let mut out = [0_u8; 8];
    out.copy_from_slice(bytes);
    u64::from_le_bytes(out)
}

fn hash_words(mut hash: u64, bytes: &[u8]) -> u64 {
    let words = bytes.chunks_exact(8);
    let tail = words.remainder();
    for chunk in words {
        hash = mix(hash, word(chunk));
    }
    for &byte in tail {
        hash = mix(hash, u64::from(byte));
    }
    hash
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_fingerprint_variants() {
    for edge in [22_u32, 128] {
        let icon = pixmap(edge, 7);
        let scale = edge as usize;
        let expected = IconCacheKey::for_pixmap(&icon).fingerprint;
        let area = "tray_fingerprint";
        checked(area, "chunks_exact", scale, &expected, || {
            hash_words(FNV_SEED, black_box(&icon.argb))
        });
        checked(area, "iterator_fold", scale, &expected, || {
            let (words, tail) = black_box(&icon.argb).as_chunks::<8>();
            let hash = words
                .iter()
                .fold(FNV_SEED, |hash, w| mix(hash, u64::from_le_bytes(*w)));
            tail.iter()
                .fold(hash, |hash, &byte| mix(hash, u64::from(byte)))
        });
        checked(area, "chunks_match_len", scale, &expected, || {
            let mut hash = FNV_SEED;
            for chunk in black_box(&icon.argb).chunks(8) {
                if chunk.len() == 8 {
                    hash = mix(hash, word(chunk));
                } else {
                    for &byte in chunk {
                        hash = mix(hash, u64::from(byte));
                    }
                }
            }
            hash
        });
        checked(area, "split_first_chunk", scale, &expected, || {
            let mut rest: &[u8] = black_box(&icon.argb);
            let mut hash = FNV_SEED;
            while let Some((head, tail)) = rest.split_first_chunk::<8>() {
                hash = mix(hash, u64::from_le_bytes(*head));
                rest = tail;
            }
            for &byte in rest {
                hash = mix(hash, u64::from(byte));
            }
            hash
        });
        checked(area, "unrolled32", scale, &expected, || {
            let (blocks, rest) = black_box(&icon.argb).as_chunks::<32>();
            let mut hash = FNV_SEED;
            for block in blocks {
                hash = mix(hash, word(&block[0..8]));
                hash = mix(hash, word(&block[8..16]));
                hash = mix(hash, word(&block[16..24]));
                hash = mix(hash, word(&block[24..32]));
            }
            hash_words(hash, rest)
        });
        checked(area, "u128_halves", scale, &expected, || {
            let (blocks, rest) = black_box(&icon.argb).as_chunks::<16>();
            let mut hash = FNV_SEED;
            for block in blocks {
                let wide = u128::from_le_bytes(*block);
                hash = mix(mix(hash, wide as u64), (wide >> 64) as u64);
            }
            hash_words(hash, rest)
        });
        checked(area, "index_loop", scale, &expected, || {
            let bytes: &[u8] = black_box(&icon.argb);
            let mut hash = FNV_SEED;
            let mut at = 0;
            while at + 8 <= bytes.len() {
                hash = mix(hash, word(&bytes[at..at + 8]));
                at += 8;
            }
            while at < bytes.len() {
                hash = mix(hash, u64::from(bytes[at]));
                at += 1;
            }
            hash
        });
        checked(area, "bytewise_word_pack", scale, &expected, || {
            let bytes: &[u8] = black_box(&icon.argb);
            let mut hash = FNV_SEED;
            let mut chunks = bytes.chunks_exact(8);
            for chunk in &mut chunks {
                let mut packed = [0_u8; 8];
                packed.copy_from_slice(chunk);
                hash = mix(hash, u64::from_le_bytes(packed));
            }
            for &byte in chunks.remainder() {
                hash = mix(hash, u64::from(byte));
            }
            hash
        });
        checked(area, "manual_word_pack", scale, &expected, || {
            let bytes: &[u8] = black_box(&icon.argb);
            let mut hash = FNV_SEED;
            let mut at = 0;
            while at + 8 <= bytes.len() {
                let word = u64::from(bytes[at])
                    | (u64::from(bytes[at + 1]) << 8)
                    | (u64::from(bytes[at + 2]) << 16)
                    | (u64::from(bytes[at + 3]) << 24)
                    | (u64::from(bytes[at + 4]) << 32)
                    | (u64::from(bytes[at + 5]) << 40)
                    | (u64::from(bytes[at + 6]) << 48)
                    | (u64::from(bytes[at + 7]) << 56);
                hash = mix(hash, word);
                at += 8;
            }
            while at < bytes.len() {
                hash = mix(hash, u64::from(bytes[at]));
                at += 1;
            }
            hash
        });
        checked(area, "for_each_chunk", scale, &expected, || {
            let mut hash = FNV_SEED;
            black_box(&icon.argb).chunks_exact(8).for_each(|chunk| {
                hash = mix(hash, word(chunk));
            });
            for &byte in black_box(&icon.argb).chunks_exact(8).remainder() {
                hash = mix(hash, u64::from(byte));
            }
            hash
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_icon_cache_variants() {
    for scale in [4_usize, 64] {
        let icons: Vec<IconPixmap> = (0..scale).map(|seed| pixmap(22, seed as u8)).collect();
        let keys: Vec<IconCacheKey> = icons.iter().map(IconCacheKey::for_pixmap).collect();
        let pinned = BTreeSet::new();
        let mut cache = IconCache::new();
        for icon in &icons {
            black_box(cache.admit(icon, &pinned));
        }
        let expected: Vec<Option<u32>> = keys
            .iter()
            .map(|key| cache.peek(key).map(|icon| icon.width))
            .collect();
        let pairs: Vec<(IconCacheKey, u32)> = keys
            .iter()
            .zip(&icons)
            .map(|(&key, icon)| (key, icon.width))
            .collect();
        let hashed: HashMap<IconCacheKey, u32> = pairs.iter().copied().collect();
        let tree: BTreeMap<IconCacheKey, u32> = pairs.iter().copied().collect();
        let mut sorted = pairs.clone();
        sorted.sort_unstable();
        let by_print: HashMap<u64, u32> = pairs
            .iter()
            .map(|&(key, width)| (key.fingerprint, width))
            .collect();
        let widths: Vec<u32> = pairs.iter().map(|&(_, width)| width).collect();
        let area = "tray_icon_cache";
        checked(area, "std_hashmap", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| hashed.get(key).copied())
                .collect()
        });
        checked(area, "btreemap", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| tree.get(key).copied())
                .collect()
        });
        checked(area, "sorted_binary_search", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| {
                    sorted
                        .binary_search_by_key(key, |&(known, _)| known)
                        .ok()
                        .map(|at| sorted[at].1)
                })
                .collect()
        });
        checked(area, "linear_scan", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| {
                    pairs
                        .iter()
                        .find(|(known, _)| known == key)
                        .map(|&(_, width)| width)
                })
                .collect()
        });
        checked(area, "fingerprint_only_map", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| by_print.get(&key.fingerprint).copied())
                .collect()
        });
        checked(area, "parallel_arrays", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| {
                    keys.iter()
                        .position(|known| known.fingerprint == key.fingerprint)
                        .map(|at| widths[at])
                })
                .collect()
        });
        checked(area, "cache_peek", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| cache.peek(key).map(|icon| icon.width))
                .collect()
        });
        checked(area, "cache_get", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| cache.get(key).map(|icon| icon.width))
                .collect()
        });
        checked(area, "hashmap_values", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| hashed.get(key).map(|width| *width))
                .collect()
        });
        checked(area, "sorted_partition_point", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| {
                    let at = sorted.partition_point(|&(known, _)| known < *key);
                    sorted
                        .get(at)
                        .filter(|&&(known, _)| known == *key)
                        .map(|&(_, width)| width)
                })
                .collect()
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_label_variants() {
    for scale in [16_usize, 1024] {
        let label = "_a__b___é".repeat(scale / 16);
        let expected = menu::clean_label(&label);
        let area = "tray_label";
        checked(area, "pending_flag", scale, &expected, || {
            let mut out = String::new();
            let mut pending = false;
            for ch in black_box(&label).chars() {
                if ch == '_' {
                    if pending {
                        out.push('_');
                    }
                    pending = !pending;
                } else {
                    pending = false;
                    out.push(ch);
                }
            }
            out
        });
        checked(area, "find_slices", scale, &expected, || {
            let mut rest: &str = black_box(&label);
            let mut out = String::with_capacity(rest.len());
            while let Some(at) = rest.find('_') {
                out.push_str(&rest[..at]);
                rest = &rest[at + 1..];
                if let Some(after) = rest.strip_prefix('_') {
                    out.push('_');
                    rest = after;
                }
            }
            out.push_str(rest);
            out
        });
        checked(area, "split_on_double", scale, &expected, || {
            black_box(&label)
                .split("__")
                .map(|part| part.replace('_', ""))
                .collect::<Vec<_>>()
                .join("_")
        });
        checked(area, "byte_loop", scale, &expected, || {
            let bytes = black_box(&label).as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut at = 0;
            while at < bytes.len() {
                if bytes[at] != b'_' {
                    out.push(bytes[at]);
                } else if bytes.get(at + 1) == Some(&b'_') {
                    out.push(b'_');
                    at += 1;
                }
                at += 1;
            }
            String::from_utf8(out).unwrap_or_default()
        });
        checked(area, "fold_state", scale, &expected, || {
            black_box(&label)
                .chars()
                .fold((String::new(), false), |(mut out, pending), ch| {
                    if ch == '_' {
                        if pending {
                            out.push('_');
                        }
                        (out, !pending)
                    } else {
                        out.push(ch);
                        (out, false)
                    }
                })
                .0
        });
        checked(area, "retain", scale, &expected, || {
            let mut out = black_box(&label).to_owned();
            let mut pending = false;
            out.retain(|ch| {
                let keep = ch != '_' || pending;
                pending = ch == '_' && !pending;
                keep
            });
            out
        });
        checked(area, "match_indices", scale, &expected, || {
            let text: &str = black_box(&label);
            let mut out = String::with_capacity(text.len());
            let mut from = 0;
            let mut literal = None;
            for (at, _) in text.match_indices('_') {
                if literal == Some(at) {
                    continue;
                }
                out.push_str(&text[from..at]);
                from = at + 1;
                if text[from..].starts_with('_') {
                    out.push('_');
                    literal = Some(from);
                    from += 1;
                }
            }
            out.push_str(&text[from..]);
            out
        });
        checked(area, "char_indices", scale, &expected, || {
            let text: &str = black_box(&label);
            let mut out = String::with_capacity(text.len());
            let mut chars = text.char_indices().peekable();
            while let Some((_, ch)) = chars.next() {
                if ch != '_' {
                    out.push(ch);
                } else if chars.peek().is_some_and(|(_, next)| *next == '_') {
                    chars.next();
                    out.push('_');
                }
            }
            out
        });
        checked(area, "peekable_bytes", scale, &expected, || {
            let bytes = black_box(&label).as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut at = 0;
            while at < bytes.len() {
                if bytes[at] != b'_' {
                    out.push(bytes[at]);
                } else if bytes.get(at + 1) == Some(&b'_') {
                    out.push(b'_');
                    at += 1;
                }
                at += 1;
            }
            String::from_utf8(out).expect("ASCII underscore transformation preserves UTF-8")
        });
        checked(area, "peekable_chars", scale, &expected, || {
            let mut chars = black_box(&label).chars().peekable();
            let mut out = String::with_capacity(label.len());
            while let Some(ch) = chars.next() {
                match ch {
                    '_' if chars.peek() == Some(&'_') => {
                        chars.next();
                        out.push('_');
                    }
                    '_' => {}
                    other => out.push(other),
                }
            }
            out
        });
    }
}

fn row_of(entry: &MenuEntry) -> TrayMenuRow {
    match entry {
        MenuEntry::Separator => TrayMenuRow {
            id: 0,
            label: String::new(),
            enabled: false,
            kind: TrayRowKind::Separator,
        },
        MenuEntry::Item {
            id,
            label,
            enabled,
            toggle,
            submenu,
        } => TrayMenuRow {
            id: *id,
            label: label.clone(),
            enabled: *enabled,
            kind: if !submenu.is_empty() {
                TrayRowKind::Submenu(menu::menu_rows(submenu))
            } else if let Some(toggle) = toggle {
                TrayRowKind::Toggle(*toggle)
            } else {
                TrayRowKind::Action
            },
        },
    }
}

fn divider(row: &TrayMenuRow) -> bool {
    row.kind == TrayRowKind::Separator
}

fn drop_last_divider(mut rows: Vec<TrayMenuRow>) -> Vec<TrayMenuRow> {
    if rows.last().is_some_and(divider) {
        rows.pop();
    }
    rows
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_menu_variants() {
    for scale in [8_usize, 256] {
        let entries: Vec<MenuEntry> = (0..scale)
            .map(|id| {
                if id % 5 == 0 {
                    MenuEntry::Separator
                } else {
                    MenuEntry::Item {
                        id: id as i32,
                        label: format!("Open item number {id}"),
                        enabled: true,
                        toggle: None,
                        submenu: Vec::new(),
                    }
                }
            })
            .collect();
        let expected = menu::menu_rows(&entries);
        let area = "tray_menu";
        checked(area, "map_dedup", scale, &expected, || {
            let mut rows: Vec<_> = black_box(&entries).iter().map(row_of).collect();
            rows.dedup_by(|a, b| divider(a) && divider(b));
            if rows.first().is_some_and(divider) {
                rows.remove(0);
            }
            drop_last_divider(rows)
        });
        checked(area, "map_retain", scale, &expected, || {
            let mut rows: Vec<_> = black_box(&entries).iter().map(row_of).collect();
            let mut after_divider = true;
            rows.retain(|row| {
                let keep = !(after_divider && divider(row));
                after_divider = divider(row);
                keep
            });
            drop_last_divider(rows)
        });
        checked(area, "fold", scale, &expected, || {
            drop_last_divider(black_box(&entries).iter().map(row_of).fold(
                Vec::new(),
                |mut rows: Vec<TrayMenuRow>, row| {
                    if !divider(&row) || rows.last().is_some_and(|last| !divider(last)) {
                        rows.push(row);
                    }
                    rows
                },
            ))
        });
        checked(area, "split_join", scale, &expected, || {
            let rows: Vec<_> = black_box(&entries).iter().map(row_of).collect();
            let groups: Vec<&[TrayMenuRow]> = rows
                .split(divider)
                .filter(|group| !group.is_empty())
                .collect();
            groups.join(&row_of(&MenuEntry::Separator))
        });
        checked(area, "pending_divider", scale, &expected, || {
            let mut rows = Vec::new();
            let mut pending = false;
            for entry in black_box(&entries) {
                if *entry == MenuEntry::Separator {
                    pending = !rows.is_empty();
                } else {
                    if pending {
                        rows.push(row_of(&MenuEntry::Separator));
                        pending = false;
                    }
                    rows.push(row_of(entry));
                }
            }
            rows
        });
        checked(area, "reverse_build", scale, &expected, || {
            let mut rows: Vec<TrayMenuRow> = Vec::new();
            for entry in black_box(&entries).iter().rev() {
                let row = row_of(entry);
                if !divider(&row) || rows.last().is_some_and(|last| !divider(last)) {
                    rows.push(row);
                }
            }
            rows.reverse();
            if rows.first().is_some_and(divider) {
                rows.remove(0);
            }
            rows
        });
        checked(area, "chunk_by_runs", scale, &expected, || {
            let mut rows = Vec::new();
            let same = |a: &MenuEntry, b: &MenuEntry| {
                *a == MenuEntry::Separator && *b == MenuEntry::Separator
            };
            for run in black_box(&entries).chunk_by(same) {
                if run[0] != MenuEntry::Separator || !rows.is_empty() {
                    rows.push(row_of(&run[0]));
                }
            }
            drop_last_divider(rows)
        });
        checked(area, "trimmed_slice", scale, &expected, || {
            let all: &[MenuEntry] = black_box(&entries);
            let item = |entry: &MenuEntry| *entry != MenuEntry::Separator;
            let (Some(first), Some(last)) = (all.iter().position(item), all.iter().rposition(item))
            else {
                return Vec::new();
            };
            let inner = &all[first..=last];
            inner
                .iter()
                .enumerate()
                .filter(|&(at, entry)| item(entry) || item(&inner[at - 1]))
                .map(|(_, entry)| row_of(entry))
                .collect()
        });
        checked(area, "streaming_pending", scale, &expected, || {
            let mut rows = Vec::new();
            let mut pending = false;
            for entry in black_box(&entries) {
                match entry {
                    MenuEntry::Separator if !rows.is_empty() => pending = true,
                    MenuEntry::Separator => {}
                    item => {
                        if pending {
                            rows.push(row_of(&MenuEntry::Separator));
                            pending = false;
                        }
                        rows.push(row_of(item));
                    }
                }
            }
            rows
        });
        checked(area, "filter_map_neighbors", scale, &expected, || {
            let rows: Vec<_> = black_box(&entries).iter().map(row_of).collect();
            rows.iter()
                .enumerate()
                .filter(|&(at, row)| {
                    !divider(row)
                        || (at > 0 && !divider(&rows[at - 1]))
                            && rows[at + 1..].iter().any(|next| !divider(next))
                })
                .map(|(_, row)| row.clone())
                .collect()
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_tray_registry_variants() {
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
        keys.sort();
        let expected = registry.registered_strings();
        let area = "tray_registry";
        checked(area, "items_registry_string", scale, &expected, || {
            black_box(&registry)
                .items()
                .map(|(key, _)| key.registry_string())
                .collect()
        });
        checked(area, "items_concat", scale, &expected, || {
            black_box(&registry)
                .items()
                .map(|(key, _)| [key.service(), key.path()].concat())
                .collect()
        });
        checked(area, "items_push_str", scale, &expected, || {
            let mut out = Vec::with_capacity(scale);
            for (key, _) in black_box(&registry).items() {
                let (service, path) = (key.service(), key.path());
                let mut text = String::with_capacity(service.len() + path.len());
                text.push_str(service);
                text.push_str(path);
                out.push(text);
            }
            out
        });
        checked(area, "items_add_operator", scale, &expected, || {
            black_box(&registry)
                .items()
                .map(|(key, _)| key.service().to_owned() + key.path())
                .collect()
        });
        checked(area, "cached_sorted_keys", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(ItemKey::registry_string)
                .collect()
        });
        checked(area, "keys_checked_by_get", scale, &expected, || {
            black_box(&keys)
                .iter()
                .filter(|&key| registry.get(key).is_some())
                .map(ItemKey::registry_string)
                .collect()
        });
        checked(area, "items_fold_extend", scale, &expected, || {
            black_box(&registry)
                .items()
                .fold(Vec::new(), |mut out, (key, _)| {
                    out.extend(std::iter::once(key.registry_string()));
                    out
                })
        });
        checked(area, "keys_join_parts", scale, &expected, || {
            black_box(&keys)
                .iter()
                .map(|key| format!("{}{}", key.service(), key.path()))
                .collect()
        });
        checked(area, "items_fold_push", scale, &expected, || {
            black_box(&registry)
                .items()
                .fold(Vec::new(), |mut out, (key, _)| {
                    out.push(key.registry_string());
                    out
                })
        });
        checked(area, "items_fold_preallocated", scale, &expected, || {
            black_box(&registry)
                .items()
                .fold(Vec::with_capacity(scale), |mut out, (key, _)| {
                    out.push(key.registry_string());
                    out
                })
        });
    }
}
