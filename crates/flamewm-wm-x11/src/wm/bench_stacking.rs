//! Benchmarks for focus, stacking, alt-tab and workspace paths (`scripts/bench-areas`).
//!
#![allow(clippy::items_after_statements, clippy::linkedlist)] // bench scaffolding
//! Pure in-process.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hint::black_box;

use super::publish::{desktop_geometry_payload, desktop_viewport_payload};
use super::stack_layer::{
    LayerMove, RootEntry, StackLayer, cards_to_raise, layer_moves, layers_misplaced,
};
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

type Snapshot = fn(&[Window], &HashMap<Window, Window>, &HashMap<Window, StackLayer>) -> bool;

fn rank_of(layer: Option<StackLayer>) -> u8 {
    match layer {
        Some(StackLayer::Below) => 0,
        None => 1,
        Some(StackLayer::Above) => 2,
    }
}

fn ranks<'a>(
    tree: &'a [Window],
    clients: &'a HashMap<Window, Window>,
    layers: &'a HashMap<Window, StackLayer>,
) -> impl DoubleEndedIterator<Item = u8> + 'a {
    tree.iter()
        .filter_map(|f| clients.get(f))
        .map(|c| rank_of(layers.get(c).copied()))
}

fn snap_is_sorted(
    t: &[Window],
    c: &HashMap<Window, Window>,
    l: &HashMap<Window, StackLayer>,
) -> bool {
    !ranks(t, c, l).is_sorted()
}

fn snap_collected_windows(
    t: &[Window],
    c: &HashMap<Window, Window>,
    l: &HashMap<Window, StackLayer>,
) -> bool {
    let all: Vec<u8> = ranks(t, c, l).collect();
    all.windows(2).any(|p| p[0] > p[1])
}

fn snap_try_fold(
    t: &[Window],
    c: &HashMap<Window, Window>,
    l: &HashMap<Window, StackLayer>,
) -> bool {
    ranks(t, c, l)
        .try_fold(0, |last, rank| (rank >= last).then_some(rank))
        .is_none()
}

fn snap_reverse_min(
    t: &[Window],
    c: &HashMap<Window, Window>,
    l: &HashMap<Window, StackLayer>,
) -> bool {
    let mut lowest = u8::MAX;
    ranks(t, c, l).rev().any(|rank| {
        let bad = rank > lowest;
        lowest = lowest.min(rank);
        bad
    })
}

fn snap_running_max(
    t: &[Window],
    c: &HashMap<Window, Window>,
    l: &HashMap<Window, StackLayer>,
) -> bool {
    let mut highest = 0;
    ranks(t, c, l).any(|rank| {
        let bad = rank < highest;
        highest = highest.max(rank);
        bad
    })
}

fn snap_peekable(
    t: &[Window],
    c: &HashMap<Window, Window>,
    l: &HashMap<Window, StackLayer>,
) -> bool {
    let mut all = ranks(t, c, l).peekable();
    while let Some(rank) = all.next() {
        if all.peek().is_some_and(|&next| next < rank) {
            return true;
        }
    }
    false
}

#[test]
#[ignore = "benchmark"]
fn bench_layer_snapshot_variants() {
    let variants: [(&str, Snapshot); 6] = [
        ("is_sorted", snap_is_sorted),
        ("collected_windows", snap_collected_windows),
        ("try_fold", snap_try_fold),
        ("reverse_min", snap_reverse_min),
        ("running_max", snap_running_max),
        ("peekable", snap_peekable),
    ];
    for n in [12, 500] {
        let tree = frames(n);
        let clients: HashMap<Window, Window> = tree.iter().map(|&f| (f, f - 100_000)).collect();
        let layers: HashMap<Window, StackLayer> = HashMap::from([(1, StackLayer::Above)]);
        let ordered: Vec<_> = tree
            .iter()
            .filter_map(|f| clients.get(f).map(|c| (*f, layers.get(c).copied())))
            .collect();
        let expected = layers_misplaced(&ordered);
        for (name, run) in variants {
            assert_eq!(run(&tree, &clients, &layers), expected, "{name} {n}");
            harness::bench("layer_snapshot", name, n, || {
                black_box(run(black_box(&tree), &clients, &layers));
            });
        }
    }
}

