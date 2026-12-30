//! Benchmarks for hit testing, id lookup, damage, paint-command lowering, window shadows and image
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
