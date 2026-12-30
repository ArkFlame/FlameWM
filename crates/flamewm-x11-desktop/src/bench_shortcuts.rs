//! Benchmarks for keysym to keycode resolution (`scripts/bench-areas`).

use std::collections::HashMap;
use std::hint::black_box;

use crate::shortcuts::{KeyboardTable, KeycodeLookup};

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
