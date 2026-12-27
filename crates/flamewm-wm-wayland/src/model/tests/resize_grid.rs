//! An interactive resize lands on the X11 client's `WM_NORMAL_HINTS` grid, anchored on the fixed edge.
use super::*;

/// The qmmp playlist grid: a 275 x 116 minimum with 25 x 29 steps.
const PLAYLIST: ResizeGrid = ResizeGrid {
    base: (275, 116),
    inc: (25, 29),
    scale: 1.0,
};
const RIGHT_BOTTOM: ResizeEdge = ResizeEdge {
    left: false,
    right: true,
    top: false,
    bottom: true,
};
const LEFT: ResizeEdge = ResizeEdge {
    left: true,
    right: false,
    top: false,
    bottom: false,
};

#[test]
fn far_edges_floor_each_axis_to_whole_steps() {
    let start = Rect::new(0, 0, 275, 116);
    // 65 px past the base is two 25 px steps; 34 px past it is one 29 px step.
    let dragged = Rect::new(0, 0, 340, 150);
    assert_eq!(
        RIGHT_BOTTOM.snapped_to_grid(start, dragged, PLAYLIST),
        Rect::new(0, 0, 325, 145)
    );
}

#[test]
fn a_size_on_the_grid_is_kept() {
    let start = Rect::new(0, 0, 275, 116);
    let on_grid = Rect::new(0, 0, 375, 145);
    assert_eq!(
        RIGHT_BOTTOM.snapped_to_grid(start, on_grid, PLAYLIST),
        on_grid
    );
}

#[test]
fn a_size_below_the_base_snaps_to_the_base() {
    let start = Rect::new(0, 0, 275, 116);
    let small = Rect::new(0, 0, 200, 100);
    assert_eq!(
        RIGHT_BOTTOM.snapped_to_grid(start, small, PLAYLIST),
        Rect::new(0, 0, 275, 116)
    );
}

#[test]
fn a_left_edge_keeps_the_right_edge_fixed() {
    // Start: right edge at x 425. Dragging the left edge 10 px left gives 335 wide; the grid floors
    // it to 325, so the origin moves to 100 and the right edge stays at 425.
    let start = Rect::new(100, 50, 325, 145);
    let dragged = Rect::new(90, 50, 335, 145);
    assert_eq!(
        LEFT.snapped_to_grid(start, dragged, PLAYLIST),
        Rect::new(100, 50, 325, 145)
    );
}

#[test]
fn an_increment_of_one_is_no_grid() {
    let free = ResizeGrid {
        base: (0, 0),
        inc: (1, 1),
        scale: 1.0,
    };
    let start = Rect::new(0, 0, 300, 200);
    let dragged = Rect::new(0, 0, 333, 217);
    assert_eq!(RIGHT_BOTTOM.snapped_to_grid(start, dragged, free), dragged);
}

#[test]
fn the_grid_is_applied_in_client_pixels_at_a_scale() {
    // At scale 2 the client's grid is 50 x 58 device pixels over a 550 x 232 base, which is the
    // playlist grid in logical units. 1220 device px floors to 1200, that is 600 logical.
    let hidpi = ResizeGrid {
        base: (550, 232),
        inc: (50, 58),
        scale: 2.0,
    };
    let start = Rect::new(0, 0, 550, 232);
    let dragged = Rect::new(0, 0, 610, 300);
    // Height: 600 device px is 232 + 6 * 58 = 580, which is 290 logical.
    assert_eq!(
        RIGHT_BOTTOM.snapped_to_grid(start, dragged, hidpi),
        Rect::new(0, 0, 600, 290)
    );
}
