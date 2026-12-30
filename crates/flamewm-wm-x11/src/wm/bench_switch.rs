//! Micro-benchmarks for the pure parts of the workspace switch: the next-focus MRU walk and the
//! map/unmap visibility pass. Pure in-process.
use super::manage::{FocusCandidate, pick_focus_candidate};
use super::stack_layer::{LayerMove, StackLayer, layer_moves};
use super::workspace_state::frame_visibility_delta;
use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const WORKSPACES: u32 = 4;

/// Clients `1..=n`, spread over the workspaces.
fn clients(n: u32) -> HashMap<Window, u32> {
    (1..=n)
        .map(|window| (window, window % WORKSPACES))
        .collect()
}

fn candidate(
    clients: &HashMap<Window, u32>,
    window: Window,
    current: u32,
) -> Option<FocusCandidate> {
    clients.get(&window).map(|&workspace| FocusCandidate {
        kind: WindowKind::Normal,
        minimized: false,
        visible: workspace == current,
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_next_focus() {
    for n in [8_u32, 64, 512] {
        let clients = clients(n);
        let order: Vec<Window> = (1..=n).collect();
        harness::bench("next-focus", "current", n as usize, || {
            black_box(pick_focus_candidate(
                black_box(&order).iter().copied(),
                x11rb::NONE,
                |window| candidate(&clients, window, 0),
            ));
        });
        // Alternative: build the eligible list first, then take its head.
        harness::bench("next-focus", "collect-first", n as usize, || {
            let eligible: Vec<Window> = black_box(&order)
                .iter()
                .copied()
                .filter(|&window| candidate(&clients, window, 0).is_some_and(|c| c.visible))
                .collect();
            black_box(eligible.first().copied());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_switch_visibility() {
    for n in [8_u32, 64, 512] {
        let clients = clients(n);
        // In place, as `apply_workspace_visibility` does (X requests left out).
        harness::bench("switch-visibility", "current", n as usize, || {
            let changed = clients
                .iter()
                .filter_map(|(window, &workspace)| {
                    frame_visibility_delta(workspace == 0, workspace == black_box(1))
                        .map(|map| black_box((*window, map)))
                })
                .count();
            black_box(changed);
        });
        harness::bench(
            "switch-visibility",
            "collect-then-apply",
            n as usize,
            || {
                let changes: Vec<(Window, bool)> = clients
                    .iter()
                    .filter_map(|(window, &workspace)| {
                        frame_visibility_delta(workspace == 0, workspace == black_box(1))
                            .map(|map| (*window, map))
                    })
                    .collect();
                black_box(changes);
            },
        );
    }
}

#[derive(Clone, Copy)]
struct PlanClient {
    frame: Window,
    workspace: u32,
    sticky: bool,
    mapped: bool,
}

impl PlanClient {
    fn visible_on(self, workspace: u32) -> bool {
        self.sticky || self.workspace == workspace
    }

    fn delta(self, target: u32) -> Option<(Window, bool)> {
        frame_visibility_delta(self.mapped, self.visible_on(target)).map(|map| (self.frame, map))
    }
}

/// Workspace 0 is shown; every sixteenth client is sticky.
fn plan_clients(n: u32) -> Vec<PlanClient> {
    (1..=n)
        .map(|window| {
            let workspace = window % WORKSPACES;
            let sticky = window % 16 == 0;
            PlanClient {
                frame: 100_000 + window,
                workspace,
                sticky,
                mapped: sticky || workspace == 0,
            }
        })
        .collect()
}

type PlanFn<'a> = Box<dyn FnMut(u32, &mut Vec<(Window, bool)>) + 'a>;

#[test]
#[ignore = "benchmark"]
fn bench_switch_plan_variants() {
    for n in [8_u32, 64, 512] {
        let clients = plan_clients(n);
        let clients = &clients;
        let hash: HashMap<Window, PlanClient> = clients.iter().map(|&c| (c.frame, c)).collect();
        let tree: BTreeMap<Window, PlanClient> = clients.iter().map(|&c| (c.frame, c)).collect();
        let frames: Vec<Window> = clients.iter().map(|c| c.frame).collect();
        let spaces: Vec<u32> = clients.iter().map(|c| c.workspace).collect();
        let sticky: Vec<bool> = clients.iter().map(|c| c.sticky).collect();
        let mapped: Vec<bool> = clients.iter().map(|c| c.mapped).collect();
        let mut lists: Vec<Vec<Window>> = vec![Vec::new(); WORKSPACES as usize];
        for c in clients.iter().filter(|c| !c.sticky) {
            lists[c.workspace as usize].push(c.frame);
        }
        let mut by_workspace = clients.clone();
        by_workspace.sort_by_key(|c| c.workspace);
        let starts: Vec<usize> = (0..=WORKSPACES)
            .map(|ws| by_workspace.partition_point(|c| c.workspace < ws))
            .collect();
        let words = clients.len().div_ceil(64);
        let mut mapped_bits = vec![0_u64; words];
        let mut sticky_bits = vec![0_u64; words];
        let mut space_bits = vec![vec![0_u64; words]; WORKSPACES as usize];
        for (at, c) in clients.iter().enumerate() {
            let bit = 1_u64 << (at % 64);
            if c.mapped {
                mapped_bits[at / 64] |= bit;
            }
            if c.sticky {
                sticky_bits[at / 64] |= bit;
            }
            space_bits[c.workspace as usize][at / 64] |= bit;
        }

        let mut variants: Vec<(&str, PlanFn<'_>)> = vec![
            (
                "current",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    out.extend(hash.values().filter_map(|c| c.delta(target)));
                }),
            ),
            (
                "btreemap",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    out.extend(tree.values().filter_map(|c| c.delta(target)));
                }),
            ),
            (
                "vec_of_structs",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    out.extend(clients.iter().filter_map(|c| c.delta(target)));
                }),
            ),
            (
                "struct_of_arrays",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    for i in 0..frames.len() {
                        let wanted = sticky[i] | (spaces[i] == target);
                        if wanted != mapped[i] {
                            out.push((frames[i], wanted));
                        }
                    }
                }),
            ),
            (
                "old_and_new_lists",
                // The shown workspace is 0, as `mapped` in the fixture.
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    if target != 0 {
                        out.extend(lists[0].iter().map(|&frame| (frame, false)));
                        out.extend(lists[target as usize].iter().map(|&frame| (frame, true)));
                    }
                }),
            ),
            (
                "bitset_xor",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    for word in 0..words {
                        let wanted = space_bits[target as usize][word] | sticky_bits[word];
                        let mut changed = wanted ^ mapped_bits[word];
                        while changed != 0 {
                            let bit = changed.trailing_zeros();
                            out.push((frames[word * 64 + bit as usize], wanted >> bit & 1 == 1));
                            changed &= changed - 1;
                        }
                    }
                }),
            ),
            (
                "chunk_masks_on_the_fly",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    for chunk in clients.chunks(64) {
                        let mut changed = 0_u64;
                        for (bit, c) in chunk.iter().enumerate() {
                            changed |= u64::from(c.visible_on(target) != c.mapped) << bit;
                        }
                        while changed != 0 {
                            let c = chunk[changed.trailing_zeros() as usize];
                            out.push((c.frame, !c.mapped));
                            changed &= changed - 1;
                        }
                    }
                }),
            ),
            (
                "workspace_sorted_ranges",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    for ws in [0, target] {
                        let range = starts[ws as usize]..starts[ws as usize + 1];
                        out.extend(by_workspace[range].iter().filter_map(|c| c.delta(target)));
                        if target == 0 {
                            break;
                        }
                    }
                }),
            ),
            (
                "set_symmetric_difference",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    let shown: HashSet<Window> = clients
                        .iter()
                        .filter(|c| c.mapped)
                        .map(|c| c.frame)
                        .collect();
                    let wanted: HashSet<Window> = clients
                        .iter()
                        .filter(|c| c.visible_on(target))
                        .map(|c| c.frame)
                        .collect();
                    out.extend(shown.difference(&wanted).map(|&frame| (frame, false)));
                    out.extend(wanted.difference(&shown).map(|&frame| (frame, true)));
                }),
            ),
            (
                "unmap_pass_then_map_pass",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    for map in [false, true] {
                        out.extend(
                            clients
                                .iter()
                                .filter(|c| c.mapped != map && c.visible_on(target) == map)
                                .map(|c| (c.frame, map)),
                        );
                    }
                }),
            ),
            (
                "collect_then_drain",
                Box::new(|target: u32, out: &mut Vec<(Window, bool)>| {
                    let changes: Vec<(Window, bool)> =
                        hash.values().filter_map(|c| c.delta(target)).collect();
                    out.extend(changes);
                }),
            ),
        ];

        let (mut expected, mut got): (Vec<(Window, bool)>, Vec<(Window, bool)>) =
            (Vec::new(), Vec::new());
        for target in 0..WORKSPACES {
            expected.clear();
            expected.extend(clients.iter().filter_map(|c| c.delta(target)));
            expected.sort_unstable();
            for (name, plan) in &mut variants {
                got.clear();
                plan(target, &mut got);
                got.sort_unstable();
                assert_eq!(got, expected, "{name} to {target}");
            }
        }
        for (name, plan) in &mut variants {
            let mut out = Vec::new();
            harness::bench("switch_plan", name, n as usize, || {
                out.clear();
                plan(black_box(1), &mut out);
                black_box(&out);
            });
        }
    }
}

