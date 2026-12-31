//! Window-model hot paths: lookup, scene walk, commit limit sync, pointer hit, workspace switch,
//! open/close, raise, occlusion, Alt+Tab, directional focus and show desktop.
#![allow(clippy::type_complexity)] // test and bench scaffolding

use std::collections::HashMap;
use std::hint::black_box;

use flamewm_api::workspace::GridDirection;

use super::{Hit, Managed, RESIZE_OUTSIDE, Rect, WindowId, WindowModel, occlusion};

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALES: [usize; 2] = [8, 200];

fn model(count: usize) -> WindowModel {
    let mut model = WindowModel::new(2);
    for n in 0..count {
        let k = n as i32;
        let rect = Rect::new((k * 137) % 3200, 40 + (k * 89) % 700, 640, 420);
        model.add(n as WindowId + 1, rect, 0);
    }
    model
}

fn chunked_get(windows: &[Managed], id: WindowId) -> Option<&Managed> {
    windows
        .rchunks(8)
        .find_map(|chunk| chunk.iter().find(|w| w.id == id))
}

fn loop_get(windows: &[Managed], id: WindowId) -> Option<&Managed> {
    windows
        .iter()
        .find(|&window| window.id == id)
        .map(|v| v as _)
}

type Reorder = fn(&mut Vec<Managed>, WindowId);

/// Moves the window `id` to the top of the stack.
const TO_TOP: [(&str, Reorder); 7] = [
    ("rposition_rotate", |w, id| {
        if let Some(at) = w.iter().rposition(|x| x.id == id) {
            w[at..].rotate_left(1);
        }
    }),
    ("position_rotate", |w, id| {
        if let Some(at) = w.iter().position(|x| x.id == id) {
            w[at..].rotate_left(1);
        }
    }),
    ("top_check_first", |w, id| {
        if w.last().is_some_and(|x| x.id != id)
            && let Some(at) = w.iter().rposition(|x| x.id == id)
        {
            w[at..].rotate_left(1);
        }
    }),
    ("split_off_append", |w, id| {
        if let Some(at) = w.iter().rposition(|x| x.id == id) {
            let mut above = w.split_off(at + 1);
            let window = w.pop();
            w.append(&mut above);
            w.extend(window);
        }
    }),
    ("bubble_swaps", |w, id| {
        if let Some(at) = w.iter().rposition(|x| x.id == id) {
            for i in at..w.len() - 1 {
                w.swap(i, i + 1);
            }
        }
    }),
    ("sort_by_is_target", |w, id| w.sort_by_key(|x| x.id == id)),
    ("drain_extend", |w, id| {
        if let Some(at) = w.iter().rposition(|x| x.id == id) {
            let window: Vec<Managed> = w.drain(at..=at).collect();
            w.extend(window);
        }
    }),
];

/// Moves the second window from the top above the top one.
const RAISE_SECOND: [(&str, fn(&mut Vec<Managed>)); 6] = [
    ("pop_pop_push", |w| {
        if let (Some(top), Some(second)) = (w.pop(), w.pop()) {
            w.push(top);
            w.push(second);
        }
    }),
    ("swap_remove_push", |w| {
        let window = w.swap_remove(w.len() - 2);
        w.push(window);
    }),
    ("pop_then_insert", |w| {
        if let Some(top) = w.pop() {
            w.insert(w.len() - 1, top);
        }
    }),
    ("split_off_append", |w| {
        let mut top = w.split_off(w.len() - 1);
        let second = w.pop();
        w.append(&mut top);
        w.extend(second);
    }),
    ("tail_reverse", |w| {
        let at = w.len() - 2;
        w[at..].reverse();
    }),
    ("last_chunk_swap", |w| {
        if let Some(tail) = w.last_chunk_mut::<2>() {
            tail.swap(0, 1);
        }
    }),
];

type Toggle = fn(&mut Vec<Managed>);

/// Hides every window and shows it again, leaving the stack as it was.
const HIDE_SHOW: [(&str, Toggle); 8] = [
    ("two_passes", |w| {
        for x in w.iter_mut() {
            x.minimized = true;
        }
        black_box(&mut *w);
        for x in w.iter_mut() {
            x.minimized = false;
        }
    }),
    ("for_each", |w| {
        for x in w.iter_mut() {
            x.minimized = true;
        }
        black_box(&mut *w);
        for x in w.iter_mut() {
            x.minimized = false;
        }
    }),
    ("hidden_ids_rescan", |w| {
        let mut hidden = Vec::new();
        for x in w.iter_mut() {
            x.minimized = true;
            hidden.push(x.id);
        }
        for id in black_box(hidden) {
            if let Some(x) = w.iter_mut().find(|x| x.id == id) {
                x.minimized = false;
            }
        }
    }),
    ("hidden_ids_hash", |w| {
        let hidden: std::collections::HashSet<WindowId> = w
            .iter_mut()
            .map(|x| {
                x.minimized = true;
                x.id
            })
            .collect();
        for x in w.iter_mut() {
            if black_box(&hidden).contains(&x.id) {
                x.minimized = false;
            }
        }
    }),
    ("hidden_indices", |w| {
        let hidden: Vec<usize> = (0..w.len()).collect();
        for &at in &hidden {
            w[at].minimized = true;
        }
        for at in black_box(hidden) {
            w[at].minimized = false;
        }
    }),
    ("chunks8", |w| {
        for chunk in w.chunks_mut(8) {
            for x in chunk.iter_mut() {
                x.minimized = true;
            }
        }
        black_box(&mut *w);
        for chunk in w.chunks_mut(8) {
            for x in chunk.iter_mut() {
                x.minimized = false;
            }
        }
    }),
    ("take_and_rebuild", |w| {
        let mut hidden: Vec<Managed> = std::mem::take(w);
        for x in &mut hidden {
            x.minimized = true;
        }
        w.extend(black_box(hidden).into_iter().map(|mut x| {
            x.minimized = false;
            x
        }));
    }),
    ("reverse_passes", |w| {
        for x in w.iter_mut().rev() {
            x.minimized = true;
        }
        black_box(&mut *w);
        for x in w.iter_mut().rev() {
            x.minimized = false;
        }
    }),
];

type TopId = fn(&WindowModel) -> Option<WindowId>;

fn visible(model: &WindowModel, window: &Managed) -> bool {
    window.workspace == model.current && !window.minimized
}

