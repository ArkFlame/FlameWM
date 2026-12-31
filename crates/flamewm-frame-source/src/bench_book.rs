//! Capture slot bookkeeping: one publish, lease and release cycle.
//!
#![allow(clippy::zero_sized_map_values)] // bench scaffolding

use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet, LinkedList, VecDeque};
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
        let base: Vec<u64> = (0..held as u64).collect();
        macro_rules! lease_variant {
            ($name:literal, $state:expr, $cycle:expr) => {{
                let mut state = $state;
                let cycle = $cycle;
                assert!(cycle(&mut state, black_box(10_000)), $name);
                assert_eq!(state.len(), held, $name);
                harness::bench("lease_release", $name, held, || {
                    black_box(cycle(&mut state, black_box(10_000)));
                });
            }};
        }
        lease_variant!(
            "btree_set",
            base.iter().copied().collect::<BTreeSet<u64>>(),
            |s: &mut BTreeSet<u64>, id: u64| {
                s.insert(id);
                s.remove(&id)
            }
        );
        lease_variant!(
            "hash_map",
            base.iter()
                .map(|&id| (id, ()))
                .collect::<HashMap<u64, ()>>(),
            |s: &mut HashMap<u64, ()>, id: u64| {
                s.insert(id, ());
                s.remove(&id).is_some()
            }
        );
        lease_variant!("sorted_vec", base.clone(), |s: &mut Vec<u64>, id: u64| {
            if let Err(at) = s.binary_search(&id) {
                s.insert(at, id);
            }
            s.binary_search(&id).map(|at| s.remove(at)).is_ok()
        });
        lease_variant!(
            "vec_shift_remove",
            base.clone(),
            |s: &mut Vec<u64>, id: u64| {
                s.push(id);
                s.iter()
                    .position(|&other| other == id)
                    .map(|at| s.remove(at))
                    .is_some()
            }
        );
        lease_variant!("vec_retain", base.clone(), |s: &mut Vec<u64>, id: u64| {
            s.push(id);
            let before = s.len();
            s.retain(|&other| other != id);
            s.len() < before
        });
        lease_variant!(
            "vec_deque",
            base.iter().copied().collect::<VecDeque<u64>>(),
            |s: &mut VecDeque<u64>, id: u64| {
                s.push_back(id);
                s.iter()
                    .rposition(|&other| other == id)
                    .and_then(|at| s.swap_remove_back(at))
                    .is_some()
            }
        );
        lease_variant!(
            "binary_heap_retain",
            base.iter().copied().collect::<BinaryHeap<u64>>(),
            |s: &mut BinaryHeap<u64>, id: u64| {
                s.push(id);
                let before = s.len();
                s.retain(|&other| other != id);
                s.len() < before
            }
        );
        lease_variant!(
            "linked_list_pop",
            base.iter().copied().collect::<LinkedList<u64>>(),
            |s: &mut LinkedList<u64>, id: u64| {
                s.push_front(id);
                s.pop_front() == Some(id)
            }
        );
    }
}
