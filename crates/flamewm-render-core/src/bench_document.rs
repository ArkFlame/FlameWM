//! Benchmarks for hit testing, id lookup, damage, paint-command lowering, window shadows and image
//!
#![allow(
    clippy::type_complexity,
    clippy::iter_cloned_collect,
    clippy::redundant_slicing,
    clippy::manual_clear
)] // bench scaffolding
//! scaling. Run with `scripts/bench-areas`.

use crate::*;
use std::collections::HashMap;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

fn node(
    id: String,
    action: &'static str,
    parent: Option<u32>,
    first_child: Option<u32>,
    next_sibling: Option<u32>,
    style: Style,
) -> CompiledNode {
    CompiledNode {
        kind: NodeKind::Element,
        parent,
        first_child,
        next_sibling,
        id: id.into(),
        action: action.into(),
        text: "".into(),
        image: None,
        style: style.into(),
        hover_style: None,
        active_style: None,
        focus_style: None,
    }
}

/// A scrolling list: a root, one clipping list and `rows` actionable rows of 24 px.
fn list(rows: u32) -> RuntimeDocument {
    let root = node("root".into(), "", None, Some(1), None, Style::default());
    let container = node(
        "list".into(),
        "",
        Some(0),
        Some(2),
        None,
        Style {
            overflow_y: Overflow::Auto,
            height: Length::Px(600.0),
            ..Style::default()
        },
    );
    let row = Style {
        height: Length::Px(24.0),
        background: ColorValue::Literal(Color::rgb(30, 30, 34)),
        border_radius: 6.0,
        ..Style::default()
    };
    let mut nodes = vec![root, container];
    nodes.extend((0..rows).map(|i| {
        let next = (i + 1 < rows).then_some(i + 3);
        node(format!("row{i}"), "open", Some(1), None, next, row.clone())
    }));
    RuntimeDocument::new(CompiledDocument {
        source_fingerprint: 0,
        root: 0,
        variables: Vec::new(),
        assets: Vec::new(),
        nodes,
    })
    .expect("fixture validates")
}

/// The hit test as it was when each ancestor's full style was built for its overflow.
fn hit_with_built_styles(
    layout: &LayoutResult,
    document: &RuntimeDocument,
    x: f32,
    y: f32,
) -> Option<u32> {
    let nodes = &document.document.nodes;
    layout.z_order.iter().copied().rev().find(|&index| {
        let node = &nodes[index as usize];
        if node.action.is_empty()
            || !layout.boxes[index as usize].rect.contains(x, y)
            || !document.is_effectively_visible(index)
        {
            return false;
        }
        let mut current = index;
        while let Some(parent) = nodes[current as usize].parent {
            let style = document.runtime_style_cow(parent, InteractionState::default());
            let rect = layout.boxes[parent as usize].rect;
            if scroll_clip(&style, rect).is_some() && !rect.contains(x, y) {
                return false;
            }
            current = parent;
        }
        true
    })
}