/// Topmost visible window of the current workspace.
const TOP_ID: [(&str, TopId); 7] = [
    ("rfind", |m| {
        m.windows.iter().rfind(|w| visible(m, w)).map(|w| w.id)
    }),
    ("rev_find_map", |m| {
        m.windows
            .iter()
            .rev()
            .find_map(|w| visible(m, w).then_some(w.id))
    }),
    ("rposition_index", |m| {
        m.windows
            .iter()
            .rposition(|w| visible(m, w))
            .map(|at| m.windows[at].id)
    }),
    ("filter_next_back", |m| {
        m.windows.iter().rfind(|w| visible(m, w)).map(|w| w.id)
    }),
    ("forward_fold", |m| {
        m.windows
            .iter()
            .fold(None, |top, w| if visible(m, w) { Some(w.id) } else { top })
    }),
    ("index_loop", |m| {
        let mut at = m.windows.len();
        while at > 0 {
            at -= 1;
            if visible(m, &m.windows[at]) {
                return Some(m.windows[at].id);
            }
        }
        None
    }),
    ("rchunks8", |m| {
        m.windows
            .rchunks(8)
            .find_map(|chunk| chunk.iter().rfind(|w| visible(m, w)).map(|w| w.id))
    }),
];

type Commit = fn(&mut WindowModel, WindowId) -> Option<Hit>;

const NO_MIN: (i32, i32) = (0, 0);

fn pointer(model: &WindowModel) -> Option<Hit> {
    model.hit(black_box(700.0), black_box(400.0))
}

/// A commit that leaves the size limit unchanged, plus one pointer motion.
const COMMIT_MOTION: [(&str, Commit); 8] = [
    ("compare_then_linear_hit", |m, top| {
        black_box(m.set_client_min(top, NO_MIN));
        m.hit_linear(black_box(700.0), black_box(400.0))
    }),
    ("caller_compares", |m, top| {
        if m.get(top).is_some_and(|w| w.client_min != NO_MIN) {
            m.set_client_min(top, NO_MIN);
        }
        pointer(m)
    }),
    ("forward_scan_compare", |m, top| {
        if m.windows
            .iter()
            .find(|w| w.id == top)
            .is_some_and(|w| w.client_min != NO_MIN)
        {
            m.set_client_min(top, NO_MIN);
        }
        pointer(m)
    }),
    ("top_window_compare", |m, top| {
        if m.windows
            .last()
            .is_some_and(|w| w.id != top || w.client_min != NO_MIN)
        {
            m.set_client_min(top, NO_MIN);
        }
        pointer(m)
    }),
    ("any_changed", |m, top| {
        if m.windows
            .iter()
            .any(|w| w.id == top && w.client_min != NO_MIN)
        {
            m.set_client_min(top, NO_MIN);
        }
        pointer(m)
    }),
    ("motion_before_commit", |m, top| {
        let hit = pointer(m);
        black_box(m.set_client_min(top, NO_MIN));
        hit
    }),
    ("index_compare", |m, top| {
        let at = m.windows.iter().rposition(|w| w.id == top);
        if at.is_some_and(|at| m.windows[at].client_min != NO_MIN) {
            m.set_client_min(top, NO_MIN);
        }
        pointer(m)
    }),
    ("visible_walk_hit", |m, top| {
        black_box(m.set_client_min(top, NO_MIN));
        let (px, py) = (black_box(700.0), black_box(400.0));
        m.windows
            .iter()
            .rev()
            .filter(|w| visible(m, w))
            .find_map(|w| m.hit_window(w, px, py))
    }),
];