type Layered = [(Window, Option<StackLayer>)];
type Plan = fn(&Layered) -> Vec<LayerMove>;

fn anchor_at(stack: &Layered) -> Option<usize> {
    stack.iter().position(|p| p.1 != Some(StackLayer::Below))
}

fn under(frame: Window, sibling: Window) -> LayerMove {
    LayerMove::Under { frame, sibling }
}

fn moves_two_loops(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &(frame, layer) in &stack[at..] {
        if layer == Some(StackLayer::Below) {
            out.push(under(frame, stack[at].0));
        }
    }
    for &(frame, layer) in &stack[at..] {
        if layer == Some(StackLayer::Above) {
            out.push(LayerMove::Top { frame });
        }
    }
    out
}

fn moves_presized(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(stack.len() - at);
    out.extend(
        stack[at..]
            .iter()
            .filter(|p| p.1 == Some(StackLayer::Below))
            .map(|p| under(p.0, stack[at].0)),
    );
    out.extend(
        stack[at..]
            .iter()
            .filter(|p| p.1 == Some(StackLayer::Above))
            .map(|p| LayerMove::Top { frame: p.0 }),
    );
    out
}

fn moves_one_pass_two_vecs(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let mut unders = Vec::new();
    let mut tops = Vec::new();
    for &(frame, layer) in &stack[at..] {
        match layer {
            Some(StackLayer::Below) => unders.push(under(frame, stack[at].0)),
            Some(StackLayer::Above) => tops.push(LayerMove::Top { frame }),
            None => {}
        }
    }
    unders.append(&mut tops);
    unders
}

fn moves_insert_cursor(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut unders = 0;
    for &(frame, layer) in &stack[at..] {
        match layer {
            Some(StackLayer::Below) => {
                out.insert(unders, under(frame, stack[at].0));
                unders += 1;
            }
            Some(StackLayer::Above) => out.push(LayerMove::Top { frame }),
            None => {}
        }
    }
    out
}

fn moves_phase_flat_map(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    [StackLayer::Below, StackLayer::Above]
        .into_iter()
        .flat_map(|phase| {
            stack[at..]
                .iter()
                .filter(move |p| p.1 == Some(phase))
                .map(move |p| match phase {
                    StackLayer::Below => under(p.0, stack[at].0),
                    StackLayer::Above => LayerMove::Top { frame: p.0 },
                })
        })
        .collect()
}

fn moves_partition(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    type Refs<'a> = Vec<&'a (Window, Option<StackLayer>)>;
    let (unders, tops): (Refs, Refs) = stack[at..]
        .iter()
        .filter(|p| p.1.is_some())
        .partition(|p| p.1 == Some(StackLayer::Below));
    unders
        .iter()
        .map(|p| under(p.0, stack[at].0))
        .chain(tops.iter().map(|p| LayerMove::Top { frame: p.0 }))
        .collect()
}

fn moves_stable_sort(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let mut wanted: Vec<_> = stack[at..].iter().filter(|p| p.1.is_some()).collect();
    wanted.sort_by_key(|p| p.1 == Some(StackLayer::Above));
    wanted
        .into_iter()
        .map(|p| match p.1 {
            Some(StackLayer::Below) => under(p.0, stack[at].0),
            _ => LayerMove::Top { frame: p.0 },
        })
        .collect()
}

fn moves_fold(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let out = stack[at..].iter().fold(Vec::new(), |mut out, p| {
        if p.1 == Some(StackLayer::Below) {
            out.push(under(p.0, anchor));
        }
        out
    });
    stack[at..].iter().fold(out, |mut out, p| {
        if p.1 == Some(StackLayer::Above) {
            out.push(LayerMove::Top { frame: p.0 });
        }
        out
    })
}

