//! Benchmarks for focus, stacking, alt-tab and workspace paths (`scripts/bench-areas`).
//! Pure in-process.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hint::black_box;

use super::publish::{desktop_geometry_payload, desktop_viewport_payload};
use super::stack_layer::{RootEntry, StackLayer, cards_to_raise, layer_moves, layers_misplaced};
use super::switcher::{Mru, switcher_order};
use super::transient_group::transient_closure;
use super::*;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// Client windows are `1..=n`, their frames `100_000 + client`.
fn frames(n: usize) -> Vec<Window> {
    (1..=n as u32).map(|c| 100_000 + c).collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_stack_layers() {
    for n in [12, 500] {
        let tree = frames(n);
        let hash: HashMap<Window, Window> = tree.iter().map(|&f| (f, f - 100_000)).collect();
        let btree: BTreeMap<Window, Window> = hash.iter().map(|(&f, &c)| (f, c)).collect();
        let sorted: Vec<(Window, Window)> = btree.iter().map(|(&f, &c)| (f, c)).collect();
        let layers: HashMap<Window, StackLayer> = HashMap::from([(1, StackLayer::Above)]);
        let layer_of = |client: &Window| layers.get(client).copied();

        harness::bench("layer_snapshot", "current_hashmap", n, || {
            let ordered: Vec<_> = black_box(&tree)
                .iter()
                .filter_map(|f| hash.get(f).map(|c| (*f, layer_of(c))))
                .collect();
            black_box(layers_misplaced(&ordered));
        });
        harness::bench("layer_snapshot", "btreemap", n, || {
            let ordered: Vec<_> = black_box(&tree)
                .iter()
                .filter_map(|f| btree.get(f).map(|c| (*f, layer_of(c))))
                .collect();
            black_box(layers_misplaced(&ordered));
        });
        harness::bench("layer_snapshot", "sorted_vec", n, || {
            let ordered: Vec<_> = black_box(&tree)
                .iter()
                .filter_map(|f| {
                    let at = sorted.binary_search_by_key(f, |pair| pair.0).ok()?;
                    Some((*f, layer_of(&sorted[at].1)))
                })
                .collect();
            black_box(layers_misplaced(&ordered));
        });
        harness::bench("layer_snapshot", "no_alloc_scan", n, || {
            let mut previous = 0_u8;
            let mut misplaced = false;
            for client in black_box(&tree).iter().filter_map(|f| hash.get(f)) {
                let rank = match layer_of(client) {
                    Some(StackLayer::Below) => 0,
                    None => 1,
                    Some(StackLayer::Above) => 2,
                };
                misplaced |= rank < previous;
                previous = rank;
            }
            black_box(misplaced);
        });

        let stack: Vec<_> = tree
            .iter()
            .enumerate()
            .map(|(i, &f)| (f, (i % 7 == 0).then_some(StackLayer::Above)))
            .collect();
        harness::bench("layer_moves", "current", n, || {
            black_box(layer_moves(black_box(&stack)));
        });

        let cards: Vec<_> = tree
            .iter()
            .enumerate()
            .map(|(i, &window)| RootEntry {
                window,
                card: i == n / 2,
            })
            .collect();
        harness::bench("cards_to_raise", "current", n, || {
            black_box(cards_to_raise(black_box(&cards)));
        });
    }
}

/// The previous `Mru::touch`: remove, shift everything, insert.
fn touch_retain_insert(order: &mut Vec<Window>, window: Window) {
    order.retain(|&known| known != window);
    order.insert(0, window);
    order.truncate(64);
}

#[test]
#[ignore = "benchmark"]
fn bench_mru_touch() {
    // The history is capped at 64 entries.
    for n in [8_u32, 64] {
        let mut mru = Mru::default();
        let mut vec: Vec<Window> = Vec::new();
        let mut deque: VecDeque<Window> = VecDeque::new();
        for window in 1..=n {
            mru.touch(window);
            touch_retain_insert(&mut vec, window);
            deque.push_front(window);
        }
        let mut next = 0_u32;
        harness::bench("mru_touch", "current_rotate", n as usize, || {
            next = next % n + 1;
            mru.touch(black_box(next));
        });
        harness::bench("mru_touch", "retain_insert", n as usize, || {
            next = next % n + 1;
            touch_retain_insert(&mut vec, black_box(next));
        });
        harness::bench("mru_touch", "vecdeque", n as usize, || {
            next = next % n + 1;
            let window = black_box(next);
            if let Some(at) = deque.iter().position(|&known| known == window) {
                deque.remove(at);
            }
            deque.push_front(window);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_switcher_order() {
    for n in [12_u32, 500] {
        let mru: Vec<Window> = (1..=n.min(64)).collect();
        let stack: Vec<Window> = (1..=n).rev().collect();
        let eligible = |w: Window| w % 5 != 0;
        harness::bench("switcher_order", "current", n as usize, || {
            black_box(switcher_order(black_box(&mru), black_box(&stack), eligible));
        });
        harness::bench("switcher_order", "hashset_seen", n as usize, || {
            let mut seen = HashSet::with_capacity(stack.len());
            let out: Vec<Window> = black_box(&mru)
                .iter()
                .chain(black_box(&stack))
                .copied()
                .filter(|&w| eligible(w) && seen.insert(w))
                .collect();
            black_box(out);
        });
        harness::bench("switcher_order", "mru_contains", n as usize, || {
            let mut out: Vec<Window> = black_box(&mru)
                .iter()
                .copied()
                .filter(|&w| eligible(w))
                .collect();
            out.extend(
                black_box(&stack)
                    .iter()
                    .copied()
                    .filter(|&w| eligible(w) && !mru.contains(&w)),
            );
            black_box(out);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_transient_group() {
    for n in [12_u32, 500] {
        // Every fourth window is a transient of window 1; window 3 follows window 4.
        let links: Vec<(Window, Option<Window>)> = (1..=n)
            .map(|w| {
                let owner = if w == 3 {
                    Some(4)
                } else {
                    (w % 4 == 0).then_some(1)
                };
                (w, owner)
            })
            .collect();
        harness::bench("transient_group", "current_scan", n as usize, || {
            black_box(transient_closure(black_box(1), |parent| {
                links
                    .iter()
                    .filter(move |(_, owner)| *owner == Some(parent))
                    .map(|&(window, _)| window)
            }));
        });
        harness::bench("transient_group", "children_map", n as usize, || {
            let mut children: HashMap<Window, Vec<Window>> = HashMap::new();
            for &(window, owner) in black_box(&links) {
                if let Some(owner) = owner {
                    children.entry(owner).or_default().push(window);
                }
            }
            black_box(transient_closure(black_box(1), |parent| {
                children.get(&parent).into_iter().flatten().copied()
            }));
        });
        harness::bench("transient_group", "no_owner_early_out", n as usize, || {
            let any = black_box(&links)
                .iter()
                .any(|(_, owner)| *owner == Some(black_box(2)));
            black_box(any);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_client_list_publish() {
    for n in [12, 500] {
        let tree = frames(n);
        let map: HashMap<Window, Window> = tree.iter().map(|&f| (f, f - 100_000)).collect();
        let managed: Vec<Window> = (1..=n as u32).collect();
        let published = (managed.clone(), managed.clone());
        harness::bench("client_list_unchanged", "current", n, || {
            let stacking: Vec<Window> = black_box(&tree)
                .iter()
                .filter_map(|f| map.get(f).copied())
                .collect();
            let list: Vec<Window> = black_box(&managed)
                .iter()
                .copied()
                .filter(|w| map.contains_key(&(w + 100_000)))
                .collect();
            black_box(client_list_needs_publish(
                Some(&published),
                &list,
                &stacking,
            ));
        });
        harness::bench("client_list_unchanged", "compare_in_place", n, || {
            let same = black_box(&tree)
                .iter()
                .filter_map(|f| map.get(f).copied())
                .eq(published.1.iter().copied())
                && black_box(&managed)
                    .iter()
                    .copied()
                    .filter(|w| map.contains_key(&(w + 100_000)))
                    .eq(published.0.iter().copied());
            black_box(same);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_desktop_payloads() {
    let screen = Rect {
        x: 0,
        y: 0,
        width: 3840,
        height: 1080,
    };
    for count in [4, 32] {
        harness::bench("desktop_payloads", "current", count, || {
            let count = black_box(count);
            black_box(desktop_geometry_payload(count, screen));
            black_box(desktop_viewport_payload(count, screen));
            black_box(desktop_names_payload(count));
        });
        harness::bench("desktop_payloads", "names_one_buffer", count, || {
            use std::io::Write as _;
            let count = black_box(count);
            black_box(desktop_geometry_payload(count, screen));
            black_box(desktop_viewport_payload(count, screen));
            let mut names = Vec::with_capacity(count * 16);
            for index in 1..=count {
                let _ = write!(names, "Workspace {index}\0");
            }
            black_box(names);
        });
    }
}
