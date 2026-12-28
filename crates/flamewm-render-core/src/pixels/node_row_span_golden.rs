use super::*;

/// Old per-pixel loop, kept as the reference the row-span path must match.
fn reference_spans(
    clip: (i32, i32, u32, u32),
    node: (i32, i32, u32, u32),
    corner: u32,
) -> Vec<(i32, i32)> {
    let (x, y, w, h) = clip;
    let mut out = Vec::new();
    for row in 0..h as i32 {
        for col in 0..w as i32 {
            if inside_node_shape(x + col, y + row, node, corner) {
                out.push((x + col, y + row));
            }
        }
    }
    out
}

fn fast_spans(
    clip: (i32, i32, u32, u32),
    node: (i32, i32, u32, u32),
    corner: u32,
) -> Vec<(i32, i32)> {
    let (x, y, w, h) = clip;
    let mut out = Vec::new();
    for row in 0..h as i32 {
        if let Some((first, last)) = node_row_span(x, y + row, w, node, corner) {
            for col in first..last {
                out.push((x + col as i32, y + row));
            }
        }
    }
    out
}

#[test]
fn row_span_matches_per_pixel_shape_on_random_nodes() {
    let mut seed = 0x1234_5678_u32;
    let mut rnd = move |m: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % m
    };
    for _ in 0..4000 {
        let node = (
            rnd(200) as i32 - 60,
            rnd(200) as i32 - 60,
            1 + rnd(180),
            1 + rnd(180),
        );
        let corner = rnd(120);
        let clip = (
            rnd(120) as i32 - 20,
            rnd(120) as i32 - 20,
            1 + rnd(150),
            1 + rnd(150),
        );
        assert_eq!(
            fast_spans(clip, node, corner),
            reference_spans(clip, node, corner),
            "node {node:?} corner {corner} clip {clip:?}"
        );
    }
}

#[test]
fn row_span_matches_per_pixel_shape_at_every_boundary() {
    // Nodes whose edges, corners and clamped radii all sit on pixel boundaries, each with
    // clips that cover the node and clips that cut through it.
    let nodes: [(i32, i32, u32, u32); 6] = [
        (0, 0, 1, 1),
        (0, 0, 2, 2),
        (3, -2, 7, 5),
        (0, 0, 30, 12),
        (-5, -5, 40, 40),
        (4, 4, 9, 20),
    ];
    for node in nodes {
        let (nx, ny, nw, nh) = node;
        let clips = [
            (nx - 2, ny - 2, nw + 4, nh + 4),
            (nx, ny, nw, nh),
            (nx + 1, ny, nw.saturating_sub(1).max(1), nh),
            (nx, ny + 1, nw, nh.saturating_sub(2).max(1)),
            (nx - 1, ny - 1, 2, 2),
        ];
        for radius in [0_u32, 1, 2, 3, 4, 6, 9, 20, 100] {
            for clip in clips {
                assert_eq!(
                    fast_spans(clip, node, radius),
                    reference_spans(clip, node, radius),
                    "node {node:?} radius {radius} clip {clip:?}"
                );
            }
        }
    }
}

#[test]
fn corner_rows_are_the_exact_chords() {
    // Radius 4 on a 10x10 node: row 0 is the chord 2..8, rows 4 and 5 are full width.
    let node = (0, 0, 10, 10);
    assert_eq!(node_row_span(0, 0, 10, node, 4), Some((2, 8)));
    assert_eq!(node_row_span(0, 9, 10, node, 4), Some((2, 8)));
    assert_eq!(node_row_span(0, 4, 10, node, 4), Some((0, 10)));
    assert_eq!(node_row_span(0, 0, 1, node, 4), None);
}

#[test]
fn oversized_radius_clamps_to_half_the_short_side() {
    // A 6x4 node with radius 100 uses radius 2: its top row is a radius-2 chord.
    assert_eq!(node_row_span(0, 0, 6, (0, 0, 6, 4), 100), Some((1, 5)));
    assert_eq!(node_row_span(0, 1, 6, (0, 0, 6, 4), 100), Some((0, 6)));
}

#[test]
fn clip_window_cuts_the_chord() {
    // Columns 2..=4 of the chord 2..8 fall inside the clip, so the span is clip-local.
    assert_eq!(node_row_span(2, 0, 3, (0, 0, 10, 10), 4), Some((0, 3)));
    // A clip left of the chord holds no inside pixel on row 0.
    assert_eq!(node_row_span(0, 0, 2, (0, 0, 10, 10), 4), None);
}

#[test]
fn rows_outside_the_node_miss() {
    let node = (10, 10, 8, 6);
    assert_eq!(node_row_span(0, 9, 30, node, 0), None);
    assert_eq!(node_row_span(0, 15, 30, node, 0), Some((10, 18)));
    assert_eq!(node_row_span(0, 16, 30, node, 0), None);
}