fn focus_state(window: Window) -> FocusCandidate {
    FocusCandidate {
        kind: if window % 7 == 0 {
            WindowKind::Desktop
        } else {
            WindowKind::Normal
        },
        minimized: window % 5 == 0,
        visible: window % WORKSPACES == 0,
    }
}

fn eligible(state: FocusCandidate) -> bool {
    state.kind == WindowKind::Normal && !state.minimized && state.visible
}

type FocusFn<'a> = Box<dyn Fn(Window) -> Option<Window> + 'a>;

#[test]
#[ignore = "benchmark"]
fn bench_focus_restore_variants() {
    for n in [8_u32, 64, 512] {
        // Most recently used first; the closed window is excluded.
        let order: Vec<Window> = (1..=n).collect();
        let order = &order;
        let hash: HashMap<Window, FocusCandidate> =
            order.iter().map(|&w| (w, focus_state(w))).collect();
        let tree: BTreeMap<Window, FocusCandidate> =
            order.iter().map(|&w| (w, focus_state(w))).collect();
        let sorted: Vec<(Window, FocusCandidate)> =
            tree.iter().map(|(&w, &state)| (w, state)).collect();
        let dense: Vec<FocusCandidate> = (0..=n).map(focus_state).collect();
        let inline: Vec<(Window, FocusCandidate)> =
            order.iter().map(|&w| (w, focus_state(w))).collect();
        let flags: Vec<bool> = order.iter().map(|&w| eligible(focus_state(w))).collect();
        let mut bits = vec![0_u64; n as usize / 64 + 1];
        for &w in order.iter().filter(|&&w| eligible(focus_state(w))) {
            bits[w as usize / 64] |= 1 << (w % 64);
        }
        let set: HashSet<Window> = order
            .iter()
            .copied()
            .filter(|&w| eligible(focus_state(w)))
            .collect();
        let current_mru: Vec<Window> = order
            .iter()
            .copied()
            .filter(|&w| focus_state(w).visible)
            .collect();

        let variants: Vec<(&str, FocusFn<'_>)> = vec![
            (
                "current",
                Box::new(|excluding: Window| {
                    pick_focus_candidate(order.iter().copied(), excluding, |w| {
                        hash.get(&w).copied()
                    })
                }),
            ),
            (
                "btreemap_lookup",
                Box::new(|excluding: Window| {
                    pick_focus_candidate(order.iter().copied(), excluding, |w| {
                        tree.get(&w).copied()
                    })
                }),
            ),
            (
                "sorted_vec_lookup",
                Box::new(|excluding: Window| {
                    pick_focus_candidate(order.iter().copied(), excluding, |w| {
                        let at = sorted.binary_search_by_key(&w, |e| e.0).ok()?;
                        Some(sorted[at].1)
                    })
                }),
            ),
            (
                "dense_vec_lookup",
                Box::new(|excluding: Window| {
                    pick_focus_candidate(order.iter().copied(), excluding, |w| {
                        dense.get(w as usize).copied()
                    })
                }),
            ),
            (
                "inline_state_mru",
                Box::new(|excluding: Window| {
                    inline
                        .iter()
                        .find(|&&(w, state)| w != excluding && eligible(state))
                        .map(|&(w, _)| w)
                }),
            ),
            (
                "parallel_flags",
                Box::new(|excluding: Window| {
                    order
                        .iter()
                        .zip(&flags)
                        .find(|&(&w, &flag)| flag && w != excluding)
                        .map(|(&w, _)| w)
                }),
            ),
            (
                "eligible_bitset",
                Box::new(|excluding: Window| {
                    order
                        .iter()
                        .copied()
                        .find(|&w| w != excluding && bits[w as usize / 64] >> (w % 64) & 1 == 1)
                }),
            ),
            (
                "eligible_hashset",
                Box::new(|excluding: Window| {
                    order
                        .iter()
                        .copied()
                        .find(|w| *w != excluding && set.contains(w))
                }),
            ),
            (
                "collect_eligible_first",
                Box::new(|excluding: Window| {
                    let all: Vec<Window> = order
                        .iter()
                        .copied()
                        .filter(|w| hash.get(w).is_some_and(|&state| eligible(state)))
                        .collect();
                    all.into_iter().find(|&w| w != excluding)
                }),
            ),
            (
                "per_workspace_mru",
                Box::new(|excluding: Window| {
                    pick_focus_candidate(current_mru.iter().copied(), excluding, |w| {
                        hash.get(&w).copied()
                    })
                }),
            ),
        ];

        for excluding in (0..=n).step_by(1 + n as usize / 32) {
            let expected = order
                .iter()
                .copied()
                .find(|&w| w != excluding && eligible(focus_state(w)));
            for (name, pick) in &variants {
                assert_eq!(pick(excluding), expected, "{name} excluding {excluding}");
            }
        }
        for (name, pick) in &variants {
            // Exclude the first eligible window, as when it has just closed.
            let closed = 4;
            harness::bench("focus_restore", name, n as usize, || {
                black_box(pick(black_box(closed)));
            });
        }
    }
}

