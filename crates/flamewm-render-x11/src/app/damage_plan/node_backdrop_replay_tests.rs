use super::*;
use flamewm_render_core::{Color, Rect};

fn glass() -> PaintCommand {
    PaintCommand::NodeBackdrop {
        rect: Rect {
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 40.0,
        },
        radius: 0.0,
        blur_percent: 20,
        opacity: 200,
        node: 7,
    }
}

fn fill(x: f32) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect {
            x,
            y: 0.0,
            width: 4.0,
            height: 4.0,
        },
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
        radius: 0.0,
    }
}

/// The glass's clipped capture rect is its region bound.
#[test]
fn glass_bounds_are_its_clipped_capture_rect() {
    assert_eq!(
        command_bounds_at(&glass(), (200, 100), 1.0),
        Some(PixelRegion {
            x: 10,
            y: 10,
            width: 100,
            height: 40,
        })
    );
}

fn fill_at(x: f32, y: f32) -> PaintCommand {
    PaintCommand::FillRect {
        rect: Rect {
            x,
            y,
            width: 4.0,
            height: 4.0,
        },
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
        radius: 0.0,
    }
}

const VIEW: (u32, u32) = (200, 100);

/// A change after the glass is replayable. A change before it is refused only when its pixels
/// reach the glass clip (10..110 x 10..50): that is what the cached blur samples.
#[test]
fn replay_refuses_only_changes_that_reach_the_glass_clip() {
    let old = vec![fill(0.0), glass(), fill(20.0)];
    let mut after = old.clone();
    after[2] = fill(40.0);
    assert!(node_backdrops_replayable(&old, &after, true, VIEW, 1.0));
    assert!(!node_backdrops_replayable(&old, &after, false, VIEW, 1.0));

    // Disjoint from the glass clip (y 0..4 is above it): the blur samples unchanged pixels.
    let mut below = old.clone();
    below[0] = fill(1.0);
    assert!(node_backdrops_replayable(&old, &below, true, VIEW, 1.0));

    // Overlapping the glass clip: the blur would sample changed pixels.
    let mut over = old.clone();
    over[0] = fill_at(12.0, 12.0);
    assert!(!node_backdrops_replayable(&old, &over, true, VIEW, 1.0));

    // A glass whose geometry changed has a new blur: never replayed.
    let mut resized = old.clone();
    if let PaintCommand::NodeBackdrop { rect, .. } = &mut resized[1] {
        rect.width = 60.0;
    }
    assert!(!node_backdrops_replayable(&old, &resized, true, VIEW, 1.0));

    let mut inserted = old.clone();
    inserted.insert(1, fill(3.0));
    assert!(!node_backdrops_replayable(&old, &inserted, true, VIEW, 1.0));
}

/// A change disjoint from the glass clip still refuses the replay when an unchanged command painted
/// over it reaches the glass: that command's pixels now differ, and the glass samples them.
#[test]
fn unchanged_command_over_changed_pixels_propagates_to_the_glass() {
    let block = |x: f32, y: f32, w: f32, h: f32| PaintCommand::FillRect {
        rect: Rect {
            x,
            y,
            width: w,
            height: h,
        },
        color: Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        },
        radius: 0.0,
    };
    // Index 0 changes at the top-left corner, far from the glass clip (10..110 x 10..50).
    // Index 1 is unchanged but spans from that corner into the glass clip, so it paints
    // changed pixels there. Index 2 is the glass.
    let old = vec![
        block(0.0, 0.0, 4.0, 4.0),
        block(2.0, 2.0, 40.0, 40.0),
        glass(),
    ];
    let mut new = old.clone();
    new[0] = block(0.0, 0.0, 4.0, 5.0);
    assert!(!node_backdrops_replayable(&old, &new, true, VIEW, 1.0));

    // Without the spanning command the same change stays disjoint and replays.
    let old = vec![block(0.0, 0.0, 4.0, 4.0), glass()];
    let mut new = old.clone();
    new[0] = block(0.0, 0.0, 4.0, 5.0);
    assert!(node_backdrops_replayable(&old, &new, true, VIEW, 1.0));
}

/// Lists without a node backdrop never need the cached blur.
#[test]
fn lists_without_glass_are_always_replayable() {
    assert!(node_backdrops_replayable(
        &[fill(0.0)],
        &[fill(1.0)],
        false,
        VIEW,
        1.0
    ));
}

/// A full paint's proof has no interaction gate: an identical list and a change clear of the
/// glass keep the blur, while a changed glass or a change over the glass clip do not.
#[test]
fn full_paint_proof_skips_capture_only_when_the_glass_sees_no_change() {
    let old = vec![fill(0.0), glass(), fill(20.0)];
    assert!(node_backdrops_proven(&old, &old, VIEW, 1.0));

    let mut below = old.clone();
    below[0] = fill(1.0);
    assert!(node_backdrops_proven(&old, &below, VIEW, 1.0));

    let mut over = old.clone();
    over[0] = fill_at(12.0, 12.0);
    assert!(!node_backdrops_proven(&old, &over, VIEW, 1.0));

    let mut resized = old.clone();
    if let PaintCommand::NodeBackdrop { rect, .. } = &mut resized[1] {
        rect.width = 60.0;
    }
    assert!(!node_backdrops_proven(&old, &resized, VIEW, 1.0));
}
