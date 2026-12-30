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

type Links = [(Window, Option<Window>)];
type Group = fn(&Links) -> Vec<Window>;

fn owned(links: &Links) -> impl Iterator<Item = (Window, Window)> + '_ {
    links
        .iter()
        .filter_map(|&(window, owner)| owner.map(|owner| (owner, window)))
}

fn scan(links: &Links, parent: Window) -> impl Iterator<Item = Window> + '_ {
    links
        .iter()
        .filter(move |(_, owner)| *owner == Some(parent))
        .map(|&(window, _)| window)
}

fn children_map(links: &Links) -> Vec<Window> {
    let mut children: HashMap<Window, Vec<Window>> = HashMap::new();
    for (owner, window) in owned(links) {
        children.entry(owner).or_default().push(window);
    }
    transient_closure(1, |parent| {
        children.get(&parent).into_iter().flatten().copied()
    })
}

fn btree_children(links: &Links) -> Vec<Window> {
    let mut children: BTreeMap<Window, Vec<Window>> = BTreeMap::new();
    for (owner, window) in owned(links) {
        children.entry(owner).or_default().push(window);
    }
    transient_closure(1, |parent| {
        children.get(&parent).into_iter().flatten().copied()
    })
}

fn sorted_pairs(links: &Links) -> Vec<Window> {
    let mut pairs: Vec<(Window, Window)> = owned(links).collect();
    pairs.sort_by_key(|pair| pair.0);
    transient_closure(1, |parent| {
        let from = pairs.partition_point(|pair| pair.0 < parent);
        pairs[from..]
            .iter()
            .take_while(move |pair| pair.0 == parent)
            .map(|pair| pair.1)
    })
}

fn owned_links_scan(links: &Links) -> Vec<Window> {
    let pairs: Vec<(Window, Window)> = owned(links).collect();
    transient_closure(1, |parent| {
        pairs
            .iter()
            .filter(move |pair| pair.0 == parent)
            .map(|pair| pair.1)
    })
}

fn seen_set(links: &Links) -> Vec<Window> {
    let mut group = vec![1];
    let mut seen: HashSet<Window> = HashSet::from([1]);
    let mut next = 0;
    while next < group.len() {
        let parent = group[next];
        next += 1;
        group.extend(scan(links, parent).filter(|&child| seen.insert(child)));
    }
    group.split_off(1)
}

/// Window ids are dense in this input, so a flag per id replaces the lookup.
fn seen_flags(links: &Links) -> Vec<Window> {
    let mut seen = vec![false; links.len() + 1];
    seen[1] = true;
    let mut group = vec![1];
    let mut next = 0;
    while next < group.len() {
        let parent = group[next];
        next += 1;
        for child in scan(links, parent) {
            if !std::mem::replace(&mut seen[child as usize], true) {
                group.push(child);
            }
        }
    }
    group.split_off(1)
}

fn queue_walk(links: &Links) -> Vec<Window> {
    let mut queue = VecDeque::from([1]);
    let mut group: Vec<Window> = Vec::new();
    while let Some(parent) = queue.pop_front() {
        for child in scan(links, parent) {
            if child != 1 && !group.contains(&child) {
                group.push(child);
                queue.push_back(child);
            }
        }
    }
    group
}

fn level_by_level(links: &Links) -> Vec<Window> {
    let mut group: Vec<Window> = Vec::new();
    let mut level = vec![1];
    while !level.is_empty() {
        let mut deeper = Vec::new();
        for &parent in &level {
            for child in scan(links, parent) {
                if child != 1 && !group.contains(&child) {
                    group.push(child);
                    deeper.push(child);
                }
            }
        }
        level = deeper;
    }
    group
}

/// First-child and next-sibling arrays, built back to front to keep link order.
fn sibling_arrays(links: &Links) -> Vec<Window> {
    let mut first = vec![0; links.len() + 1];
    let mut sibling = vec![0; links.len() + 1];
    for &(window, owner) in links.iter().rev() {
        if let Some(owner) = owner {
            sibling[window as usize] = first[owner as usize];
            first[owner as usize] = window;
        }
    }
    let sibling = &sibling;
    transient_closure(1, |parent| {
        std::iter::successors(Some(first[parent as usize]), move |&at| {
            Some(sibling[at as usize])
        })
        .take_while(|&at| at != 0)
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_transient_group() {
    let variants: [(&str, Group); 9] = [
        ("children_map", children_map),
        ("btree_children", btree_children),
        ("sorted_pairs", sorted_pairs),
        ("owned_links_scan", owned_links_scan),
        ("seen_set", seen_set),
        ("seen_flags", seen_flags),
        ("queue_walk", queue_walk),
        ("level_by_level", level_by_level),
        ("sibling_arrays", sibling_arrays),
    ];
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
        let expected = transient_closure(1, |parent| scan(&links, parent));
        harness::bench("transient_group", "current", n as usize, || {
            black_box(transient_closure(black_box(1), |parent| {
                scan(&links, parent)
            }));
        });
        for (name, group) in variants {
            assert_eq!(group(&links), expected, "{name} {n}");
            harness::bench("transient_group", name, n as usize, || {
                black_box(group(black_box(&links)));
            });
        }
    }
}