fn restack_under(frame: Window, sibling: Window) -> LayerMove {
    LayerMove::Under { frame, sibling }
}

/// Some frames below (including the bottom one), some above, the rest normal.
fn layered_stack(n: u32) -> Vec<(Window, Option<StackLayer>)> {
    (0..n)
        .map(|i| {
            let layer = if i % 9 == 0 {
                Some(StackLayer::Below)
            } else if i % 7 == 0 {
                Some(StackLayer::Above)
            } else {
                None
            };
            (100_000 + i, layer)
        })
        .collect()
}

type Restack = fn(&[(Window, Option<StackLayer>)]) -> Vec<LayerMove>;

fn anchor_of(stack: &[(Window, Option<StackLayer>)]) -> Option<usize> {
    stack
        .iter()
        .position(|&(_, layer)| layer != Some(StackLayer::Below))
}

fn restack_two_loops(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let mut out = Vec::with_capacity(stack.len());
    for &(frame, layer) in &stack[at + 1..] {
        if layer == Some(StackLayer::Below) {
            out.push(restack_under(frame, anchor));
        }
    }
    for &(frame, layer) in stack {
        if layer == Some(StackLayer::Above) {
            out.push(LayerMove::Top { frame });
        }
    }
    out
}

fn restack_single_pass(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let (mut unders, mut tops) = (Vec::new(), Vec::new());
    let mut anchor = None;
    for &(frame, layer) in stack {
        match layer {
            Some(StackLayer::Below) => {
                if let Some(sibling) = anchor {
                    unders.push(restack_under(frame, sibling));
                }
            }
            Some(StackLayer::Above) => {
                anchor.get_or_insert(frame);
                tops.push(LayerMove::Top { frame });
            }
            None => {
                anchor.get_or_insert(frame);
            }
        }
    }
    if anchor.is_none() {
        return Vec::new();
    }
    unders.append(&mut tops);
    unders
}