#[test]
#[ignore = "benchmark"]
fn bench_hit_test() {
    for rows in [20_u32, 200, 4000] {
        let mut document = list(rows);
        for (suffix, text_scale) in [("", 1.0), ("_scaled_text", 1.25)] {
            document.set_ui_text_scale(text_scale).expect("valid scale");
            let layout = document.cached_layout((400.0, 600.0)).clone();
            let area = format!("hit_test{suffix}");
            // The first row is last in the reverse walk: the slowest hit.
            let (x, y) = (50.0, 10.0);
            harness::bench(&area, "current", rows as usize, || {
                black_box(layout.hit_test_action(&document, black_box(x), y));
            });
            harness::bench(&area, "built_ancestor_styles", rows as usize, || {
                black_box(hit_with_built_styles(&layout, &document, black_box(x), y));
            });
            harness::bench(&area, "boxes_only", rows as usize, || {
                black_box(
                    layout
                        .boxes
                        .iter()
                        .rposition(|entry| entry.rect.contains(black_box(x), y)),
                );
            });
            let mut buckets = vec![Vec::new(); 600 / 32 + 1];
            for (index, entry) in layout.boxes.iter().enumerate() {
                let first = (entry.rect.y.max(0.0) as usize) / 32;
                let last = ((entry.rect.y + entry.rect.height).max(0.0) as usize) / 32;
                for bucket in buckets.iter_mut().take(last + 1).skip(first) {
                    bucket.push(index);
                }
            }
            harness::bench(&area, "row_buckets_prebuilt", rows as usize, || {
                let bucket = &buckets[black_box(y) as usize / 32];
                black_box(
                    bucket
                        .iter()
                        .rev()
                        .find(|&&index| layout.boxes[index].rect.contains(x, y)),
                );
            });
        }
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_node_lookup() {
    for rows in [20_u32, 500, 6000] {
        let document = list(rows);
        let ids: Vec<String> = (0..64).map(|i| format!("row{}", i * 7 % rows)).collect();
        let nodes = &document.document.nodes;
        let map: HashMap<&str, u32> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (&*n.id, i as u32))
            .collect();
        let fast: crate::hash::FastMap<&str, u32> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (&*n.id, i as u32))
            .collect();
        harness::bench(
            "node_lookup",
            "current_binary_search",
            rows as usize,
            || {
                for id in &ids {
                    black_box(document.node_by_id(black_box(id)));
                }
            },
        );
        harness::bench("node_lookup", "std_hashmap", rows as usize, || {
            for id in &ids {
                black_box(map.get(black_box(id.as_str())));
            }
        });
        harness::bench("node_lookup", "fx_hashmap", rows as usize, || {
            for id in &ids {
                black_box(fast.get(black_box(id.as_str())));
            }
        });
        harness::bench("node_lookup", "linear", rows as usize, || {
            for id in &ids {
                black_box(nodes.iter().position(|n| n.id == black_box(id.as_str())));
            }
        });
        let mut pairs: Vec<(&str, u32)> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (&*n.id, i as u32))
            .collect();
        pairs.sort_unstable();
        let tree: std::collections::BTreeMap<&str, u32> = pairs.iter().copied().collect();
        let mut by_len: Vec<Vec<(&str, u32)>> = Vec::new();
        for &(id, index) in &pairs {
            if by_len.len() <= id.len() {
                by_len.resize(id.len() + 1, Vec::new());
            }
            by_len[id.len()].push((id, index));
        }
        let searched = |id: &str| {
            pairs
                .binary_search_by(|pair| pair.0.cmp(id))
                .ok()
                .map(|at| pairs[at].1)
        };
        let partitioned = |id: &str| {
            pairs
                .get(pairs.partition_point(|pair| pair.0 < id))
                .filter(|pair| pair.0 == id)
                .map(|pair| pair.1)
        };
        let in_tree = |id: &str| tree.get(id).copied();
        let bucketed = |id: &str| {
            by_len.get(id.len()).and_then(|bucket| {
                bucket
                    .binary_search_by(|pair| pair.0.cmp(id))
                    .ok()
                    .map(|at| bucket[at].1)
            })
        };
        // Fixture ids are `row{n}` at node index `n + 2`.
        let suffix = |id: &str| {
            id.strip_prefix("row")
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| n + 2)
        };
        let reverse = |id: &str| nodes.iter().rposition(|n| &*n.id == id).map(|at| at as u32);
        let variants: [(&str, &dyn Fn(&str) -> Option<u32>); 6] = [
            ("sorted_pairs_search", &searched),
            ("sorted_pairs_partition", &partitioned),
            ("btree_map", &in_tree),
            ("length_buckets", &bucketed),
            ("parse_suffix", &suffix),
            ("linear_reverse", &reverse),
        ];
        for (name, variant) in variants {
            for id in &ids {
                assert_eq!(variant(id), document.node_by_id(id), "{name} {id}");
            }
            harness::bench("node_lookup", name, rows as usize, || {
                for id in &ids {
                    black_box(variant(black_box(id.as_str())));
                }
            });
        }
    }
}

