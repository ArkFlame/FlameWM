//! Window-model hot paths: lookup, scene walk, commit limit sync, pointer hit, workspace switch,
//! open/close, raise, occlusion, Alt+Tab, directional focus and show desktop.

use std::collections::HashMap;
use std::hint::black_box;

use flamewm_api::workspace::GridDirection;

use super::{Managed, Rect, WindowId, WindowModel, occlusion};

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