fn restack_exact_count(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let is_under = |e: &&(Window, Option<StackLayer>)| e.1 == Some(StackLayer::Below);
    let is_top = |e: &&(Window, Option<StackLayer>)| e.1 == Some(StackLayer::Above);
    let count =
        stack[at + 1..].iter().filter(is_under).count() + stack.iter().filter(is_top).count();
    let mut out = Vec::with_capacity(count);
    out.extend(
        stack[at + 1..]
            .iter()
            .filter(is_under)
            .map(|e| restack_under(e.0, anchor)),
    );
    out.extend(
        stack
            .iter()
            .filter(is_top)
            .map(|e| LayerMove::Top { frame: e.0 }),
    );
    out
}

fn restack_partition(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let (unders, tops): (
        Vec<&(Window, Option<StackLayer>)>,
        Vec<&(Window, Option<StackLayer>)>,
    ) = stack[at + 1..]
        .iter()
        .chain(&stack[at..at + 1])
        .filter(|e| e.1.is_some())
        .partition(|e| e.1 == Some(StackLayer::Below));
    // The anchor was chained last to keep the loop body uniform; it is the lowest top.
    let anchor_top = stack[at].1 == Some(StackLayer::Above);
    let body = tops.len() - usize::from(anchor_top);
    unders
        .iter()
        .map(|e| restack_under(e.0, anchor))
        .chain(
            tops[body..]
                .iter()
                .chain(&tops[..body])
                .map(|e| LayerMove::Top { frame: e.0 }),
        )
        .collect()
}