fn visibility_variants(document: &RuntimeDocument, scale: usize) {
    let nodes = &document.document.nodes;
    let count = nodes.len() as u32;
    let parent = |index: u32| nodes[index as usize].parent;
    let own = |index: u32| document.is_visible(index);
    let expected: Vec<bool> = (0..count)
        .map(|index| document.is_effectively_visible(index))
        .collect();
    let recursive = || -> Vec<bool> {
        fn walk(document: &RuntimeDocument, index: u32) -> bool {
            document.is_visible(index)
                && document.document.nodes[index as usize]
                    .parent
                    .is_none_or(|up| walk(document, up))
        }
        (0..count).map(|index| walk(document, index)).collect()
    };
    let successors = || -> Vec<bool> {
        (0..count)
            .map(|index| std::iter::successors(Some(index), |&at| parent(at)).all(own))
            .collect()
    };
    // Parents precede their children in this fixture.
    let parent_order = || -> Vec<bool> {
        let mut seen: Vec<bool> = Vec::with_capacity(count as usize);
        for index in 0..count {
            let above = parent(index).is_none_or(|up| seen[up as usize]);
            seen.push(above && own(index));
        }
        seen
    };
    let bitset = || -> Vec<bool> {
        let mut bits = vec![0_u64; count.div_ceil(64) as usize];
        for index in 0..count {
            let above = parent(index).is_none_or(|up| bits[up as usize / 64] >> (up % 64) & 1 == 1);
            if above && own(index) {
                bits[index as usize / 64] |= 1 << (index % 64);
            }
        }
        (0..count)
            .map(|index| bits[index as usize / 64] >> (index % 64) & 1 == 1)
            .collect()
    };
    let vec_memo = || -> Vec<bool> {
        let mut memo: Vec<Option<bool>> = vec![None; count as usize];
        let mut path = Vec::new();
        (0..count)
            .map(|index| {
                let mut at = index;
                let value = loop {
                    if let Some(known) = memo[at as usize] {
                        break known;
                    }
                    if !own(at) {
                        break false;
                    }
                    path.push(at);
                    match parent(at) {
                        Some(up) => at = up,
                        None => break true,
                    }
                };
                memo[at as usize] = Some(value);
                for passed in path.drain(..) {
                    memo[passed as usize] = Some(value);
                }
                value
            })
            .collect()
    };
    let tree_dfs = || -> Vec<bool> {
        let mut out = vec![false; count as usize];
        let mut stack = vec![(0_u32, true)];
        while let Some((index, above)) = stack.pop() {
            let node = &nodes[index as usize];
            let value = above && own(index);
            out[index as usize] = value;
            if let Some(next) = node.next_sibling {
                stack.push((next, above));
            }
            if let Some(child) = node.first_child {
                stack.push((child, value));
            }
        }
        out
    };
    let hidden_list = || -> Vec<bool> {
        let hidden: Vec<u32> = (0..count).filter(|&index| !own(index)).collect();
        (0..count)
            .map(|index| {
                !std::iter::successors(Some(index), |&at| parent(at))
                    .any(|at| hidden.binary_search(&at).is_ok())
            })
            .collect()
    };
    let btree_memo = || -> Vec<bool> {
        let mut memo = std::collections::BTreeMap::new();
        (0..count)
            .map(|index| {
                let above = parent(index).is_none_or(|up| memo.get(&up) == Some(&true));
                let value = above && own(index);
                memo.insert(index, value);
                value
            })
            .collect()
    };
    let variants: [(&str, &dyn Fn() -> Vec<bool>); 8] = [
        ("recursive", &recursive),
        ("successors", &successors),
        ("parent_order_table", &parent_order),
        ("parent_order_bitset", &bitset),
        ("vec_memo", &vec_memo),
        ("tree_dfs", &tree_dfs),
        ("hidden_list", &hidden_list),
        ("btree_memo", &btree_memo),
    ];
    for (name, variant) in variants {
        assert_eq!(variant(), expected, "{name}");
        harness::bench("visibility", name, scale, || {
            black_box(variant());
        });
    }
}