#[test]
#[ignore = "benchmark"]
fn bench_lookup_by_id() {
    for n in SCALES {
        let model = model(n);
        let top = n as WindowId;
        let map: HashMap<WindowId, usize> = model
            .windows
            .iter()
            .enumerate()
            .map(|(at, w)| (w.id, at))
            .collect();
        let sorted: Vec<(WindowId, usize)> = (0..n).map(|at| (at as WindowId + 1, at)).collect();
        for (area, id) in [("lookup_top", top), ("lookup_bottom", 1)] {
            harness::bench(area, "current", n, || {
                black_box(model.get(black_box(id)));
            });
            harness::bench(area, "forward_scan", n, || {
                black_box(model.windows.iter().find(|w| w.id == black_box(id)));
            });
            harness::bench(area, "hash_index", n, || {
                black_box(map.get(&black_box(id)).map(|&at| &model.windows[at]));
            });
            harness::bench(area, "sorted_side_index", n, || {
                black_box(
                    sorted
                        .binary_search_by_key(&black_box(id), |e| e.0)
                        .ok()
                        .map(|at| &model.windows[sorted[at].1]),
                );
            });
        }
        let ids: Vec<WindowId> = model.windows.iter().map(|w| w.id).collect();
        let tree: std::collections::BTreeMap<WindowId, usize> =
            map.iter().map(|(&id, &at)| (id, at)).collect();
        for id in [top, 1] {
            let want = model.get(id);
            assert_eq!(model.windows.iter().rfind(|w| w.id == id), want);
            assert_eq!(
                ids.iter()
                    .position(|&x| x == id)
                    .map(|at| &model.windows[at]),
                want
            );
            assert_eq!(tree.get(&id).map(|&at| &model.windows[at]), want);
            assert_eq!(
                model.windows.get(id as usize - 1).filter(|w| w.id == id),
                want
            );
            assert_eq!(chunked_get(&model.windows, id), want);
            assert_eq!(loop_get(&model.windows, id), want);
        }
        for (area, id) in [("lookup_top", top), ("lookup_bottom", 1)] {
            harness::bench(area, "rfind", n, || {
                black_box(model.windows.iter().rfind(|w| w.id == black_box(id)));
            });
            harness::bench(area, "soa_id_position", n, || {
                black_box(
                    ids.iter()
                        .position(|&x| x == black_box(id))
                        .map(|at| &model.windows[at]),
                );
            });
            harness::bench(area, "btree_index", n, || {
                black_box(tree.get(&black_box(id)).map(|&at| &model.windows[at]));
            });
            harness::bench(area, "dense_direct_index", n, || {
                let id = black_box(id);
                black_box(model.windows.get(id as usize - 1).filter(|w| w.id == id));
            });
            harness::bench(area, "chunked_scan", n, || {
                black_box(chunked_get(&model.windows, black_box(id)));
            });
            harness::bench(area, "for_loop", n, || {
                black_box(loop_get(&model.windows, black_box(id)));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_commit_limit_sync() {
    for n in SCALES {
        let top = n as WindowId;
        let mut current = model(n);
        harness::bench("commit_then_motion", "current", n, || {
            black_box(current.set_client_min(top, (0, 0)));
            black_box(current.hit(black_box(700.0), black_box(400.0)));
        });
        let mut old = model(n);
        harness::bench("commit_then_motion", "get_mut_before_compare", n, || {
            black_box(old.work_area());
            black_box(old.get_mut(top).map(|w| w.client_min));
            black_box(old.hit(black_box(700.0), black_box(400.0)));
        });
        for (name, commit) in COMMIT_MOTION {
            let mut fresh = model(n);
            let want = fresh.hit(700.0, 400.0);
            assert_eq!(commit(&mut fresh, top), want, "{name}");
            harness::bench("commit_then_motion", name, n, || {
                black_box(commit(&mut fresh, black_box(top)));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_pointer_motion() {
    for n in SCALES {
        let model = model(n);
        {
            let (area, x, y) = ("motion_over_window", 700.0, 400.0);
            let mut step = 0_u32;
            harness::bench(area, "current_index", n, || {
                step = step.wrapping_add(1) % 64;
                black_box(model.hit(x + f64::from(step), y));
            });
            harness::bench(area, "linear_walk", n, || {
                step = step.wrapping_add(1) % 64;
                black_box(model.hit_linear(x + f64::from(step), y));
            });
            let boxes = reach_boxes(&model);
            let (x_edges, x_lists) = slabs(&boxes, 0);
            let (y_edges, y_lists) = slabs(&boxes, 1);
            let model = &model;
            let hit_rank = |rank: usize, px: f64, py: f64| {
                model.hit_window(&model.windows[boxes[rank].0], px, py)
            };
            let variants: Vec<(&str, HitFn<'_>)> = vec![
                (
                    "walk_box_prefilter",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        model
                            .windows
                            .iter()
                            .rev()
                            .filter(|w| w.workspace == model.current && !w.minimized)
                            .filter(|w| in_box(&reach_box(model, w), x, y))
                            .find_map(|w| model.hit_window(w, px, py))
                    }),
                ),
                (
                    "cached_boxes",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        (0..boxes.len())
                            .filter(|&rank| in_box(&boxes[rank].1, x, y))
                            .find_map(|rank| hit_rank(rank, px, py))
                    }),
                ),
                (
                    "visible_walk",
                    Box::new(|px: f64, py: f64| {
                        (0..boxes.len()).find_map(|rank| hit_rank(rank, px, py))
                    }),
                ),
                (
                    "for_loop_boxes",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        for (at, b) in &boxes {
                            if in_box(b, x, y)
                                && let Some(hit) = model.hit_window(&model.windows[*at], px, py)
                            {
                                return Some(hit);
                            }
                        }
                        None
                    }),
                ),
                (
                    "x_slabs",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        x_lists[slab_at(&x_edges, x)?]
                            .iter()
                            .filter(|&&rank| in_box(&boxes[rank].1, x, y))
                            .find_map(|&rank| hit_rank(rank, px, py))
                    }),
                ),
                (
                    "y_bands",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        y_lists[slab_at(&y_edges, y)?]
                            .iter()
                            .filter(|&&rank| in_box(&boxes[rank].1, x, y))
                            .find_map(|&rank| hit_rank(rank, px, py))
                    }),
                ),
                (
                    "shorter_slab_axis",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        let column = &x_lists[slab_at(&x_edges, x)?];
                        let row = &y_lists[slab_at(&y_edges, y)?];
                        let list = if column.len() <= row.len() {
                            column
                        } else {
                            row
                        };
                        list.iter()
                            .filter(|&&rank| in_box(&boxes[rank].1, x, y))
                            .find_map(|&rank| hit_rank(rank, px, py))
                    }),
                ),
                (
                    "slab_intersection",
                    Box::new(|px: f64, py: f64| -> Option<Hit> {
                        let (x, y) = floored(px, py);
                        let column = &x_lists[slab_at(&x_edges, x)?];
                        let row = &y_lists[slab_at(&y_edges, y)?];
                        column
                            .iter()
                            .filter(|rank| row.binary_search(rank).is_ok())
                            .find_map(|&rank| hit_rank(rank, px, py))
                    }),
                ),
            ];
            for (name, hit) in &variants {
                for dx in 0..64 {
                    let px = x + f64::from(dx);
                    assert_eq!(hit(px, y), model.hit(px, y), "{name}");
                }
                harness::bench(area, name, n, || {
                    step = step.wrapping_add(1) % 64;
                    black_box(hit(x + f64::from(step), y));
                });
            }
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_workspace_switch() {
    for n in SCALES {
        let mut model = model(n);
        for (at, window) in model.windows.iter_mut().enumerate() {
            window.workspace = at % 2;
        }
        let lists: [Vec<WindowId>; 2] = [0, 1].map(|ws| {
            model
                .windows
                .iter()
                .rev()
                .filter(|w| w.workspace == ws)
                .map(|w| w.id)
                .collect()
        });
        let mut target = 0;
        harness::bench("workspace_switch", "current", n, || {
            target ^= 1;
            black_box(model.switch_workspace(target));
            black_box(model.visible_top_first_iter().next());
            black_box(model.hit(700.0, 400.0));
        });
        harness::bench("workspace_switch", "switch_and_collect_ids", n, || {
            target ^= 1;
            model.switch_workspace(target);
            let ids: Vec<WindowId> = model.visible_top_first_iter().collect();
            black_box(ids);
        });
        harness::bench("workspace_switch", "cached_per_workspace_lists", n, || {
            target ^= 1;
            model.switch_workspace(target);
            black_box(lists[target].first());
        });
        for (name, top_id) in TOP_ID {
            for ws in [0, 1] {
                model.switch_workspace(ws);
                let want = model.visible_top_first_iter().next();
                assert_eq!(top_id(&model), want, "{name}");
            }
            harness::bench("workspace_switch", name, n, || {
                target ^= 1;
                model.switch_workspace(target);
                black_box(top_id(&model));
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_window_open_close() {
    for n in SCALES {
        let mut current = model(n);
        let area = Rect::new(0, 0, 1920, 1040);
        let id = n as WindowId + 1;
        harness::bench("open_close", "current", n, || {
            let rect = current.cascade_rect(0, area);
            current.add(id, rect, 0);
            black_box(current.remove(id));
        });
        let mut windows = model(n).windows;
        harness::bench("close_top", "rposition", n, || {
            let at = windows
                .iter()
                .rposition(|w| w.id == black_box(n as WindowId));
            if let Some(at) = at {
                let window = windows.remove(at);
                windows.push(window);
            }
        });
        harness::bench("close_top", "position", n, || {
            let at = windows
                .iter()
                .position(|w| w.id == black_box(n as WindowId));
            if let Some(at) = at {
                let window = windows.remove(at);
                windows.push(window);
            }
        });
        harness::bench("close_top", "retain", n, || {
            let mut removed = None;
            windows.retain(|w| {
                let keep = w.id != black_box(n as WindowId);
                if !keep {
                    removed = Some(w.clone());
                }
                keep
            });
            windows.extend(removed);
        });
        for (name, to_top) in TO_TOP {
            let mut stack = model(n).windows;
            let mut want = stack.clone();
            want[..].rotate_left(1);
            to_top(&mut stack, 1);
            assert_eq!(stack, want, "{name}");
            harness::bench("close_top", name, n, || {
                to_top(&mut stack, black_box(n as WindowId));
                black_box(&mut stack);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_raise() {
    for n in SCALES {
        let mut current = model(n);
        harness::bench("raise_second", "current", n, || {
            black_box(current.cycle_focus());
        });
        let mut ids: Vec<Managed> = model(n).windows;
        harness::bench("raise_second", "remove_push", n, || {
            let at = ids.len() - 2;
            let window = ids.remove(at);
            ids.push(window);
        });
        harness::bench("raise_second", "rotate_left", n, || {
            let at = ids.len() - 2;
            ids[at..].rotate_left(1);
        });
        harness::bench("raise_second", "swap", n, || {
            let len = ids.len();
            ids.swap(len - 2, len - 1);
        });
        for (name, raise) in RAISE_SECOND {
            let mut stack = model(n).windows;
            let mut want = stack.clone();
            let at = want.len() - 2;
            want[at..].rotate_left(1);
            raise(&mut stack);
            assert_eq!(stack, want, "{name}");
            harness::bench("raise_second", name, n, || {
                raise(&mut stack);
                black_box(&mut stack);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_show_desktop() {
    for n in SCALES {
        let mut current = model(n);
        harness::bench("show_desktop", "current", n, || {
            current.toggle_show_desktop();
            current.toggle_show_desktop();
        });
        let mut windows = model(n).windows;
        harness::bench("show_desktop", "single_pass_flags", n, || {
            for window in &mut windows {
                window.minimized = true;
            }
            black_box(&mut windows);
            for window in &mut windows {
                window.minimized = false;
            }
            windows.reverse();
        });
        for (name, toggle) in HIDE_SHOW {
            let mut stack = model(n).windows;
            let want = stack.clone();
            toggle(&mut stack);
            assert_eq!(stack, want, "{name}");
            harness::bench("show_desktop", name, n, || {
                toggle(&mut stack);
                black_box(&mut stack);
            });
        }
    }
}

/// `(stack position, [x0, y0, x1, y1])` of every visible window, topmost first. The box is an
/// inclusive superset of everything the window can answer, as in `HitIndex::rebuild`.
fn reach_boxes(model: &WindowModel) -> Vec<(usize, [i64; 4])> {
    model
        .windows
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, w)| w.workspace == model.current && !w.minimized)
        .map(|(at, w)| (at, reach_box(model, w)))
        .collect()
}

fn reach_box(model: &WindowModel, window: &Managed) -> [i64; 4] {
    let frame = window.frame();
    let grow = i64::from(model.grips_for_rect(window.rect).band.max(RESIZE_OUTSIDE));
    let (x, y) = (i64::from(frame.x), i64::from(frame.y));
    [
        x - grow,
        y - grow,
        x + i64::from(frame.w) + grow,
        y + i64::from(frame.h) + grow,
    ]
}

fn in_box(b: &[i64; 4], x: i64, y: i64) -> bool {
    x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3]
}

fn floored(px: f64, py: f64) -> (i64, i64) {
    (px.floor() as i64, py.floor() as i64)
}

/// Elementary intervals of one axis: `lists[k]` holds the ranks covering `edges[k]..edges[k + 1]`.
fn slabs(boxes: &[(usize, [i64; 4])], axis: usize) -> (Vec<i64>, Vec<Vec<usize>>) {
    let mut edges: Vec<i64> = boxes
        .iter()
        .flat_map(|(_, b)| [b[axis], b[axis + 2] + 1])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let lists = edges
        .iter()
        .map(|&edge| {
            (0..boxes.len())
                .filter(|&rank| boxes[rank].1[axis] <= edge && boxes[rank].1[axis + 2] >= edge)
                .collect()
        })
        .collect();
    (edges, lists)
}

fn slab_at(edges: &[i64], value: i64) -> Option<usize> {
    edges.partition_point(|&edge| edge <= value).checked_sub(1)
}

type HitFn<'a> = Box<dyn Fn(f64, f64) -> Option<Hit> + 'a>;

#[test]
#[ignore = "benchmark"]
fn bench_window_hit_variants() {
    for n in SCALES {
        let model = model(n);
        let model = &model;
        let at_position =
            |at: usize, px: f64, py: f64| model.hit_window(&model.windows[at], px, py);
        let boxes = reach_boxes(model);
        let soa: [Vec<i64>; 4] =
            std::array::from_fn(|side| boxes.iter().map(|(_, b)| b[side]).collect());
        let (x_edges, x_lists) = slabs(&boxes, 0);
        let (y_edges, y_lists) = slabs(&boxes, 1);
        let words = boxes.len().div_ceil(64);
        let to_bits = |list: &Vec<usize>| {
            let mut bits = vec![0_u64; words];
            for &rank in list {
                bits[rank / 64] |= 1 << (rank % 64);
            }
            bits
        };
        let x_bits: Vec<Vec<u64>> = x_lists.iter().map(to_bits).collect();
        let y_bits: Vec<Vec<u64>> = y_lists.iter().map(to_bits).collect();
        let groups: Vec<[i64; 4]> = boxes
            .chunks(16)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |u, (_, b)| {
                        [
                            u[0].min(b[0]),
                            u[1].min(b[1]),
                            u[2].max(b[2]),
                            u[3].max(b[3]),
                        ]
                    })
            })
            .collect();
        let mut by_left: Vec<usize> = (0..boxes.len()).collect();
        by_left.sort_by_key(|&rank| boxes[rank].1[0]);
        let reach_right: Vec<i64> = by_left
            .iter()
            .scan(i64::MIN, |max, &rank| {
                *max = (*max).max(boxes[rank].1[2]);
                Some(*max)
            })
            .collect();

        let variants: Vec<(&str, HitFn<'_>)> = vec![
            ("current", Box::new(|px: f64, py: f64| model.hit(px, py))),
            (
                "linear_walk",
                Box::new(|px: f64, py: f64| model.hit_linear(px, py)),
            ),
            (
                "walk_box_prefilter",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    model
                        .windows
                        .iter()
                        .rev()
                        .filter(|w| w.workspace == model.current && !w.minimized)
                        .filter(|w| in_box(&reach_box(model, w), x, y))
                        .find_map(|w| model.hit_window(w, px, py))
                }),
            ),
            (
                "cached_boxes",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    boxes
                        .iter()
                        .filter(|(_, b)| in_box(b, x, y))
                        .find_map(|&(at, _)| at_position(at, px, py))
                }),
            ),
            (
                "cached_soa",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let [x0, y0, x1, y1] = &soa;
                    x0.iter()
                        .zip(y0)
                        .zip(x1)
                        .zip(y1)
                        .enumerate()
                        .filter(|(_, (((l, t), r), b))| {
                            x >= **l && y >= **t && x <= **r && y <= **b
                        })
                        .find_map(|(rank, _)| at_position(boxes[rank].0, px, py))
                }),
            ),
            (
                "branchless_mask64",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    for (chunk_at, chunk) in boxes.chunks(64).enumerate() {
                        let mut mask = 0_u64;
                        for (bit, (_, b)) in chunk.iter().enumerate() {
                            let inside = (x >= b[0]) && (x <= b[2]) && (y >= b[1]) && (y <= b[3]);
                            mask |= u64::from(inside) << bit;
                        }
                        while mask != 0 {
                            let rank = chunk_at * 64 + mask.trailing_zeros() as usize;
                            if let Some(hit) = at_position(boxes[rank].0, px, py) {
                                return Some(hit);
                            }
                            mask &= mask - 1;
                        }
                    }
                    None
                }),
            ),
            (
                "x_slabs",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let slab = slab_at(&x_edges, x)?;
                    x_lists[slab]
                        .iter()
                        .filter(|&&rank| y >= boxes[rank].1[1] && y <= boxes[rank].1[3])
                        .find_map(|&rank| at_position(boxes[rank].0, px, py))
                }),
            ),
            (
                "y_bands",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let slab = slab_at(&y_edges, y)?;
                    y_lists[slab]
                        .iter()
                        .filter(|&&rank| x >= boxes[rank].1[0] && x <= boxes[rank].1[2])
                        .find_map(|&rank| at_position(boxes[rank].0, px, py))
                }),
            ),
            (
                "xy_slab_bitsets",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let column = &x_bits[slab_at(&x_edges, x)?];
                    let row = &y_bits[slab_at(&y_edges, y)?];
                    for (word, (a, b)) in column.iter().zip(row).enumerate() {
                        let mut mask = a & b;
                        while mask != 0 {
                            let rank = word * 64 + mask.trailing_zeros() as usize;
                            if let Some(hit) = at_position(boxes[rank].0, px, py) {
                                return Some(hit);
                            }
                            mask &= mask - 1;
                        }
                    }
                    None
                }),
            ),
            (
                "grouped_boxes16",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    boxes
                        .chunks(16)
                        .zip(&groups)
                        .filter(|(_, group)| in_box(group, x, y))
                        .flat_map(|(chunk, _)| chunk)
                        .filter(|(_, b)| in_box(b, x, y))
                        .find_map(|&(at, _)| at_position(at, px, py))
                }),
            ),
            (
                "sorted_left_sweep",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let end = by_left.partition_point(|&rank| boxes[rank].1[0] <= x);
                    let mut best: Option<(usize, Hit)> = None;
                    for i in (0..end).rev() {
                        if reach_right[i] < x {
                            break;
                        }
                        let rank = by_left[i];
                        if best.as_ref().is_some_and(|(top, _)| *top < rank)
                            || !in_box(&boxes[rank].1, x, y)
                        {
                            continue;
                        }
                        if let Some(hit) = at_position(boxes[rank].0, px, py) {
                            best = Some((rank, hit));
                        }
                    }
                    best.map(|(_, hit)| hit)
                }),
            ),
        ];

        let points: Vec<(f64, f64)> = (0..64_i32)
            .map(|i| {
                (
                    f64::from(i * 617 % 3900) + 0.25,
                    f64::from(i * 251 % 1200) + 0.5,
                )
            })
            .collect();
        let checks = (0..4000_i32).map(|i| {
            (
                f64::from(i * 37 % 4200 - 100) + 0.5,
                f64::from(i * 53 % 1300 - 50) - 0.25,
            )
        });
        for (px, py) in checks.chain(points.iter().copied()) {
            let expected = model.hit_linear(px, py);
            for (name, hit) in &variants {
                assert_eq!(hit(px, py), expected, "{name} at ({px}, {py})");
            }
        }
        for (name, hit) in &variants {
            let mut step = 0;
            harness::bench("window_hit", name, n, || {
                step = (step + 1) % points.len();
                let (px, py) = black_box(points[step]);
                black_box(hit(px, py));
            });
        }
    }
}
type Fill<'a, T> = Box<dyn FnMut(&mut Vec<T>) + 'a>;
type Pick<'a, T> = Box<dyn FnMut() -> T + 'a>;