fn moves_index_lists(stack: &Layered) -> Vec<LayerMove> {
    let Some(at) = anchor_at(stack) else {
        return Vec::new();
    };
    let unders: Vec<usize> = (at..stack.len())
        .filter(|&i| stack[i].1 == Some(StackLayer::Below))
        .collect();
    let mut out: Vec<LayerMove> = unders
        .into_iter()
        .map(|i| under(stack[i].0, stack[at].0))
        .collect();
    out.extend(
        (at..stack.len())
            .filter(|&i| stack[i].1 == Some(StackLayer::Above))
            .map(|i| LayerMove::Top { frame: stack[i].0 }),
    );
    out
}

type Cards = fn(&[RootEntry]) -> Vec<Window>;

fn card_windows(stack: &[RootEntry]) -> Vec<Window> {
    stack.iter().filter(|e| e.card).map(|e| e.window).collect()
}

fn cards_seen_flag(stack: &[RootEntry]) -> Vec<Window> {
    let mut seen = false;
    for entry in stack {
        if entry.card {
            seen = true;
        } else if seen {
            return card_windows(stack);
        }
    }
    Vec::new()
}

fn cards_positions(stack: &[RootEntry]) -> Vec<Window> {
    let first = stack.iter().position(|e| e.card);
    let last = stack.iter().rposition(|e| !e.card);
    match (first, last) {
        (Some(first), Some(last)) if first < last => card_windows(stack),
        _ => Vec::new(),
    }
}

fn cards_collect_first(stack: &[RootEntry]) -> Vec<Window> {
    let cards = card_windows(stack);
    let tail = stack.len() - cards.len();
    if stack[tail..].iter().all(|e| e.card) {
        Vec::new()
    } else {
        cards
    }
}

fn cards_adjacent_pair(stack: &[RootEntry]) -> Vec<Window> {
    if stack.windows(2).any(|p| p[0].card && !p[1].card) {
        card_windows(stack)
    } else {
        Vec::new()
    }
}

fn cards_reverse_walk(stack: &[RootEntry]) -> Vec<Window> {
    let mut below = stack.iter().rev().skip_while(|e| e.card);
    if below.any(|e| e.card) {
        card_windows(stack)
    } else {
        Vec::new()
    }
}

fn cards_is_sorted(stack: &[RootEntry]) -> Vec<Window> {
    if stack.is_sorted_by_key(|e| e.card) {
        Vec::new()
    } else {
        card_windows(stack)
    }
}

fn cards_from_first(stack: &[RootEntry]) -> Vec<Window> {
    match stack.iter().position(|e| e.card) {
        Some(first) if !stack[first..].iter().all(|e| e.card) => card_windows(&stack[first..]),
        _ => Vec::new(),
    }
}

fn cards_fold(stack: &[RootEntry]) -> Vec<Window> {
    let (cards, misplaced) =
        stack
            .iter()
            .fold((Vec::new(), false), |(mut cards, mut misplaced), e| {
                if e.card {
                    cards.push(e.window);
                } else {
                    misplaced |= !cards.is_empty();
                }
                (cards, misplaced)
            });
    if misplaced { cards } else { Vec::new() }
}