/// Ways of handing the retained command list to a frame.
fn retained_variants(built: &[PaintCommand], scale: usize) {
    macro_rules! retained {
        ($name:literal, $make:expr) => {{
            let make = $make;
            assert!(make()[..] == built[..], $name);
            harness::bench("paint_commands", $name, scale, || {
                black_box(make());
            });
        }};
    }
    retained!("iter_cloned_collect", || built
        .iter()
        .cloned()
        .collect::<Vec<_>>());
    retained!("push_preallocated", || {
        let mut out = Vec::with_capacity(built.len());
        for command in built {
            out.push(command.clone());
        }
        out
    });
    retained!("concat_chunks", || built
        .chunks(64)
        .collect::<Vec<_>>()
        .concat());
    let shared: std::sync::Arc<[PaintCommand]> = built.into();
    retained!("arc_share", || std::sync::Arc::clone(&shared));
    let counted = std::rc::Rc::new(built.to_vec());
    retained!("rc_share", || std::rc::Rc::clone(&counted));
    retained!("cow_borrow", || std::borrow::Cow::Borrowed(&built[..]));
    let mut extended = Vec::new();
    harness::bench("paint_commands", "extend_reused", scale, || {
        extended.clear();
        extended.extend_from_slice(built);
        black_box(&extended);
    });
    assert!(extended == built, "extend_reused");
    let mut refilled = built.to_vec();
    harness::bench("paint_commands", "clone_from_in_place", scale, || {
        for (to, from) in refilled.iter_mut().zip(built) {
            to.clone_from(from);
        }
        black_box(&refilled);
    });
    assert!(refilled == built, "clone_from_in_place");
}

type Snap = fn(&[PaintCommand], &mut Vec<PaintCommand>);

fn snap_one(command: &mut PaintCommand) {
    lower::snap_commands_in_place(std::slice::from_mut(command), 1.25);
}

