//! Capture slot bookkeeping: one publish, lease and release cycle.

use std::collections::HashSet;
use std::hint::black_box;

use crate::book::{DamageRect, MAX_LIVE_LEASES, SlotBook};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

#[test]
#[ignore = "benchmark"]
fn bench_slot_cycle() {
    for held in [1_usize, MAX_LIVE_LEASES - 1] {
        let damage = [DamageRect::full(3840, 2160)];
        let mut book = SlotBook::new(3);
        assert!(book.publish(0, &damage, false).is_ok());
        for _ in 0..held {
            assert!(book.lease(false).is_ok());
        }
        harness::bench("capture_cycle", "current", held, || {
            let slot = book.render_target().unwrap_or(1);
            let _ = black_box(book.publish(slot, black_box(&damage), false));
            if let Ok(token) = book.lease(false) {
                black_box(book.release(token));
            }
            // Return to the slot the held leases do not pin.
            let _ = black_box(book.publish(2, &damage, false));
        });
        let mut set: HashSet<u64> = (0..held as u64).collect();
        harness::bench("lease_release", "hash_set", held, || {
            set.insert(black_box(10_000));
            black_box(set.remove(&black_box(10_000)));
        });
        let mut live: Vec<u64> = (0..held as u64).collect();
        harness::bench("lease_release", "vec_swap_remove", held, || {
            live.push(black_box(10_000));
            if let Some(at) = live.iter().position(|&id| id == black_box(10_000)) {
                black_box(live.swap_remove(at));
            }
        });
    }
}
