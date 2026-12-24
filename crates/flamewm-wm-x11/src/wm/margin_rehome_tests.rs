//! `windowMargin` changes re-home placed frames. Thin maximized margins stay reachable.

use super::{PlacementMode, rehome_outer};
use crate::geometry::Rect;

fn global() -> Rect {
    Rect::new(0, 0, 1920, 1080)
}

#[test]
fn maximized_frame_with_margin_zero_is_the_full_work_area() {
    let inset_by_two = Rect::new(2, 2, 1916, 1076);
    let next = rehome_outer(PlacementMode::Maximized, inset_by_two, &[], global(), 0);
    assert_eq!(next, global());
}

#[test]
fn thin_margins_keep_maximized_edges_reachable() {
    let full = global();
    let two = rehome_outer(PlacementMode::Maximized, full, &[], global(), 2);
    assert_eq!(two, full);
    let larger = rehome_outer(PlacementMode::Maximized, full, &[], global(), 3);
    assert_eq!(larger, Rect::new(3, 3, 1914, 1074));
    let zero = rehome_outer(PlacementMode::Maximized, two, &[], global(), 0);
    assert_eq!(
        zero,
        global(),
        "stale 2 px inset must not survive a 0 margin"
    );
}