fn snap_variants(built: &[PaintCommand], snapped: &[PaintCommand], scale: usize) {
    let variants: [(&str, Snap); 8] = [
        ("reused_clone_from", |from, out| {
            out.truncate(0);
            out.extend_from_slice(from);
            lower::snap_commands_in_place(out, 1.25);
        }),
        ("map_collect", |from, out| {
            *out = from
                .iter()
                .cloned()
                .map(|mut command| {
                    snap_one(&mut command);
                    command
                })
                .collect();
        }),
        ("push_each", |from, out| {
            out.clear();
            for command in from {
                let mut command = command.clone();
                snap_one(&mut command);
                out.push(command);
            }
        }),
        ("copy_all_then_each", |from, out| {
            *out = from.to_vec();
            out.iter_mut().for_each(snap_one);
        }),
        ("chunked_copy_snap", |from, out| {
            out.clear();
            for chunk in from.chunks(32) {
                let start = out.len();
                out.extend_from_slice(chunk);
                lower::snap_commands_in_place(&mut out[start..], 1.25);
            }
        }),
        ("reverse_order", |from, out| {
            *out = from.to_vec();
            out.iter_mut().rev().for_each(snap_one);
        }),
        ("boxed_slice", |from, out| {
            let mut boxed: Box<[PaintCommand]> = from.into();
            lower::snap_commands_in_place(&mut boxed, 1.25);
            *out = boxed.into_vec();
        }),
        ("vec_deque", |from, out| {
            let mut queue: std::collections::VecDeque<PaintCommand> =
                from.iter().cloned().collect();
            lower::snap_commands_in_place(queue.make_contiguous(), 1.25);
            *out = queue.into();
        }),
    ];
    for (name, snap) in variants {
        let mut out = Vec::new();
        snap(built, &mut out);
        assert!(out == snapped, "{name}");
        harness::bench("paint_lower", name, scale, || {
            snap(black_box(built), &mut out);
            black_box(&out);
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_paint_commands() {
    for rows in [20_u32, 200, 4000] {
        let mut document = list(rows);
        let layout = document.cached_layout((400.0, 600.0)).clone();
        let scale = rows as usize;
        harness::bench("paint_commands", "current_build", scale, || {
            black_box(build_paint_commands(
                &document,
                &layout,
                InteractionState::default(),
            ));
        });
        let built = build_paint_commands(&document, &layout, InteractionState::default());
        harness::bench("paint_commands", "clone_retained", scale, || {
            black_box(built.clone());
        });
        let snapped = lower::snap_commands(&built, 1.25);
        harness::bench("paint_lower", "snap_copy", scale, || {
            black_box(lower::snap_commands(black_box(&built), 1.25));
        });
        harness::bench("paint_lower", "current_lower", scale, || {
            black_box(
                lower::lower_commands(black_box(&snapped), 1.25, &[], (500, 750), None).is_ok(),
            );
        });
        document.set_visible("row0", false).expect("row exists");
        harness::bench("visibility", "current_walk_each", scale, || {
            for index in 0..rows + 2 {
                black_box(document.is_effectively_visible(index));
            }
        });
        harness::bench("visibility", "memo", scale, || {
            let mut memo = crate::hash::FastMap::default();
            for index in 0..rows + 2 {
                black_box(document.is_effectively_visible_memo(index, &mut memo));
            }
        });
        visibility_variants(&document, scale);
        retained_variants(&built, scale);
        snap_variants(&built, &snapped, scale);
    }
}

/// Small rects scattered over a 1080p output, as independently blinking widgets would damage it.
fn scattered(count: usize) -> Vec<Rect> {
    (0..count)
        .map(|i| Rect::new((i * 397 % 1880) as f32, (i * 211 % 1050) as f32, 24.0, 16.0))
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_damage() {
    for count in [4_usize, 64, 1000] {
        let rects = scattered(count);
        harness::bench("damage", "current_merge_fold", count, || {
            black_box(
                black_box(&rects)
                    .iter()
                    .fold(SurfaceDamage::None, |sum, &rect| {
                        sum.merge(SurfaceDamage::Region(rect))
                    }),
            );
        });
        harness::bench("damage", "single_bounding_box", count, || {
            black_box(black_box(&rects).iter().fold(rects[0], |a, b| {
                let (x, y) = (a.x.min(b.x), a.y.min(b.y));
                Rect::new(
                    x,
                    y,
                    (a.x + a.width).max(b.x + b.width) - x,
                    (a.y + a.height).max(b.y + b.height) - y,
                )
            }));
        });
        harness::bench("damage", "coalesce_bands", count, || {
            black_box(coalesce_bands(black_box(&rects)));
        });
        harness::bench("damage", "cost_estimate", count, || {
            let metrics = DamageCostMetrics::measure(black_box(&rects), 1920 * 1080);
            black_box(estimate_damage_cost(metrics, 1000));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_window_shadow() {
    use window_shadow::{nine_slice, outside_alpha, rounded_distance};
    let spread = 14_u32;
    for (width, height) in [(200_u32, 150_u32), (800, 600), (1920, 1040)] {
        let (w, h) = (width + 2 * spread, height + 2 * spread);
        let frame = (spread as f32, spread as f32, width as f32, height as f32);
        let shade = |x: u32, y: u32| {
            let d = rounded_distance(x as f32 + 0.5, y as f32 + 0.5, frame, 12.0);
            (outside_alpha(d, spread) * 255.0) as u8
        };
        let scale = (width * height) as usize;
        let mut mask = vec![0u8; (w * h) as usize];
        harness::bench("window_shadow", "full_box_per_pixel", scale, || {
            for y in 0..h {
                for x in 0..w {
                    mask[(y * w + x) as usize] = shade(black_box(x), y);
                }
            }
        });
        harness::bench("window_shadow", "nine_slice_skip_centre", scale, || {
            for (slot, (x0, y0, sw, sh)) in nine_slice(width, height, 12, spread)
                .into_iter()
                .enumerate()
            {
                if slot == 4 {
                    continue;
                }
                for y in y0..y0 + sh {
                    for x in x0..x0 + sw {
                        mask[(y * w + x) as usize] = shade(black_box(x), y);
                    }
                }
            }
        });
        let corner = 12 + spread;
        harness::bench("window_shadow", "one_corner_tile", scale, || {
            for y in 0..corner {
                for x in 0..corner {
                    mask[(y * w + x) as usize] = shade(black_box(x), y);
                }
            }
        });
        black_box(&mask);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_image_scale() {
    use flamewm_image_core::RgbaImage;
    use flamewm_image_core::scale::{ScaleFilter, scale_rgba};
    for (side, target) in [(64_u32, 32_u32), (256, 48), (1920, 960), (960, 1920)] {
        let source = RgbaImage {
            width: side,
            height: side,
            pixels: (0..side as usize * side as usize * 4)
                .map(|i| (i % 251) as u8)
                .collect(),
        };
        let area = format!("image_scale_{side}_to_{target}");
        let scale = target as usize * target as usize;
        for (name, filter) in [
            ("nearest", ScaleFilter::Nearest),
            ("bilinear", ScaleFilter::Bilinear),
            ("area", ScaleFilter::Area),
        ] {
            harness::bench(&area, name, scale, || {
                black_box(scale_rgba(black_box(&source), target, target, filter));
            });
        }
        let columns: Vec<usize> = (0..target)
            .map(|x| (x * side / target) as usize * 4)
            .collect();
        let mut out = vec![0u8; scale * 4];
        harness::bench(&area, "nearest_column_table", scale, || {
            for (y, row) in out.chunks_exact_mut(target as usize * 4).enumerate() {
                let start = (y as u32 * side / target) as usize * side as usize * 4;
                let src = &source.pixels[start..start + side as usize * 4];
                for (pixel, &at) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
                    pixel.copy_from_slice(&src[at..at + 4]);
                }
            }
        });
        black_box(&out);
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_window_shadow_variants() {
    use window_shadow::{nine_slice, outside_alpha, rounded_distance};

    #[derive(Clone, Copy)]
    struct Shadow {
        w: u32,
        h: u32,
        spread: u32,
        frame: (f32, f32, f32, f32),
    }
    type Draw = fn(Shadow, &mut [u8]);

    fn shade(s: Shadow, x: u32, y: u32) -> u8 {
        let d = rounded_distance(x as f32 + 0.5, y as f32 + 0.5, s.frame, 12.0);
        (outside_alpha(d, s.spread) * 255.0) as u8
    }
    fn area(s: Shadow, mask: &mut [u8], (x0, y0, sw, sh): (u32, u32, u32, u32)) {
        for y in y0..y0 + sh {
            for x in x0..x0 + sw {
                mask[(y * s.w + x) as usize] = shade(s, x, y);
            }
        }
    }
    fn current(s: Shadow, mask: &mut [u8]) {
        area(s, mask, (0, 0, s.w, s.h));
    }
    fn row_chunks(s: Shadow, mask: &mut [u8]) {
        for (y, row) in mask.chunks_exact_mut(s.w as usize).enumerate() {
            for (x, out) in row.iter_mut().enumerate() {
                *out = shade(s, x as u32, y as u32);
            }
        }
    }
    fn mirror_x(s: Shadow, mask: &mut [u8]) {
        for (y, row) in mask.chunks_exact_mut(s.w as usize).enumerate() {
            for x in 0..s.w.div_ceil(2) {
                let value = shade(s, x, y as u32);
                row[x as usize] = value;
                row[(s.w - 1 - x) as usize] = value;
            }
        }
    }
    fn mirror_y(s: Shadow, mask: &mut [u8]) {
        let w = s.w as usize;
        for y in 0..s.h.div_ceil(2) {
            area(s, mask, (0, y, s.w, 1));
            let from = y as usize * w;
            mask.copy_within(from..from + w, (s.h - 1 - y) as usize * w);
        }
    }
    fn mirror_quadrant(s: Shadow, mask: &mut [u8]) {
        let w = s.w as usize;
        for y in 0..s.h.div_ceil(2) {
            let from = y as usize * w;
            for x in 0..s.w.div_ceil(2) {
                let value = shade(s, x, y);
                mask[from + x as usize] = value;
                mask[from + (s.w - 1 - x) as usize] = value;
            }
            mask.copy_within(from..from + w, (s.h - 1 - y) as usize * w);
        }
    }
    fn skip_interior(s: Shadow, mask: &mut [u8]) {
        let inset = s.spread + 12;
        for y in 0..s.h {
            if y >= inset && y + inset < s.h {
                area(s, mask, (0, y, inset, 1));
                area(s, mask, (s.w - inset, y, inset, 1));
            } else {
                area(s, mask, (0, y, s.w, 1));
            }
        }
    }
    fn nine(s: Shadow, mask: &mut [u8]) {
        for slice in nine_slice(s.w - 2 * s.spread, s.h - 2 * s.spread, 12, s.spread) {
            area(s, mask, slice);
        }
    }
    fn replicate_edges(s: Shadow, mask: &mut [u8]) {
        let corner = s.spread + 12;
        let w = s.w as usize;
        for y in 0..s.h {
            let from = y as usize * w;
            if y >= corner && y + corner < s.h {
                if y == corner {
                    area(s, mask, (0, y, s.w, 1));
                } else {
                    let first = corner as usize * w;
                    mask.copy_within(first..first + w, from);
                }
            } else {
                area(s, mask, (0, y, corner, 1));
                area(s, mask, (s.w - corner, y, corner, 1));
                let value = shade(s, corner, y);
                mask[from + corner as usize..from + w - corner as usize].fill(value);
            }
        }
    }
    fn threads4(s: Shadow, mask: &mut [u8]) {
        let rows = s.h.div_ceil(4);
        std::thread::scope(|scope| {
            for (index, part) in mask.chunks_mut((rows * s.w) as usize).enumerate() {
                scope.spawn(move || {
                    for (offset, row) in part.chunks_exact_mut(s.w as usize).enumerate() {
                        let y = index as u32 * rows + offset as u32;
                        for (x, out) in row.iter_mut().enumerate() {
                            *out = shade(s, x as u32, y);
                        }
                    }
                });
            }
        });
    }
    fn column_major(s: Shadow, mask: &mut [u8]) {
        for x in 0..s.w {
            for y in 0..s.h {
                mask[(y * s.w + x) as usize] = shade(s, x, y);
            }
        }
    }

    let variants: [(&str, Draw); 10] = [
        ("current", current),
        ("row_chunks", row_chunks),
        ("mirror_x", mirror_x),
        ("mirror_y", mirror_y),
        ("mirror_quadrant", mirror_quadrant),
        ("skip_interior", skip_interior),
        ("nine_slices_all", nine),
        ("replicate_edges", replicate_edges),
        ("threads4_split", threads4),
        ("column_major", column_major),
    ];
    let spread = 14_u32;
    for (width, height) in [(200_u32, 150_u32), (800, 600), (1920, 1040)] {
        let shadow = Shadow {
            w: width + 2 * spread,
            h: height + 2 * spread,
            spread,
            frame: (spread as f32, spread as f32, width as f32, height as f32),
        };
        let len = (shadow.w * shadow.h) as usize;
        let scale = (width * height) as usize;
        let mut expected = vec![0u8; len];
        current(shadow, &mut expected);
        for (name, draw) in variants {
            let mut mask = vec![0u8; len];
            draw(shadow, &mut mask);
            assert!(mask == expected, "{name} {width}x{height}");
            harness::bench("window_shadow", name, scale, || {
                draw(black_box(shadow), &mut mask);
                black_box(&mut mask);
            });
        }
    }
}