/// Asserts that every variant fills what the first (`current`) fills, then times each.
fn race_fill<T: PartialEq + std::fmt::Debug>(
    area: &str,
    n: usize,
    mut variants: Vec<(&str, Fill<'_, T>)>,
) {
    let (mut want, mut got) = (Vec::new(), Vec::new());
    (variants[0].1)(&mut want);
    for (name, fill) in &mut variants {
        fill(&mut got);
        assert_eq!(got, want, "{area} {name}");
    }
    for (name, fill) in &mut variants {
        harness::bench(area, name, n, || {
            fill(&mut got);
            black_box(&got);
        });
    }
}

/// [`race_fill`] for variants that return a value.
fn race<T: PartialEq + std::fmt::Debug>(
    area: &str,
    n: usize,
    mut variants: Vec<(&str, Pick<'_, T>)>,
) {
    let want = (variants[0].1)();
    for (name, pick) in &mut variants {
        assert_eq!(pick(), want, "{area} {name}");
    }
    for (name, pick) in &mut variants {
        harness::bench(area, name, n, || {
            black_box(pick());
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_scene_walk() {
    for n in SCALES {
        let mut model = model(n);
        for (at, window) in model.windows.iter_mut().enumerate() {
            window.minimized = at % 5 == 4;
            window.workspace = usize::from(at % 7 == 6);
        }
        let model = &model;
        let shown = |w: &Managed| !w.minimized && w.workspace == model.current;
        let indices: Vec<usize> = (0..model.windows.len())
            .rev()
            .filter(|&at| shown(&model.windows[at]))
            .collect();
        let rects: Vec<Rect> = indices.iter().map(|&at| model.windows[at].rect).collect();
        let sorted: Vec<(WindowId, usize)> = model
            .windows
            .iter()
            .enumerate()
            .map(|(at, w)| (w.id, at))
            .collect();
        let variants: Vec<(&str, Fill<'_, Rect>)> = vec![
            (
                "current",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend(model.visible_top_first_windows().map(|w| w.rect));
                }),
            ),
            (
                "ids_then_get",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend(
                        model
                            .visible_top_first_iter()
                            .filter_map(|id| model.get(id).map(|w| w.rect)),
                    );
                }),
            ),
            (
                "ids_then_forward_get",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend(model.visible_top_first_iter().filter_map(|id| {
                        model.windows.iter().find(|w| w.id == id).map(|w| w.rect)
                    }));
                }),
            ),
            (
                "temporary_hash_index",
                Box::new(|out: &mut Vec<Rect>| {
                    let map: HashMap<WindowId, &Managed> =
                        model.windows.iter().map(|w| (w.id, w)).collect();
                    out.clear();
                    out.extend(
                        model
                            .visible_top_first_iter()
                            .filter_map(|id| map.get(&id).map(|w| w.rect)),
                    );
                }),
            ),
            (
                "sorted_side_index",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend(model.visible_top_first_iter().filter_map(|id| {
                        sorted
                            .binary_search_by_key(&id, |e| e.0)
                            .ok()
                            .map(|at| model.windows[sorted[at].1].rect)
                    }));
                }),
            ),
            (
                "indexed_reverse_loop",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    for at in (0..model.windows.len()).rev() {
                        if shown(&model.windows[at]) {
                            out.push(model.windows[at].rect);
                        }
                    }
                }),
            ),
            (
                "forward_then_reverse",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend(model.windows.iter().filter(|w| shown(w)).map(|w| w.rect));
                    out.reverse();
                }),
            ),
            (
                "rchunks16",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    for chunk in model.windows.rchunks(16) {
                        for window in chunk.iter().rev() {
                            if shown(window) {
                                out.push(window.rect);
                            }
                        }
                    }
                }),
            ),
            (
                "cached_index_list",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend(indices.iter().map(|&at| model.windows[at].rect));
                }),
            ),
            (
                "cached_rect_list",
                Box::new(|out: &mut Vec<Rect>| {
                    out.clear();
                    out.extend_from_slice(&rects);
                }),
            ),
        ];
        race_fill("scene_walk", n, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_occlusion() {
    let empty = |r: Rect| r.w <= 0 || r.h <= 0;
    let edges = |r: Rect| [r.x, r.y, r.x + r.w, r.y + r.h];
    for n in SCALES {
        for (area, cover) in [("occlusion_open", false), ("occlusion_maximized_top", true)] {
            let mut stack: Vec<(WindowId, Rect)> = model(n)
                .windows
                .iter()
                .rev()
                .map(|w| (w.id, w.rect))
                .collect();
            if cover {
                stack[0].1 = Rect::new(0, 0, 4000, 1400);
            }
            let stack = &stack;
            let mut scratch = (Vec::new(), Vec::new());
            let (mut newest, mut largest, mut oldest, mut every) = (
                Vec::<Rect>::new(),
                Vec::<Rect>::new(),
                Vec::<Rect>::new(),
                Vec::<Rect>::new(),
            );
            let (mut boxes, mut unions, mut sizes) = (
                Vec::<[i32; 4]>::new(),
                Vec::<Rect>::new(),
                Vec::<Rect>::new(),
            );
            let variants: Vec<(&str, Fill<'_, WindowId>)> = vec![
                (
                    "current",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        occlusion::occluded_into(black_box(stack), &mut scratch.0, &mut scratch.1);
                        out.clone_from(&scratch.1);
                    }),
                ),
                (
                    "thread_local_scratch",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        occlusion::with_occluded(black_box(stack), |covered| {
                            out.clear();
                            out.extend_from_slice(covered);
                        });
                    }),
                ),
                (
                    "allocating",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        *out = occlusion::occluded(black_box(stack));
                    }),
                ),
                (
                    "newest_cover_first",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        newest.clear();
                        out.clear();
                        for &(id, rect) in black_box(stack) {
                            if newest.iter().rev().any(|c: &Rect| c.covers(rect)) {
                                out.push(id);
                            } else if !empty(rect) {
                                newest.push(rect);
                            }
                        }
                    }),
                ),
                (
                    "largest_cover_first",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        largest.clear();
                        out.clear();
                        let size = |r: &Rect| i64::from(r.w) * i64::from(r.h);
                        for &(id, rect) in black_box(stack) {
                            if largest.iter().any(|c: &Rect| c.covers(rect)) {
                                out.push(id);
                            } else if !empty(rect) {
                                let at = largest.partition_point(|c| size(c) >= size(&rect));
                                largest.insert(at, rect);
                            }
                        }
                    }),
                ),
                (
                    "oldest_cover_first",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        oldest.clear();
                        out.clear();
                        for &(id, rect) in black_box(stack) {
                            if oldest.iter().any(|c: &Rect| c.covers(rect)) {
                                out.push(id);
                            } else if !empty(rect) {
                                oldest.push(rect);
                            }
                        }
                    }),
                ),
                (
                    "all_pairs_above",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        out.clear();
                        let stack = black_box(stack);
                        for (at, &(id, rect)) in stack.iter().enumerate() {
                            if stack[..at].iter().any(|&(_, c)| c.covers(rect)) {
                                out.push(id);
                            }
                        }
                    }),
                ),
                (
                    "keep_covered_as_covers",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        every.clear();
                        out.clear();
                        for &(id, rect) in black_box(stack) {
                            if every.iter().rev().any(|c: &Rect| c.covers(rect)) {
                                out.push(id);
                            }
                            every.push(rect);
                        }
                    }),
                ),
                (
                    "cached_edge_boxes",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        boxes.clear();
                        out.clear();
                        for &(id, rect) in black_box(stack) {
                            if empty(rect) {
                                continue;
                            }
                            let [x0, y0, x1, y1] = edges(rect);
                            if boxes.iter().rev().any(|b: &[i32; 4]| {
                                (x0 >= b[0]) && (y0 >= b[1]) && (x1 <= b[2]) && (y1 <= b[3])
                            }) {
                                out.push(id);
                            } else {
                                boxes.push([x0, y0, x1, y1]);
                            }
                        }
                    }),
                ),
                (
                    "union_box_reject",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        unions.clear();
                        out.clear();
                        let mut all = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
                        for &(id, rect) in black_box(stack) {
                            let [x0, y0, x1, y1] = edges(rect);
                            if x0 >= all[0]
                                && y0 >= all[1]
                                && x1 <= all[2]
                                && y1 <= all[3]
                                && unions.iter().rev().any(|c: &Rect| c.covers(rect))
                            {
                                out.push(id);
                            } else if !empty(rect) {
                                all = [
                                    all[0].min(x0),
                                    all[1].min(y0),
                                    all[2].max(x1),
                                    all[3].max(y1),
                                ];
                                unions.push(rect);
                            }
                        }
                    }),
                ),
                (
                    "max_size_reject",
                    Box::new(move |out: &mut Vec<WindowId>| {
                        sizes.clear();
                        out.clear();
                        let (mut widest, mut tallest) = (0, 0);
                        for &(id, rect) in black_box(stack) {
                            if rect.w <= widest
                                && rect.h <= tallest
                                && sizes.iter().rev().any(|c: &Rect| c.covers(rect))
                            {
                                out.push(id);
                            } else if !empty(rect) {
                                widest = widest.max(rect.w);
                                tallest = tallest.max(rect.h);
                                sizes.push(rect);
                            }
                        }
                    }),
                ),
            ];
            race_fill(area, n, variants);
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_switcher_order() {
    for n in SCALES {
        let mut model = model(n);
        for (at, window) in model.windows.iter_mut().enumerate() {
            window.workspace = usize::from(at % 3 == 2);
            window.minimized = at % 5 == 4;
        }
        let model = &model;
        let listed = |w: &Managed| w.workspace == model.current;
        let cached = model.switcher_order_in_scope(false);
        let variants: Vec<(&str, Fill<'_, WindowId>)> = vec![
            (
                "current",
                Box::new(|out: &mut Vec<WindowId>| *out = model.switcher_order_in_scope(false)),
            ),
            (
                "collect",
                Box::new(|out: &mut Vec<WindowId>| {
                    *out = model
                        .windows
                        .iter()
                        .rev()
                        .filter(|w| listed(w))
                        .map(|w| w.id)
                        .collect();
                }),
            ),
            (
                "count_then_exact",
                Box::new(|out: &mut Vec<WindowId>| {
                    let count = model.windows.iter().filter(|w| listed(w)).count();
                    let mut order = Vec::with_capacity(count);
                    order.extend(
                        model
                            .windows
                            .iter()
                            .rev()
                            .filter(|w| listed(w))
                            .map(|w| w.id),
                    );
                    *out = order;
                }),
            ),
            (
                "reused_buffer",
                Box::new(|out: &mut Vec<WindowId>| {
                    out.clear();
                    out.extend(
                        model
                            .windows
                            .iter()
                            .rev()
                            .filter(|w| listed(w))
                            .map(|w| w.id),
                    );
                }),
            ),
            (
                "push_loop",
                Box::new(|out: &mut Vec<WindowId>| {
                    let mut order = Vec::new();
                    for window in model.windows.iter().rev() {
                        if listed(window) {
                            order.push(window.id);
                        }
                    }
                    *out = order;
                }),
            ),
            (
                "forward_then_reverse",
                Box::new(|out: &mut Vec<WindowId>| {
                    out.clear();
                    out.extend(model.windows.iter().filter(|w| listed(w)).map(|w| w.id));
                    out.reverse();
                }),
            ),
            (
                "all_ids_then_retain",
                Box::new(|out: &mut Vec<WindowId>| {
                    out.clear();
                    out.extend(model.windows.iter().rev().map(|w| w.id));
                    let mut windows = model.windows.iter().rev();
                    out.retain(|_| windows.next().is_some_and(listed));
                }),
            ),
            (
                "branchless_compact",
                Box::new(|out: &mut Vec<WindowId>| {
                    out.clear();
                    out.resize(model.windows.len(), 0);
                    let mut len = 0;
                    for window in model.windows.iter().rev() {
                        out[len] = window.id;
                        len += usize::from(listed(window));
                    }
                    out.truncate(len);
                }),
            ),
            (
                "deque_push_front",
                Box::new(|out: &mut Vec<WindowId>| {
                    let mut order = std::collections::VecDeque::with_capacity(model.windows.len());
                    for window in model.windows.iter().filter(|w| listed(w)) {
                        order.push_front(window.id);
                    }
                    *out = order.into();
                }),
            ),
            (
                "rchunks16",
                Box::new(|out: &mut Vec<WindowId>| {
                    out.clear();
                    for chunk in model.windows.rchunks(16) {
                        out.extend(chunk.iter().rev().filter(|w| listed(w)).map(|w| w.id));
                    }
                }),
            ),
            (
                "cached_list",
                Box::new(move |out: &mut Vec<WindowId>| out.clone_from(&cached)),
            ),
        ];
        race_fill("switcher_order", n, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_focus_direction() {
    for n in SCALES {
        let model = model(n);
        let model = &model;
        let middle = |r: Rect| (i64::from(r.x + r.w / 2), i64::from(r.y + r.h / 2));
        // Score of `w` seen from the middle of window 1, rightwards; `None` when not a target.
        let score = move |from: (i64, i64), w: &Managed| {
            if w.id == 1 || w.workspace != model.current || w.minimized {
                return None;
            }
            let (x, y) = middle(w.frame());
            (x > from.0).then(|| (x - from.0) * 4 + (y - from.1).abs())
        };
        let origin = move || model.get(black_box(1)).map(|w| middle(w.frame()));
        let centres: Vec<(i64, i64)> = model.windows.iter().map(|w| middle(w.frame())).collect();
        let mut by_x: Vec<usize> = (0..model.windows.len()).collect();
        by_x.sort_by_key(|&at| centres[at].0);
        let scored = move |from: (i64, i64)| {
            model
                .windows
                .iter()
                .enumerate()
                .filter_map(move |(at, w)| score(from, w).map(|s| (s, at, w.id)))
        };
        let variants: Vec<(&str, Pick<'_, Option<WindowId>>)> = vec![
            (
                "current",
                Box::new(move || model.focus_direction(black_box(1), GridDirection::Right)),
            ),
            (
                "min_by_key",
                Box::new(move || scored(origin()?).min_by_key(|e| e.0).map(|e| e.2)),
            ),
            (
                "fold",
                Box::new(move || {
                    scored(origin()?)
                        .fold(None, |best: Option<(i64, usize, WindowId)>, e| match best {
                            Some(b) if b.0 <= e.0 => Some(b),
                            _ => Some(e),
                        })
                        .map(|e| e.2)
                }),
            ),
            (
                "collect_then_min",
                Box::new(move || {
                    let all: Vec<_> = scored(origin()?).collect();
                    all.iter().min().map(|e| e.2)
                }),
            ),
            (
                "sort_then_first",
                Box::new(move || {
                    let mut all: Vec<_> = scored(origin()?).collect();
                    all.sort_unstable();
                    all.first().map(|e| e.2)
                }),
            ),
            (
                "binary_heap",
                Box::new(move || {
                    let heap: std::collections::BinaryHeap<_> =
                        scored(origin()?).map(std::cmp::Reverse).collect();
                    heap.peek().map(|e| e.0.2)
                }),
            ),
            (
                "reverse_walk_keep_ties",
                Box::new(move || {
                    let from = origin()?;
                    let mut best: Option<(i64, WindowId)> = None;
                    for window in model.windows.iter().rev() {
                        if let Some(s) = score(from, window)
                            && best.is_none_or(|b| s <= b.0)
                        {
                            best = Some((s, window.id));
                        }
                    }
                    best.map(|e| e.1)
                }),
            ),
            (
                "cached_centres",
                Box::new(move || {
                    let from = origin()?;
                    model
                        .windows
                        .iter()
                        .zip(&centres)
                        .filter(|(w, c)| {
                            c.0 > from.0 && w.workspace == model.current && !w.minimized
                        })
                        .min_by_key(|(_, c)| (c.0 - from.0) * 4 + (c.1 - from.1).abs())
                        .map(|(w, _)| w.id)
                }),
            ),
            (
                "packed_u64_key",
                Box::new(move || {
                    scored(origin()?)
                        .map(|(s, at, _)| ((s as u64) << 20) | at as u64)
                        .min()
                        .map(|key| model.windows[(key & 0xF_FFFF) as usize].id)
                }),
            ),
            (
                "x_sorted_with_cutoff",
                Box::new({
                    let centres: Vec<(i64, i64)> =
                        model.windows.iter().map(|w| middle(w.frame())).collect();
                    move || {
                        let from = origin()?;
                        let start = by_x.partition_point(|&at| centres[at].0 <= from.0);
                        let mut best: Option<(i64, usize)> = None;
                        for &at in &by_x[start..] {
                            if best.is_some_and(|b| (centres[at].0 - from.0) * 4 > b.0) {
                                break;
                            }
                            if let Some(s) = score(from, &model.windows[at])
                                && best.is_none_or(|b| (s, at) < b)
                            {
                                best = Some((s, at));
                            }
                        }
                        best.map(|(_, at)| model.windows[at].id)
                    }
                }),
            ),
            (
                "chunked_min",
                Box::new(move || {
                    let from = origin()?;
                    model
                        .windows
                        .chunks(16)
                        .filter_map(|chunk| {
                            chunk
                                .iter()
                                .filter_map(|w| score(from, w).map(|s| (s, w.id)))
                                .min_by_key(|e| e.0)
                        })
                        .min_by_key(|e| e.0)
                        .map(|e| e.1)
                }),
            ),
        ];
        race("focus_direction", n, variants);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_motion_over_empty() {
    for n in SCALES {
        let model = model(n);
        let model = &model;
        let boxes = reach_boxes(model);
        let union = boxes
            .iter()
            .fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |u, (_, b)| {
                [
                    u[0].min(b[0]),
                    u[1].min(b[1]),
                    u[2].max(b[2]),
                    u[3].max(b[3]),
                ]
            });
        let groups: Vec<[i64; 4]> = boxes
            .chunks(16)
            .map(|chunk| {
                chunk
                    .iter()
                    .fold([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |u, (_, b)| {
                        [
                            u[0].min(b[0]),
                            u[1].min(b[1]),
                            u[2].max(b[2]),
                            u[3].max(b[3]),
                        ]
                    })
            })
            .collect();
        let (x_edges, x_lists) = slabs(&boxes, 0);
        let (y_edges, y_lists) = slabs(&boxes, 1);
        let at = move |i: usize, px: f64, py: f64| model.hit_window(&model.windows[i], px, py);
        let scan = |ranks: &[usize], px: f64, py: f64| {
            let (x, y) = floored(px, py);
            ranks
                .iter()
                .filter(|&&rank| in_box(&boxes[rank].1, x, y))
                .find_map(|&rank| at(boxes[rank].0, px, py))
        };
        let walk_boxes = |px: f64, py: f64| {
            let (x, y) = floored(px, py);
            boxes
                .iter()
                .filter(|(_, b)| in_box(b, x, y))
                .find_map(|&(i, _)| at(i, px, py))
        };
        let variants: Vec<(&str, HitFn<'_>)> = vec![
            (
                "current",
                Box::new(|px: f64, py: f64| -> Option<Hit> { model.hit(px, py) }),
            ),
            (
                "linear_walk",
                Box::new(|px: f64, py: f64| -> Option<Hit> { model.hit_linear(px, py) }),
            ),
            (
                "walk_box_prefilter",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    model
                        .windows
                        .iter()
                        .rev()
                        .filter(|w| w.workspace == model.current && !w.minimized)
                        .filter(|w| in_box(&reach_box(model, w), x, y))
                        .find_map(|w| model.hit_window(w, px, py))
                }),
            ),
            ("cached_boxes", Box::new(&walk_boxes)),
            (
                "union_box_reject",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    if !in_box(&union, x, y) {
                        return None;
                    }
                    walk_boxes(px, py)
                }),
            ),
            (
                "grouped_boxes16",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    boxes
                        .chunks(16)
                        .zip(&groups)
                        .filter(|(_, group)| in_box(group, x, y))
                        .flat_map(|(chunk, _)| chunk)
                        .filter(|(_, b)| in_box(b, x, y))
                        .find_map(|&(i, _)| at(i, px, py))
                }),
            ),
            (
                "branchless_any_first",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let any = boxes.iter().fold(false, |any, (_, b)| {
                        any || ((x >= b[0]) && (x <= b[2]) && (y >= b[1]) && (y <= b[3]))
                    });
                    if !any {
                        return None;
                    }
                    walk_boxes(px, py)
                }),
            ),
            (
                "x_slabs",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let slab = slab_at(&x_edges, floored(px, py).0)?;
                    scan(&x_lists[slab], px, py)
                }),
            ),
            (
                "y_bands",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let slab = slab_at(&y_edges, floored(px, py).1)?;
                    scan(&y_lists[slab], px, py)
                }),
            ),
            (
                "shorter_of_both_slabs",
                Box::new(|px: f64, py: f64| -> Option<Hit> {
                    let (x, y) = floored(px, py);
                    let column = &x_lists[slab_at(&x_edges, x)?];
                    let row = &y_lists[slab_at(&y_edges, y)?];
                    let shorter = if column.len() < row.len() {
                        column
                    } else {
                        row
                    };
                    scan(shorter, px, py)
                }),
            ),
        ];
        // Every variant answers like the current path over hits and misses alike.
        for i in 0..4000_i32 {
            let px = f64::from(i * 37 % 4200 - 100) + 0.5;
            let py = f64::from(i * 53 % 1300 - 50) - 0.25;
            let want = model.hit(px, py);
            for (name, hit) in &variants {
                assert_eq!(hit(px, py), want, "{name} at ({px}, {py})");
            }
        }
        for (name, hit) in &variants {
            let mut step = 0_u32;
            harness::bench("motion_over_empty", name, n, || {
                step = step.wrapping_add(1) % 64;
                let point = black_box((9000.0 + f64::from(step), 9000.0));
                assert!(hit(point.0, point.1).is_none());
            });
        }
    }
}