fn cards_skip_while(stack: &[RootEntry]) -> Vec<Window> {
    let mut rest = stack.iter().skip_while(|e| !e.card);
    if rest.clone().all(|e| e.card) {
        return Vec::new();
    }
    rest.by_ref().filter(|e| e.card).map(|e| e.window).collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_layer_plan_variants() {
    let plans: [(&str, Plan); 9] = [
        ("two_loops", moves_two_loops),
        ("presized", moves_presized),
        ("one_pass_two_vecs", moves_one_pass_two_vecs),
        ("insert_cursor", moves_insert_cursor),
        ("phase_flat_map", moves_phase_flat_map),
        ("partition", moves_partition),
        ("stable_sort", moves_stable_sort),
        ("fold", moves_fold),
        ("index_lists", moves_index_lists),
    ];
    let raisers: [(&str, Cards); 9] = [
        ("seen_flag", cards_seen_flag),
        ("positions", cards_positions),
        ("collect_first", cards_collect_first),
        ("adjacent_pair", cards_adjacent_pair),
        ("reverse_walk", cards_reverse_walk),
        ("is_sorted", cards_is_sorted),
        ("from_first", cards_from_first),
        ("fold", cards_fold),
        ("skip_while", cards_skip_while),
    ];
    for n in [12, 500] {
        let tree = frames(n);
        let stack: Vec<_> = tree
            .iter()
            .enumerate()
            .map(|(i, &f)| (f, (i % 7 == 0).then_some(StackLayer::Above)))
            .collect();
        let expected = layer_moves(&stack);
        for (name, plan) in plans {
            assert_eq!(plan(&stack), expected, "{name} {n}");
            harness::bench("layer_moves", name, n, || {
                black_box(plan(black_box(&stack)));
            });
        }
        let cards: Vec<_> = tree
            .iter()
            .enumerate()
            .map(|(i, &window)| RootEntry {
                window,
                card: i == n / 2,
            })
            .collect();
        let expected = cards_to_raise(&cards);
        for (name, raise) in raisers {
            assert_eq!(raise(&cards), expected, "{name} {n}");
            harness::bench("cards_to_raise", name, n, || {
                black_box(raise(black_box(&cards)));
            });
        }
    }
}

trait Touch {
    fn touch(&mut self, window: Window);
    fn list(&self) -> Vec<Window>;
}

/// Most recent first; find, remove, insert.
#[derive(Default)]
struct RemoveInsert(Vec<Window>);

impl Touch for RemoveInsert {
    fn touch(&mut self, window: Window) {
        if let Some(at) = self.0.iter().position(|&w| w == window) {
            self.0.remove(at);
        }
        self.0.insert(0, window);
        self.0.truncate(64);
    }
    fn list(&self) -> Vec<Window> {
        self.0.clone()
    }
}

#[derive(Default)]
struct SwapDown(Vec<Window>);

impl Touch for SwapDown {
    fn touch(&mut self, window: Window) {
        let mut carry = window;
        for slot in &mut self.0 {
            std::mem::swap(slot, &mut carry);
            if carry == window {
                return;
            }
        }
        if self.0.len() < 64 {
            self.0.push(carry);
        }
    }
    fn list(&self) -> Vec<Window> {
        self.0.clone()
    }
}

#[derive(Default)]
struct CopyWithin(Vec<Window>);

impl Touch for CopyWithin {
    fn touch(&mut self, window: Window) {
        let at = if let Some(at) = self.0.iter().position(|&w| w == window) {
            at
        } else {
            if self.0.len() < 64 {
                self.0.push(0);
            }
            self.0.len() - 1
        };
        self.0.copy_within(..at, 1);
        self.0[0] = window;
    }
    fn list(&self) -> Vec<Window> {
        self.0.clone()
    }
}

/// Most recent last.
#[derive(Default)]
struct TailVec(Vec<Window>);

impl Touch for TailVec {
    fn touch(&mut self, window: Window) {
        if let Some(at) = self.0.iter().rposition(|&w| w == window) {
            self.0[at..].rotate_left(1);
        } else {
            if self.0.len() == 64 {
                self.0.remove(0);
            }
            self.0.push(window);
        }
    }
    fn list(&self) -> Vec<Window> {
        self.0.iter().rev().copied().collect()
    }
}

struct FixedArray {
    slots: [Window; 64],
    len: usize,
}

impl Touch for FixedArray {
    fn touch(&mut self, window: Window) {
        let at = if let Some(at) = self.slots[..self.len].iter().position(|&w| w == window) {
            at
        } else {
            self.len = (self.len + 1).min(64);
            self.len - 1
        };
        self.slots.copy_within(..at, 1);
        self.slots[0] = window;
    }
    fn list(&self) -> Vec<Window> {
        self.slots[..self.len].to_vec()
    }
}

#[derive(Default)]
struct Linked(std::collections::LinkedList<Window>);

impl Touch for Linked {
    fn touch(&mut self, window: Window) {
        if let Some(at) = self.0.iter().position(|&w| w == window) {
            let mut tail = self.0.split_off(at);
            tail.pop_front();
            self.0.append(&mut tail);
        }
        self.0.push_front(window);
        if self.0.len() > 64 {
            self.0.pop_back();
        }
    }
    fn list(&self) -> Vec<Window> {
        self.0.iter().copied().collect()
    }
}

/// Last-touch stamp per window; ordering is paid only when read.
#[derive(Default)]
struct Stamps {
    clock: u64,
    seen: HashMap<Window, u64>,
}

impl Touch for Stamps {
    fn touch(&mut self, window: Window) {
        self.clock += 1;
        self.seen.insert(window, self.clock);
        if self.seen.len() > 64
            && let Some(&old) = self.seen.iter().min_by_key(|e| e.1).map(|e| e.0)
        {
            self.seen.remove(&old);
        }
    }
    fn list(&self) -> Vec<Window> {
        let mut all: Vec<(u64, Window)> = self.seen.iter().map(|(&w, &at)| (at, w)).collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        all.into_iter().map(|e| e.1).collect()
    }
}

fn run_touch(name: &str, n: u32, mut history: impl Touch) {
    let mut mru = Mru::default();
    for window in 1..=n {
        mru.touch(window);
        history.touch(window);
    }
    for step in 0..n * 3 {
        let window = step % n + 1;
        mru.touch(window);
        history.touch(window);
        assert_eq!(history.list(), mru.order(), "{name} {n}");
    }
    let mut next = 0_u32;
    harness::bench("mru_touch", name, n as usize, || {
        next = next % n + 1;
        history.touch(black_box(next));
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_mru_touch_variants() {
    for n in [8_u32, 64] {
        run_touch("remove_insert", n, RemoveInsert::default());
        run_touch("swap_down", n, SwapDown::default());
        run_touch("copy_within", n, CopyWithin::default());
        run_touch("tail_vec", n, TailVec::default());
        run_touch(
            "fixed_array",
            n,
            FixedArray {
                slots: [0; 64],
                len: 0,
            },
        );
        run_touch("linked_list", n, Linked::default());
        run_touch("stamps", n, Stamps::default());
    }
}

struct ListInput {
    tree: Vec<Window>,
    map: HashMap<Window, Window>,
    managed: Vec<Window>,
    published: (Vec<Window>, Vec<Window>),
}

impl ListInput {
    fn stacking(&self) -> impl DoubleEndedIterator<Item = Window> + '_ {
        self.tree.iter().filter_map(|f| self.map.get(f).copied())
    }

    fn list(&self) -> impl DoubleEndedIterator<Item = Window> + '_ {
        self.managed
            .iter()
            .copied()
            .filter(|w| self.map.contains_key(&(w + 100_000)))
    }
}

type Publish = fn(&ListInput) -> bool;

fn publish_stacking_first(i: &ListInput) -> bool {
    let stacking: Vec<Window> = i.stacking().collect();
    if stacking != i.published.1 {
        return true;
    }
    let list: Vec<Window> = i.list().collect();
    list != i.published.0
}

fn publish_reversed(i: &ListInput) -> bool {
    !i.stacking().rev().eq(i.published.1.iter().rev().copied())
        || !i.list().rev().eq(i.published.0.iter().rev().copied())
}

fn publish_shared_buffer(i: &ListInput) -> bool {
    let mut buffer = Vec::with_capacity(i.tree.len());
    buffer.extend(i.stacking());
    if buffer != i.published.1 {
        return true;
    }
    buffer.clear();
    buffer.extend(i.list());
    buffer != i.published.0
}

fn publish_cursor(i: &ListInput) -> bool {
    fn differs(mut now: impl Iterator<Item = Window>, old: &[Window]) -> bool {
        let mut at = 0;
        let matched = now.all(|w| {
            let same = old.get(at) == Some(&w);
            at += 1;
            same
        });
        !matched || at != old.len()
    }
    differs(i.stacking(), &i.published.1) || differs(i.list(), &i.published.0)
}

fn publish_drive_old(i: &ListInput) -> bool {
    fn differs(mut now: impl Iterator<Item = Window>, old: &[Window]) -> bool {
        old.iter().any(|&w| now.next() != Some(w)) || now.next().is_some()
    }
    differs(i.stacking(), &i.published.1) || differs(i.list(), &i.published.0)
}

fn publish_counts_first(i: &ListInput) -> bool {
    i.stacking().count() != i.published.1.len()
        || i.list().count() != i.published.0.len()
        || i.stacking().zip(&i.published.1).any(|(a, &b)| a != b)
        || i.list().zip(&i.published.0).any(|(a, &b)| a != b)
}

fn publish_client_set(i: &ListInput) -> bool {
    let known: HashSet<Window> = i.map.values().copied().collect();
    !i.stacking().eq(i.published.1.iter().copied())
        || !i.managed.iter().copied().filter(|w| known.contains(w)).eq(i
            .published
            .0
            .iter()
            .copied())
}

fn publish_hash_pair(i: &ListInput) -> bool {
    let now: (VecDeque<Window>, VecDeque<Window>) = (i.list().collect(), i.stacking().collect());
    !now.0.iter().eq(&i.published.0) || !now.1.iter().eq(&i.published.1)
}

#[test]
#[ignore = "benchmark"]
fn bench_client_list_variants() {
    let variants: [(&str, Publish); 8] = [
        ("stacking_first", publish_stacking_first),
        ("reversed", publish_reversed),
        ("shared_buffer", publish_shared_buffer),
        ("cursor", publish_cursor),
        ("drive_published", publish_drive_old),
        ("counts_first", publish_counts_first),
        ("client_set", publish_client_set),
        ("vecdeque_pair", publish_hash_pair),
    ];
    for n in [12, 500] {
        let tree = frames(n);
        let managed: Vec<Window> = (1..=n as u32).collect();
        let input = ListInput {
            map: tree.iter().map(|&f| (f, f - 100_000)).collect(),
            tree,
            published: (managed.clone(), managed.clone()),
            managed,
        };
        let list: Vec<Window> = input.list().collect();
        let stacking: Vec<Window> = input.stacking().collect();
        let expected = client_list_needs_publish(Some(&input.published), &list, &stacking);
        for (name, run) in variants {
            assert_eq!(run(&input), expected, "{name} {n}");
            harness::bench("client_list_unchanged", name, n, || {
                black_box(run(black_box(&input)));
            });
        }
    }
}

type Payloads = ([u32; 2], Vec<u32>, Vec<u8>);
type Desktop = fn(usize, Rect) -> Payloads;

fn origin(index: usize, columns: usize, screen: Rect) -> [u32; 2] {
    [
        ((index % columns) as u32).saturating_mul(screen.width),
        ((index / columns) as u32).saturating_mul(screen.height),
    ]
}

fn geometry_and_viewport(count: usize, screen: Rect) -> ([u32; 2], Vec<u32>) {
    (
        desktop_geometry_payload(count, screen),
        desktop_viewport_payload(count, screen),
    )
}

fn names_push_str(count: usize, screen: Rect) -> Payloads {
    let (geometry, viewport) = geometry_and_viewport(count, screen);
    let mut names = String::new();
    for index in 1..=count {
        names.push_str("Workspace ");
        names.push_str(&index.to_string());
        names.push('\0');
    }
    (geometry, viewport, names.into_bytes())
}

fn names_join(count: usize, screen: Rect) -> Payloads {
    let (geometry, viewport) = geometry_and_viewport(count, screen);
    let all: Vec<String> = (1..=count).map(|i| format!("Workspace {i}\0")).collect();
    (geometry, viewport, all.concat().into_bytes())
}

fn names_collect_string(count: usize, screen: Rect) -> Payloads {
    let (geometry, viewport) = geometry_and_viewport(count, screen);
    let names: String = (1..=count).map(|i| format!("Workspace {i}\0")).collect();
    (geometry, viewport, names.into_bytes())
}

fn names_manual_digits(count: usize, screen: Rect) -> Payloads {
    let (geometry, viewport) = geometry_and_viewport(count, screen);
    let mut names = Vec::with_capacity(count * 16);
    for index in 1..=count {
        names.extend_from_slice(b"Workspace ");
        let mut digits = [0_u8; 20];
        let mut at = digits.len();
        let mut rest = index;
        while rest > 0 {
            at -= 1;
            digits[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        names.extend_from_slice(&digits[at..]);
        names.push(0);
    }
    (geometry, viewport, names)
}

fn viewport_push(count: usize, screen: Rect) -> Payloads {
    let columns = flamewm_api::workspace::workspace_columns(count);
    let mut viewport = Vec::with_capacity(count * 2);
    for index in 0..count {
        viewport.extend_from_slice(&origin(index, columns, screen));
    }
    (
        desktop_geometry_payload(count, screen),
        viewport,
        desktop_names_payload(count),
    )
}

fn viewport_rows(count: usize, screen: Rect) -> Payloads {
    let columns = flamewm_api::workspace::workspace_columns(count);
    let mut viewport = Vec::with_capacity(count * 2);
    let mut left = count;
    let mut y = 0_u32;
    while left > 0 {
        let mut x = 0_u32;
        for _ in 0..left.min(columns) {
            viewport.extend_from_slice(&[x, y]);
            x = x.saturating_add(screen.width);
        }
        left -= left.min(columns);
        y = y.saturating_add(screen.height);
    }
    (
        desktop_geometry_payload(count, screen),
        viewport,
        desktop_names_payload(count),
    )
}

fn viewport_indexed(count: usize, screen: Rect) -> Payloads {
    let columns = flamewm_api::workspace::workspace_columns(count);
    let mut viewport = vec![0_u32; count * 2];
    for (index, cell) in viewport.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        cell.copy_from_slice(&origin(index, columns, screen));
    }
    (
        desktop_geometry_payload(count, screen),
        viewport,
        desktop_names_payload(count),
    )
}

fn viewport_array_map(count: usize, screen: Rect) -> Payloads {
    let columns = flamewm_api::workspace::workspace_columns(count);
    let cells: Vec<[u32; 2]> = (0..count).map(|i| origin(i, columns, screen)).collect();
    (
        desktop_geometry_payload(count, screen),
        cells.concat(),
        desktop_names_payload(count),
    )
}

#[test]
#[ignore = "benchmark"]
fn bench_desktop_payload_variants() {
    let variants: [(&str, Desktop); 8] = [
        ("names_push_str", names_push_str),
        ("names_concat", names_join),
        ("names_collect_string", names_collect_string),
        ("names_manual_digits", names_manual_digits),
        ("viewport_push", viewport_push),
        ("viewport_rows", viewport_rows),
        ("viewport_chunks_mut", viewport_indexed),
        ("viewport_array_concat", viewport_array_map),
    ];
    let screen = Rect {
        x: 0,
        y: 0,
        width: 3840,
        height: 1080,
    };
    for count in [4, 32] {
        let (geometry, viewport) = geometry_and_viewport(count, screen);
        let expected = (geometry, viewport, desktop_names_payload(count));
        for (name, run) in variants {
            assert_eq!(run(count, screen), expected, "{name} {count}");
            harness::bench("desktop_payloads", name, count, || {
                black_box(run(black_box(count), screen));
            });
        }
    }
}
