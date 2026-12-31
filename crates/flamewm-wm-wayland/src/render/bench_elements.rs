//! Per-frame element list building for a fullscreen game plus a second monitor. The real walk needs
//! a `GlowRenderer`, so `current` replays its pure part: physical frame rect, output admission,
//! occluder cover test and occluder collection (`scene_elements_with`).

use std::hint::black_box;

use smithay::utils::{Physical, Rectangle};

use super::{MAX_OCCLUDERS, client_backdrop_rect, physical_rect};
use crate::model::Rect;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

const SCALE: f64 = 1.25;

type Area = Rectangle<i32, Physical>;

#[derive(Clone, Copy)]
struct Window {
    id: u64,
    frame: Rect,
    opaque: bool,
}

#[derive(Clone, Copy)]
struct Screen {
    x: i32,
    visible: Area,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Element {
    id: u64,
    rect: Area,
}

type Build = fn(&[Window], Screen, &mut Vec<Element>, &mut Vec<Area>);

fn element(window: &Window, screen: Screen) -> Element {
    let frame = window.frame;
    let local = Rect::new(frame.x - screen.x, frame.y, frame.w, frame.h);
    Element {
        id: window.id,
        rect: client_backdrop_rect(local, SCALE),
    }
}

fn covered(rect: Area, by: Area) -> bool {
    physical_rect(by).covers(physical_rect(rect))
}

fn build_current(w: &[Window], screen: Screen, out: &mut Vec<Element>, occluders: &mut Vec<Area>) {
    out.clear();
    occluders.clear();
    for window in w {
        let next = element(window, screen);
        if !next.rect.overlaps(screen.visible)
            || occluders.iter().any(|outer| covered(next.rect, *outer))
        {
            continue;
        }
        out.push(next);
        if window.opaque && occluders.len() < MAX_OCCLUDERS {
            occluders.push(next.rect);
        }
    }
}

fn build_fresh_vecs(w: &[Window], screen: Screen, out: &mut Vec<Element>, _: &mut Vec<Area>) {
    let mut list = Vec::new();
    let mut occluders = Vec::new();
    build_current(w, screen, &mut list, &mut occluders);
    *out = list;
}

fn build_newest_occluder_first(
    w: &[Window],
    screen: Screen,
    out: &mut Vec<Element>,
    occluders: &mut Vec<Area>,
) {
    out.clear();
    occluders.clear();
    for window in w {
        let next = element(window, screen);
        if !next.rect.overlaps(screen.visible)
            || occluders
                .iter()
                .rev()
                .any(|outer| covered(next.rect, *outer))
        {
            continue;
        }
        out.push(next);
        if window.opaque && occluders.len() < MAX_OCCLUDERS {
            occluders.push(next.rect);
        }
    }
}

/// Tries the occluder that hid the previous window before the rest.
fn build_last_hit_first(
    w: &[Window],
    screen: Screen,
    out: &mut Vec<Element>,
    occluders: &mut Vec<Area>,
) {
    out.clear();
    occluders.clear();
    let mut last = 0;
    for window in w {
        let next = element(window, screen);
        if !next.rect.overlaps(screen.visible) {
            continue;
        }
        if occluders
            .get(last)
            .is_some_and(|outer| covered(next.rect, *outer))
        {
            continue;
        }
        if let Some(hit) = occluders
            .iter()
            .position(|outer| covered(next.rect, *outer))
        {
            last = hit;
            continue;
        }
        out.push(next);
        if window.opaque && occluders.len() < MAX_OCCLUDERS {
            occluders.push(next.rect);
        }
    }
}

fn build_largest_first(
    w: &[Window],
    screen: Screen,
    out: &mut Vec<Element>,
    occluders: &mut Vec<Area>,
) {
    let area = |r: &Area| i64::from(r.size.w) * i64::from(r.size.h);
    out.clear();
    occluders.clear();
    for window in w {
        let next = element(window, screen);
        if !next.rect.overlaps(screen.visible)
            || occluders.iter().any(|outer| covered(next.rect, *outer))
        {
            continue;
        }
        out.push(next);
        if window.opaque && occluders.len() < MAX_OCCLUDERS {
            let size = area(&next.rect);
            let at = occluders.partition_point(|held| area(held) >= size);
            occluders.insert(at, next.rect);
        }
    }
}

fn build_stack_occluders(w: &[Window], screen: Screen, out: &mut Vec<Element>, _: &mut Vec<Area>) {
    let none = Area::new((0, 0).into(), (0, 0).into());
    let mut held = [none; MAX_OCCLUDERS];
    let mut len = 0;
    out.clear();
    for window in w {
        let next = element(window, screen);
        if !next.rect.overlaps(screen.visible)
            || held[..len].iter().any(|outer| covered(next.rect, *outer))
        {
            continue;
        }
        out.push(next);
        if window.opaque && len < MAX_OCCLUDERS {
            held[len] = next.rect;
            len += 1;
        }
    }
}

/// Edges kept ready so the cover test is four comparisons.
fn build_edge_occluders(w: &[Window], screen: Screen, out: &mut Vec<Element>, _: &mut Vec<Area>) {
    let mut edges = [[0_i64; 4]; MAX_OCCLUDERS];
    let mut len = 0;
    out.clear();
    for window in w {
        let next = element(window, screen);
        let (x, y) = (i64::from(next.rect.loc.x), i64::from(next.rect.loc.y));
        let (width, height) = (i64::from(next.rect.size.w), i64::from(next.rect.size.h));
        let (right, bottom) = (x + width, y + height);
        let filled = width > 0 && height > 0;
        if !next.rect.overlaps(screen.visible)
            || (filled
                && edges[..len]
                    .iter()
                    .any(|e| (x >= e[0]) && (y >= e[1]) && (right <= e[2]) && (bottom <= e[3])))
        {
            continue;
        }
        out.push(next);
        if window.opaque && len < MAX_OCCLUDERS {
            edges[len] = [x, y, right, bottom];
            len += 1;
        }
    }
}

/// Maps every frame first, then culls the list in place.
fn build_map_then_retain(
    w: &[Window],
    screen: Screen,
    out: &mut Vec<Element>,
    occluders: &mut Vec<Area>,
) {
    out.clear();
    occluders.clear();
    out.extend(w.iter().map(|window| element(window, screen)));
    let mut windows = w.iter();
    out.retain(|next| {
        let opaque = windows.next().is_some_and(|window| window.opaque);
        if !next.rect.overlaps(screen.visible)
            || occluders.iter().any(|outer| covered(next.rect, *outer))
        {
            return false;
        }
        if opaque && occluders.len() < MAX_OCCLUDERS {
            occluders.push(next.rect);
        }
        true
    });
}

/// Rejects frames of other outputs in logical space, one pixel of slack, before any rounding.
fn build_logical_reject(
    w: &[Window],
    screen: Screen,
    out: &mut Vec<Element>,
    occluders: &mut Vec<Area>,
) {
    let width = (f64::from(screen.visible.size.w) / SCALE).ceil() as i32;
    let near = Rect::new(screen.x - 1, i32::MIN / 2, width + 2, i32::MAX);
    out.clear();
    occluders.clear();
    for window in w {
        let frame = window.frame;
        if frame.x >= near.x + near.w || frame.x + frame.w <= near.x {
            continue;
        }
        let next = element(window, screen);
        if !next.rect.overlaps(screen.visible)
            || occluders.iter().any(|outer| covered(next.rect, *outer))
        {
            continue;
        }
        out.push(next);
        if window.opaque && occluders.len() < MAX_OCCLUDERS {
            occluders.push(next.rect);
        }
    }
}

/// Keeps the previous list while the window stack and output are unchanged.
fn build_reuse_unchanged(
    w: &[Window],
    screen: Screen,
    out: &mut Vec<Element>,
    occluders: &mut Vec<Area>,
) {
    type Key = Vec<(u64, i32, i32, i32, i32, bool)>;
    type Last = std::collections::HashMap<i32, (Key, Vec<Element>)>;
    thread_local! {
        static LAST: std::cell::RefCell<Last> = std::cell::RefCell::default();
    }
    let key = |v: &Window| (v.id, v.frame.x, v.frame.y, v.frame.w, v.frame.h, v.opaque);
    LAST.with_borrow_mut(|last| {
        let (held, list) = last.entry(screen.x).or_default();
        if held.len() != w.len() || !held.iter().zip(w).all(|(a, b)| *a == key(b)) {
            build_current(w, screen, list, occluders);
            held.clear();
            held.extend(w.iter().map(key));
        }
        out.clone_from(list);
    });
}

/// A fullscreen game over `below` covered windows, and `below` windows on the second monitor.
fn stack(below: i32) -> Vec<Window> {
    let game = Window {
        id: 1,
        frame: Rect::new(0, 0, 2048, 1152),
        opaque: true,
    };
    let windows = (0..below * 2).map(|n| {
        let second = if n % 2 == 0 { 2048 } else { 0 };
        Window {
            id: n as u64 + 2,
            frame: Rect::new(
                second + (n * 137) % 900,
                30 + (n * 89) % 400,
                300 + n % 5 * 60,
                220 + n % 3 * 70,
            ),
            opaque: n % 3 != 0,
        }
    });
    std::iter::once(game).chain(windows).collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_element_list() {
    let screens = [
        Screen {
            x: 0,
            visible: Rectangle::new((0, 0).into(), (2560, 1440).into()),
        },
        Screen {
            x: 2048,
            visible: Rectangle::new((0, 0).into(), (1920, 1080).into()),
        },
    ];
    let variants: [(&str, Build); 10] = [
        ("current", build_current),
        ("fresh_vecs", build_fresh_vecs),
        ("newest_occluder_first", build_newest_occluder_first),
        ("last_hit_first", build_last_hit_first),
        ("largest_occluder_first", build_largest_first),
        ("stack_array_occluders", build_stack_occluders),
        ("edge_occluders", build_edge_occluders),
        ("map_then_retain", build_map_then_retain),
        ("logical_reject", build_logical_reject),
        ("reuse_unchanged", build_reuse_unchanged),
    ];
    let mut out = Vec::new();
    let mut occluders = Vec::new();
    for below in [3, 20, 100] {
        let windows = stack(below);
        let expected = screens.map(|screen| {
            build_current(&windows, screen, &mut out, &mut occluders);
            out.clone()
        });
        for (name, build) in variants {
            for (screen, want) in screens.into_iter().zip(&expected) {
                build(&windows, screen, &mut out, &mut occluders);
                assert_eq!(&out, want, "{name} {below}");
            }
            harness::bench("element_list", name, windows.len(), || {
                for screen in screens {
                    build(black_box(&windows), screen, &mut out, &mut occluders);
                    black_box(&out);
                }
            });
        }
        harness::bench("element_list", "threads_per_output", windows.len(), || {
            std::thread::scope(|scope| {
                for screen in screens {
                    let windows = &windows;
                    scope.spawn(move || {
                        let (mut out, mut occluders) = (Vec::new(), Vec::new());
                        build_current(black_box(windows), screen, &mut out, &mut occluders);
                        black_box(&out);
                    });
                }
            });
        });
    }
}