fn restack_rank_bytes(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let ranks: Vec<u8> = stack
        .iter()
        .map(|e| match e.1 {
            Some(StackLayer::Below) => 0,
            None => 1,
            Some(StackLayer::Above) => 2,
        })
        .collect();
    let Some(at) = ranks.iter().position(|&rank| rank != 0) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let mut out = Vec::new();
    for i in at + 1..ranks.len() {
        if ranks[i] == 0 {
            out.push(restack_under(stack[i].0, anchor));
        }
    }
    for i in at..ranks.len() {
        if ranks[i] == 2 {
            out.push(LayerMove::Top { frame: stack[i].0 });
        }
    }
    out
}

fn restack_masks(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let (mut out, mut tops) = (Vec::new(), Vec::new());
    for chunk in stack[at..].chunks(64) {
        let (mut below, mut above) = (0_u64, 0_u64);
        for (bit, e) in chunk.iter().enumerate() {
            below |= u64::from(e.1 == Some(StackLayer::Below)) << bit;
            above |= u64::from(e.1 == Some(StackLayer::Above)) << bit;
        }
        while below != 0 {
            out.push(restack_under(
                chunk[below.trailing_zeros() as usize].0,
                anchor,
            ));
            below &= below - 1;
        }
        while above != 0 {
            tops.push(LayerMove::Top {
                frame: chunk[above.trailing_zeros() as usize].0,
            });
            above &= above - 1;
        }
    }
    out.append(&mut tops);
    out
}

fn restack_fold(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let (mut out, tops) = stack[at..].iter().fold(
        (Vec::new(), Vec::new()),
        |(mut unders, mut tops), &(frame, layer)| {
            match layer {
                Some(StackLayer::Below) => unders.push(restack_under(frame, anchor)),
                Some(StackLayer::Above) => tops.push(LayerMove::Top { frame }),
                None => {}
            }
            (unders, tops)
        },
    );
    out.extend(tops);
    out
}

fn restack_backward(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let mut out = Vec::new();
    for &(frame, layer) in stack[at..].iter().rev() {
        if layer == Some(StackLayer::Above) {
            out.push(LayerMove::Top { frame });
        }
    }
    for &(frame, layer) in stack[at..].iter().rev() {
        if layer == Some(StackLayer::Below) {
            out.push(restack_under(frame, anchor));
        }
    }
    out.reverse();
    out
}

