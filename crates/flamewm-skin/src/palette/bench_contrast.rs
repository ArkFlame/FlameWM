//! Benchmarks for the per-frame WCAG ink solves. Run with `scripts/bench-areas`.
//!
#![allow(clippy::type_complexity)] // bench scaffolding

use super::*;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn colors(count: usize) -> Vec<Rgb> {
    (0..count as u32)
        .map(|i| Rgb(i.wrapping_mul(0x0009_e377) & 0x00ff_ffff))
        .collect()
}

fn channel_linear(value: u8) -> f64 {
    let c = f64::from(value) / 255.0;
    if c <= 0.039_28 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance_powf(color: Rgb) -> f64 {
    let channel = |shift: u32| channel_linear(((color.0 >> shift) & 0xff) as u8);
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

#[test]
#[ignore = "benchmark"]
fn bench_contrast() {
    for count in [1_usize, 16, 1024] {
        let inputs = colors(count);
        harness::bench("luminance", "current_lut", count, || {
            for &color in black_box(&inputs) {
                black_box(relative_luminance(color));
            }
        });
        harness::bench("luminance", "powf", count, || {
            for &color in black_box(&inputs) {
                black_box(luminance_powf(color));
            }
        });
        harness::bench("accent_ink", "current_memo", count, || {
            for &color in black_box(&inputs) {
                black_box(on_accent(color));
            }
        });
        harness::bench("accent_ink", "solve_each", count, || {
            for &color in black_box(&inputs) {
                black_box(on_accent_uncached(color));
            }
        });
        let map: std::collections::HashMap<Rgb, Rgb> = inputs
            .iter()
            .map(|&color| (color, on_accent_uncached(color)))
            .collect();
        harness::bench("accent_ink", "unlocked_map", count, || {
            for &color in black_box(&inputs) {
                black_box(map.get(&color));
            }
        });
        let lut: [f64; 256] = std::array::from_fn(|v| channel_linear(v as u8));
        let scaled: [[f64; 256]; 3] =
            [0.2126, 0.7152, 0.0722].map(|weight| lut.map(|linear| weight * linear));
        let flat: Vec<f64> = scaled.iter().flatten().copied().collect();
        let by_local_lut = |color: Rgb| {
            let at = |shift: u32| lut[((color.0 >> shift) & 0xff) as usize];
            0.2126 * at(16) + 0.7152 * at(8) + 0.0722 * at(0)
        };
        let by_le_bytes = |color: Rgb| {
            let [b, g, r, _] = color.0.to_le_bytes();
            0.2126 * lut[usize::from(r)]
                + 0.7152 * lut[usize::from(g)]
                + 0.0722 * lut[usize::from(b)]
        };
        let by_scaled = |color: Rgb| {
            let [b, g, r, _] = color.0.to_le_bytes();
            scaled[0][usize::from(r)] + scaled[1][usize::from(g)] + scaled[2][usize::from(b)]
        };
        let by_flat = |color: Rgb| {
            let [b, g, r, _] = color.0.to_le_bytes();
            flat[usize::from(r)] + flat[256 + usize::from(g)] + flat[512 + usize::from(b)]
        };
        let by_zip = |color: Rgb| {
            let [b, g, r, _] = color.0.to_le_bytes();
            [r, g, b]
                .iter()
                .zip(&scaled)
                .fold(0.0_f64, |sum, (&v, table)| sum + table[usize::from(v)])
        };
        let hash: std::collections::HashMap<Rgb, f64> = inputs
            .iter()
            .map(|&color| (color, luminance_powf(color)))
            .collect();
        let tree: std::collections::BTreeMap<u32, f64> = inputs
            .iter()
            .map(|&color| (color.0, luminance_powf(color)))
            .collect();
        let sorted: Vec<(u32, f64)> = tree.iter().map(|(&k, &v)| (k, v)).collect();
        let by_hash = |color: Rgb| hash[&color];
        let by_tree = |color: Rgb| tree[&color.0];
        let by_sorted = |color: Rgb| {
            sorted
                .binary_search_by_key(&color.0, |entry| entry.0)
                .map_or(0.0, |at| sorted[at].1)
        };
        let variants: [(&str, &dyn Fn(Rgb) -> f64); 8] = [
            ("local_lut", &by_local_lut),
            ("le_bytes", &by_le_bytes),
            ("prescaled_luts", &by_scaled),
            ("flat_prescaled_lut", &by_flat),
            ("zip_fold", &by_zip),
            ("hash_memo", &by_hash),
            ("btree_memo", &by_tree),
            ("sorted_memo", &by_sorted),
        ];
        for (name, variant) in variants {
            for &color in &inputs {
                assert_eq!(variant(color), relative_luminance(color), "{name}");
            }
            harness::bench("luminance", name, count, || {
                for &color in black_box(&inputs) {
                    black_box(variant(color));
                }
            });
        }
        let ink: Vec<(u32, Rgb)> = {
            let mut pairs: Vec<(u32, Rgb)> = inputs
                .iter()
                .map(|&color| (color.0, on_accent_uncached(color)))
                .collect();
            pairs.sort_unstable_by_key(|pair| pair.0);
            pairs
        };
        let ink_tree: std::collections::BTreeMap<u32, Rgb> = ink.iter().copied().collect();
        let ink_hash: std::collections::HashMap<u32, Rgb> = ink.iter().copied().collect();
        let mutex = std::sync::Mutex::new(ink_hash.clone());
        let rwlock = std::sync::RwLock::new(ink_hash.clone());
        let cell = std::cell::RefCell::new(ink_hash.clone());
        let last = std::cell::Cell::new(None::<(u32, Rgb)>);
        let by_btree = |color: Rgb| ink_tree.get(&color.0).copied();
        let by_search = |color: Rgb| {
            ink.binary_search_by_key(&color.0, |pair| pair.0)
                .ok()
                .map(|at| ink[at].1)
        };
        let by_scan = |color: Rgb| ink.iter().find(|pair| pair.0 == color.0).map(|p| p.1);
        let by_mutex = |color: Rgb| mutex.lock().ok().and_then(|m| m.get(&color.0).copied());
        let by_rwlock = |color: Rgb| rwlock.read().ok().and_then(|m| m.get(&color.0).copied());
        let by_refcell = |color: Rgb| cell.borrow().get(&color.0).copied();
        let by_last = |color: Rgb| match last.get() {
            Some((key, value)) if key == color.0 => Some(value),
            _ => {
                let value = ink_hash.get(&color.0).copied();
                last.set(value.map(|value| (color.0, value)));
                value
            }
        };
        let variants: [(&str, &dyn Fn(Rgb) -> Option<Rgb>); 7] = [
            ("btree_map", &by_btree),
            ("sorted_search", &by_search),
            ("linear_scan", &by_scan),
            ("mutex_map", &by_mutex),
            ("rwlock_map", &by_rwlock),
            ("refcell_map", &by_refcell),
            ("last_hit_then_map", &by_last),
        ];
        for (name, variant) in variants {
            for &color in &inputs {
                assert_eq!(variant(color), Some(on_accent(color)), "{name}");
            }
            harness::bench("accent_ink", name, count, || {
                for &color in black_box(&inputs) {
                    black_box(variant(color));
                }
            });
        }
    }
}
