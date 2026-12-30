//! Window-model hot paths: lookup, scene walk, commit limit sync, pointer hit, workspace switch,
//! open/close, raise, occlusion, Alt+Tab, directional focus and show desktop.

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
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_scene_walk() {
    for n in SCALES {
        let model = model(n);
        harness::bench("scene_walk", "current_borrowing", n, || {
            for window in model.visible_top_first_windows() {
                black_box(window.rect);
            }
        });
        harness::bench("scene_walk", "ids_then_get", n, || {
            for id in model.visible_top_first_iter() {
                black_box(model.get(id).map(|w| w.rect));
            }
        });
        harness::bench("scene_walk", "ids_then_forward_get", n, || {
            for id in model.visible_top_first_iter() {
                black_box(model.windows.iter().find(|w| w.id == id).map(|w| w.rect));
            }
        });
        harness::bench("scene_walk", "temporary_hash_index", n, || {
            let map: HashMap<WindowId, &Managed> =
                model.windows.iter().map(|w| (w.id, w)).collect();
            for id in model.visible_top_first_iter() {
                black_box(map.get(&id).map(|w| w.rect));
            }
        });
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
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_pointer_motion() {
    for n in SCALES {
        let model = model(n);
        for (area, x, y) in [
            ("motion_over_window", 700.0, 400.0),
            ("motion_over_empty", 9000.0, 9000.0),
        ] {
            let mut step = 0_u32;
            harness::bench(area, "current_index", n, || {
                step = step.wrapping_add(1) % 64;
                black_box(model.hit(x + f64::from(step), y));
            });
            harness::bench(area, "linear_walk", n, || {
                step = step.wrapping_add(1) % 64;
                black_box(model.hit_linear(x + f64::from(step), y));
            });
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
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_occlusion() {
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
            let (mut covers, mut out) = (Vec::new(), Vec::new());
            harness::bench(area, "current_scratch", n, || {
                occlusion::occluded_into(black_box(&stack), &mut covers, &mut out);
                black_box(&out);
            });
            harness::bench(area, "thread_local_scratch", n, || {
                occlusion::with_occluded(black_box(&stack), |covered| {
                    black_box(covered);
                });
            });
            harness::bench(area, "allocating", n, || {
                black_box(occlusion::occluded(black_box(&stack)));
            });
            harness::bench(area, "newest_cover_first", n, || {
                covers.clear();
                out.clear();
                for &(id, rect) in black_box(&stack) {
                    if covers.iter().rev().any(|c: &Rect| c.covers(rect)) {
                        out.push(id);
                    } else if rect.w > 0 && rect.h > 0 {
                        covers.push(rect);
                    }
                }
                black_box(&out);
            });
            harness::bench(area, "largest_cover_first", n, || {
                covers.clear();
                out.clear();
                for &(id, rect) in black_box(&stack) {
                    if covers.iter().any(|c: &Rect| c.covers(rect)) {
                        out.push(id);
                    } else if rect.w > 0 && rect.h > 0 {
                        let size = |r: &Rect| i64::from(r.w) * i64::from(r.h);
                        let at = covers.partition_point(|c| size(c) >= size(&rect));
                        covers.insert(at, rect);
                    }
                }
                black_box(&out);
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_switcher_order() {
    for n in SCALES {
        let model = model(n);
        harness::bench("switcher_order", "current", n, || {
            black_box(model.switcher_order_in_scope(false));
        });
        harness::bench("switcher_order", "preallocated", n, || {
            let mut order = Vec::with_capacity(model.windows.len());
            order.extend(model.visible_top_first_iter());
            black_box(order);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_focus_direction() {
    for n in SCALES {
        let model = model(n);
        harness::bench("focus_direction", "current", n, || {
            black_box(model.focus_direction(black_box(1), GridDirection::Right));
        });
        harness::bench("focus_direction", "min_by_key", n, || {
            let origin = model.get(black_box(1)).map(Managed::frame);
            black_box(origin.and_then(|from| {
                model
                    .visible_top_first_windows()
                    .filter_map(|w| {
                        let to = w.frame();
                        let dx = i64::from(to.x + to.w / 2) - i64::from(from.x + from.w / 2);
                        let dy = i64::from(to.y + to.h / 2) - i64::from(from.y + from.h / 2);
                        (dx > 0).then_some((dx * 4 + dy.abs(), w.id))
                    })
                    .min_by_key(|e| e.0)
            }));
        });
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
                            let inside = (x >= b[0]) & (x <= b[2]) & (y >= b[1]) & (y <= b[3]);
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