fn restack_filter_map(stack: &[(Window, Option<StackLayer>)]) -> Vec<LayerMove> {
    let Some(at) = anchor_of(stack) else {
        return Vec::new();
    };
    let anchor = stack[at].0;
    let mut out: Vec<LayerMove> = stack[at..]
        .iter()
        .filter_map(|&(frame, layer)| {
            (layer == Some(StackLayer::Below)).then(|| restack_under(frame, anchor))
        })
        .collect();
    out.extend(stack[at..].iter().filter_map(|&(frame, layer)| {
        (layer == Some(StackLayer::Above)).then_some(LayerMove::Top { frame })
    }));
    out
}

#[test]
#[ignore = "benchmark"]
fn bench_restack_plan_variants() {
    let variants: [(&str, Restack); 10] = [
        ("current", layer_moves),
        ("two_loops", restack_two_loops),
        ("single_pass", restack_single_pass),
        ("exact_count", restack_exact_count),
        ("partition", restack_partition),
        ("rank_bytes", restack_rank_bytes),
        ("chunk_masks", restack_masks),
        ("fold", restack_fold),
        ("backward_then_reverse", restack_backward),
        ("filter_map_extend", restack_filter_map),
    ];
    for n in [12_u32, 64, 500] {
        let stack = layered_stack(n);
        // Also check the edge shapes: bottom frame above, all below, empty.
        let all_below: Vec<_> = stack
            .iter()
            .map(|e| (e.0, Some(StackLayer::Below)))
            .collect();
        for input in [&stack[..], &stack[7..], &all_below[..], &[]] {
            let expected = layer_moves(input);
            for (name, restack) in variants {
                assert_eq!(restack(input), expected, "{name} {n}");
            }
        }
        for (name, restack) in variants {
            harness::bench("restack_plan", name, n as usize, || {
                black_box(restack(black_box(&stack)));
            });
        }
    }
}

fn shown(clients: &HashMap<Window, u32>, window: Window) -> bool {
    window != x11rb::NONE && clients.get(&window) == Some(&0)
}

