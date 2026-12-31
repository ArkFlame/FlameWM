//! Benchmarks for keysym to keycode resolution (`scripts/bench-areas`).
//!
#![allow(clippy::type_complexity)] // bench scaffolding

use std::collections::{BTreeMap, HashMap};
use std::hint::black_box;

use crate::shortcuts::{KeyboardTable, KeycodeLookup, MOD_SHIFT};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_keycode_lookup() {
    // A real X keyboard has 248 keycodes; the column count grows with layouts.
    for columns in [4_u8, 16] {
        let keysyms: Vec<u32> = (0..248 * u32::from(columns)).collect();
        let table = KeyboardTable::new(8, columns, keysyms.clone());
        let mut index: HashMap<u32, Vec<u8>> = HashMap::new();
        for (row, chunk) in keysyms.chunks(usize::from(columns)).enumerate() {
            for &symbol in chunk {
                index.entry(symbol).or_default().push(8 + row as u8);
            }
        }
        let wanted: Vec<u32> = (0..32).map(|i| i * 7 * u32::from(columns)).collect();
        harness::bench(
            "keycode_resolve",
            "current_scan",
            usize::from(columns),
            || {
                for &symbol in black_box(&wanted) {
                    black_box(table.keycode_levels_for(symbol));
                }
            },
        );
        harness::bench(
            "keycode_resolve",
            "reverse_index_built",
            usize::from(columns),
            || {
                for symbol in black_box(&wanted) {
                    black_box(index.get(symbol));
                }
            },
        );
    }
}

type Levels = Vec<(u8, u16)>;

fn level(column: usize) -> u16 {
    // No keysym of this table is a keypad keysym.
    if column == 1 { MOD_SHIFT } else { 0 }
}

#[test]
#[ignore = "benchmark"]
fn bench_keycode_lookup_variants() {
    for columns in [4_u8, 16] {
        let width = usize::from(columns);
        let keysyms: Vec<u32> = (0..248 * u32::from(columns)).collect();
        let table = KeyboardTable::new(8, columns, keysyms.clone());
        let mut hash: HashMap<u32, Levels> = HashMap::new();
        let mut tree: BTreeMap<u32, Levels> = BTreeMap::new();
        let mut sorted: Vec<(u32, u8, u16)> = Vec::new();
        for (row, chunk) in keysyms.chunks(width).enumerate() {
            for (column, &symbol) in chunk.iter().enumerate() {
                let entry = (8 + row as u8, level(column));
                hash.entry(symbol).or_default().push(entry);
                tree.entry(symbol).or_default().push(entry);
                sorted.push((symbol, entry.0, entry.1));
            }
        }
        sorted.sort_unstable();
        let wanted: Vec<u32> = (0..32).map(|i| i * 7 * u32::from(columns)).collect();
        let mut variants: Vec<(&str, Box<dyn Fn(u32) -> Levels + '_>)> = Vec::new();
        variants.push((
            "for_rows",
            Box::new(|symbol: u32| -> Levels {
                let mut out = Vec::new();
                for (row, chunk) in keysyms.chunks_exact(width).enumerate() {
                    if let Some(column) = chunk.iter().position(|&s| s == symbol) {
                        out.push((8 + row as u8, level(column)));
                    }
                }
                out
            }),
        ));
        variants.push((
            "flat_scan",
            Box::new(|symbol: u32| -> Levels {
                let mut out: Levels = Vec::new();
                for (at, _) in keysyms.iter().enumerate().filter(|&(_, &s)| s == symbol) {
                    let code = 8 + (at / width) as u8;
                    if out.last().is_none_or(|e| e.0 != code) {
                        out.push((code, level(at % width)));
                    }
                }
                out
            }),
        ));
        variants.push((
            "contains_then_position",
            Box::new(|symbol: u32| -> Levels {
                keysyms
                    .chunks(width)
                    .enumerate()
                    .filter(|(_, row)| row.contains(&symbol))
                    .filter_map(|(at, row)| {
                        let column = row.iter().position(|&s| s == symbol)?;
                        Some((8 + at as u8, level(column)))
                    })
                    .collect()
            }),
        ));
        variants.push((
            "column_major",
            Box::new(|symbol: u32| -> Levels {
                let mut found = [None::<usize>; 248];
                for column in 0..width {
                    for (row, slot) in found.iter_mut().enumerate() {
                        if slot.is_none() && keysyms[row * width + column] == symbol {
                            *slot = Some(column);
                        }
                    }
                }
                found
                    .iter()
                    .enumerate()
                    .filter_map(|(row, c)| c.map(|c| (8 + row as u8, level(c))))
                    .collect()
            }),
        ));
        variants.push((
            "hash_index",
            Box::new(|symbol: u32| -> Levels { hash.get(&symbol).cloned().unwrap_or_default() }),
        ));
        variants.push((
            "btree_index",
            Box::new(|symbol: u32| -> Levels { tree.get(&symbol).cloned().unwrap_or_default() }),
        ));
        variants.push((
            "sorted_pairs",
            Box::new(|symbol: u32| -> Levels {
                let from = sorted.partition_point(|e| e.0 < symbol);
                sorted[from..]
                    .iter()
                    .take_while(|e| e.0 == symbol)
                    .map(|e| (e.1, e.2))
                    .collect()
            }),
        ));
        variants.push((
            "arithmetic",
            // The table is the identity mapping: each keysym sits at its own flat index.
            Box::new(|symbol: u32| -> Levels {
                let at = symbol as usize;
                if at < keysyms.len() {
                    vec![(8 + (at / width) as u8, level(at % width))]
                } else {
                    Vec::new()
                }
            }),
        ));
        for (name, lookup) in variants {
            for &symbol in &wanted {
                assert_eq!(
                    lookup(symbol),
                    table.keycode_levels_for(symbol),
                    "{name} {symbol}"
                );
            }
            harness::bench("keycode_resolve", name, width, || {
                for &symbol in black_box(&wanted) {
                    black_box(lookup(symbol));
                }
            });
        }
    }
}
