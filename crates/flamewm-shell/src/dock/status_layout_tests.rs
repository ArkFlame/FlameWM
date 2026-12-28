use super::*;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

#[test]
fn status_strip_extends_the_bar_after_the_slots() {
    let app_only = dock_frame(&[true], None, None, 32.0, Edge::Bottom);
    let with_status = dock_frame_with_status(&[true], None, None, 32.0, Edge::Bottom, 100.0);
    assert_eq!(app_only.status, None);
    assert_eq!(with_status.status, Some(rect(44.0, 0.0, 100.0, 50.0)));
    assert_eq!(with_status.width, app_only.width + 100.0);
    assert_eq!(with_status.height, app_only.height);
    assert_eq!(with_status.bar.w, with_status.width);
}

#[test]
fn a_vertical_status_strip_grows_the_bar_downward() {
    let frame = dock_frame_with_status(&[true], None, None, 32.0, Edge::Left, 100.0);
    assert_eq!(frame.width, 50.0);
    assert_eq!(frame.height, 150.0);
    assert_eq!(frame.status, Some(rect(0.0, 44.0, 50.0, 100.0)));
}

#[test]
fn a_zero_width_strip_keeps_the_app_only_frame() {
    let plain = dock_frame(&[true, false], Some(0), None, 32.0, Edge::Right);
    let zero = dock_frame_with_status(&[true, false], Some(0), None, 32.0, Edge::Right, 0.0);
    assert_eq!(plain, zero);
    assert_eq!(zero.status, None);
}

#[test]
fn status_items_stack_in_writing_order_without_gaps() {
    let status = rect(10.0, 2.0, 100.0, 40.0);
    let rects = status_item_rects(status, [30.0, 0.0, 30.0, 0.0, 40.0], false);
    assert_eq!(rects[0], Some(rect(10.0, 2.0, 30.0, 40.0)));
    assert_eq!(rects[1], None);
    assert_eq!(rects[2], Some(rect(40.0, 2.0, 30.0, 40.0)));
    assert_eq!(rects[3], None);
    assert_eq!(rects[4], Some(rect(70.0, 2.0, 40.0, 40.0)));
}

#[test]
fn a_vertical_status_strip_stacks_items_down_the_bar() {
    let status = rect(0.0, 10.0, 40.0, 100.0);
    let rects = status_item_rects(status, [30.0, 0.0, 30.0, 0.0, 40.0], true);
    assert_eq!(rects[0], Some(rect(0.0, 10.0, 40.0, 30.0)));
    assert_eq!(rects[1], None);
    assert_eq!(rects[2], Some(rect(0.0, 40.0, 40.0, 30.0)));
    assert_eq!(rects[3], None);
    assert_eq!(rects[4], Some(rect(0.0, 70.0, 40.0, 40.0)));
}

#[test]
fn snapped_icon_edge_matches_the_device_snapped_rect_at_fractional_scales() {
    let icon = rect(12.0, 12.0, 32.0, 32.0);
    assert_eq!(snapped_icon_edge(icon, 1.0), 32);
    assert_eq!(snapped_icon_edge(icon, 1.05), 33);
    assert_eq!(snapped_icon_edge(icon, 1.25), 40);
    // The origin's fractional part decides the rounded edge; both axes share
    // the larger snapped extent so a square raster is never upscaled.
    let offset = rect(12.4, 12.0, 32.0, 32.0);
    assert_eq!(snapped_icon_edge(offset, 1.05), 34);
    let tiny = rect(0.0, 0.0, 0.1, 0.1);
    assert_eq!(snapped_icon_edge(tiny, 1.0), 1);
}

#[test]
fn no_enabled_status_item_leaves_the_dock_without_a_strip() {
    let items = crate::projection::TaskbarItems {
        volume: false,
        network: false,
        bluetooth: false,
        battery: false,
        clock: false,
        ..crate::projection::TaskbarItems::default()
    };
    let system = flamewm_api::system::SystemSnapshot::default();
    let width = crate::projection::dock_status_width(&system, items);
    assert_eq!(width, 0.0);
}