#[test]
#[ignore = "benchmark"]
fn bench_next_focus_variants() {
    for n in [8_u32, 64, 512] {
        let clients = clients(n);
        let order: Vec<Window> = (1..=n).collect();
        let tree: BTreeMap<Window, u32> = clients.iter().map(|(&w, &s)| (w, s)).collect();
        let by_id: Vec<u32> = (0..=n).map(|w| w % WORKSPACES).collect();
        let set: HashSet<Window> = order
            .iter()
            .copied()
            .filter(|&w| shown(&clients, w))
            .collect();
        let sorted: Vec<Window> = tree
            .iter()
            .filter(|&(_, &s)| s == 0)
            .map(|(&w, _)| w)
            .collect();
        let expected = pick_focus_candidate(order.iter().copied(), x11rb::NONE, |window| {
            candidate(&clients, window, 0)
        });
        let mut variants: Vec<(&str, Box<dyn Fn(&[Window]) -> Option<Window> + '_>)> = Vec::new();
        variants.push((
            "for_loop",
            Box::new(|order: &[Window]| {
                for &w in order {
                    if shown(&clients, w) {
                        return Some(w);
                    }
                }
                None
            }),
        ));
        variants.push((
            "position",
            Box::new(|order: &[Window]| {
                order
                    .iter()
                    .position(|&w| shown(&clients, w))
                    .map(|at| order[at])
            }),
        ));
        variants.push((
            "min_over_map",
            Box::new(|_: &[Window]| {
                clients
                    .iter()
                    .filter(|&(_, &s)| s == 0)
                    .map(|(&w, _)| w)
                    .min()
            }),
        ));
        variants.push((
            "btreemap",
            Box::new(|order: &[Window]| order.iter().copied().find(|w| tree.get(w) == Some(&0))),
        ));
        variants.push((
            "dense_vec",
            Box::new(|order: &[Window]| order.iter().copied().find(|&w| by_id[w as usize] == 0)),
        ));
        variants.push((
            "visible_set",
            Box::new(|order: &[Window]| order.iter().copied().find(|w| set.contains(w))),
        ));
        variants.push((
            "sorted_search",
            Box::new(|order: &[Window]| {
                order
                    .iter()
                    .copied()
                    .find(|w| sorted.binary_search(w).is_ok())
            }),
        ));
        variants.push((
            "chunked",
            Box::new(|order: &[Window]| {
                order
                    .chunks(8)
                    .find_map(|chunk| chunk.iter().copied().find(|&w| shown(&clients, w)))
            }),
        ));
        for (name, pick) in variants {
            assert_eq!(pick(&order), expected, "{name} {n}");
            harness::bench("next-focus", name, n as usize, || {
                black_box(pick(black_box(&order)));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_switch_visibility_variants() {
    for n in [8_u32, 64, 512] {
        let clients = clients(n);
        let pairs: Vec<(Window, u32)> = (1..=n).map(|w| (w, w % WORKSPACES)).collect();
        let tree: BTreeMap<Window, u32> = pairs.iter().copied().collect();
        let ids: Vec<Window> = pairs.iter().map(|p| p.0).collect();
        let spaces: Vec<u32> = pairs.iter().map(|p| p.1).collect();
        let lists: Vec<Vec<Window>> = (0..WORKSPACES)
            .map(|ws| pairs.iter().filter(|p| p.1 == ws).map(|p| p.0).collect())
            .collect();
        fn delta(window: Window, workspace: u32) -> Option<(Window, bool)> {
            frame_visibility_delta(workspace == 0, workspace == black_box(1))
                .map(|map| (window, map))
        }
        let mut expected: Vec<(Window, bool)> =
            clients.iter().filter_map(|(&w, &s)| delta(w, s)).collect();
        expected.sort_unstable();
        let mut variants: Vec<(&str, Box<dyn Fn() -> Vec<(Window, bool)> + '_>)> = Vec::new();
        variants.push((
            "for_presized",
            Box::new(|| -> Vec<(Window, bool)> {
                let mut out = Vec::with_capacity(clients.len());
                for (&w, &s) in &clients {
                    out.extend(delta(w, s));
                }
                out
            }),
        ));
        variants.push((
            "pair_vec",
            Box::new(|| -> Vec<(Window, bool)> {
                pairs.iter().filter_map(|&(w, s)| delta(w, s)).collect()
            }),
        ));
        variants.push((
            "btreemap",
            Box::new(|| -> Vec<(Window, bool)> {
                tree.iter().filter_map(|(&w, &s)| delta(w, s)).collect()
            }),
        ));
        variants.push((
            "struct_of_arrays",
            Box::new(|| -> Vec<(Window, bool)> {
                ids.iter()
                    .zip(&spaces)
                    .filter_map(|(&w, &s)| delta(w, s))
                    .collect()
            }),
        ));
        variants.push((
            "workspace_lists",
            Box::new(|| -> Vec<(Window, bool)> {
                let target = black_box(1_usize);
                lists[0]
                    .iter()
                    .map(|&w| (w, false))
                    .chain(lists[target].iter().map(|&w| (w, true)))
                    .collect()
            }),
        ));
        variants.push((
            "unmap_then_map",
            Box::new(|| -> Vec<(Window, bool)> {
                let target = black_box(1);
                let mut out: Vec<(Window, bool)> = pairs
                    .iter()
                    .filter(|p| p.1 == 0)
                    .map(|p| (p.0, false))
                    .collect();
                out.extend(pairs.iter().filter(|p| p.1 == target).map(|p| (p.0, true)));
                out
            }),
        ));
        variants.push((
            "fold",
            Box::new(|| -> Vec<(Window, bool)> {
                clients.iter().fold(Vec::new(), |mut out, (&w, &s)| {
                    out.extend(delta(w, s));
                    out
                })
            }),
        ));
        variants.push((
            "filter_then_map",
            Box::new(|| -> Vec<(Window, bool)> {
                let target = black_box(1);
                clients
                    .iter()
                    .filter(|&(_, &s)| s == 0 || s == target)
                    .map(|(&w, &s)| (w, s == target))
                    .collect()
            }),
        ));
        for (name, run) in variants {
            let mut got = run();
            got.sort_unstable();
            assert_eq!(got, expected, "{name} {n}");
            harness::bench("switch-visibility", name, n as usize, || {
                black_box(run());
            });
        }
    }
}
