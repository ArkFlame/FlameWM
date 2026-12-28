use super::*;

fn state(windows: usize, focused: bool, minimized: bool) -> DockEntryState {
    DockEntryState {
        windows,
        focused,
        minimized,
    }
}

#[test]
fn pill_geometry_distinguishes_running_focused_minimized_and_multiple() {
    let running = dock_frame_with_state_status(
        &[state(1, false, false)],
        None,
        None,
        32.0,
        Edge::Bottom,
        0.0,
    );
    let running_pill = running.pills[0];
    let running_len = running_pill.primary.expect("running pill").w;
    assert!(!running_pill.accent && !running_pill.dim);
    assert!(running_pill.secondary.is_none());

    let focused = dock_frame_with_state_status(
        &[state(1, true, false)],
        None,
        None,
        32.0,
        Edge::Bottom,
        0.0,
    );
    let focused_pill = focused.pills[0];
    assert!(focused_pill.accent);
    assert!(focused_pill.primary.expect("focused pill").w > running_len);

    let minimized = dock_frame_with_state_status(
        &[state(1, false, true)],
        None,
        None,
        32.0,
        Edge::Bottom,
        0.0,
    );
    assert!(minimized.pills[0].dim);

    let multiple = dock_frame_with_state_status(
        &[state(2, false, false)],
        None,
        None,
        32.0,
        Edge::Bottom,
        0.0,
    );
    let both = multiple.pills[0];
    assert!(both.primary.is_some() && both.secondary.is_some());
    let (first, second) = (both.primary.unwrap(), both.secondary.unwrap());
    assert!(second.x > first.x + first.w, "two pills stay separated");

    let idle = dock_frame_with_state_status(
        &[state(0, false, false)],
        None,
        None,
        32.0,
        Edge::Bottom,
        0.0,
    );
    assert!(idle.pills[0].primary.is_none());
}

#[test]
fn vertical_dock_pills_and_preview_use_the_vertical_axis() {
    let frame =
        dock_frame_with_state_status(&[state(1, false, false)], None, None, 32.0, Edge::Left, 0.0);
    let pill = frame.pills[0].primary.expect("vertical pill");
    assert!(pill.h > pill.w);
    let placed = place(&frame, (0, 0, 1000, 800), 1.0, 0);
    let (x, _y, w, h) = preview_popup_rect(&frame, placed, 0, 2, 1.0);
    assert!(
        x >= placed.0 + placed.2 as i32,
        "vertical preview opens inward"
    );
    assert!(w > 0 && h > 0);
}

#[test]
fn bottom_dock_preview_opens_above_the_bar_and_grows_with_cards() {
    let frame = dock_frame_with_state_status(
        &[state(1, false, false)],
        None,
        None,
        32.0,
        Edge::Bottom,
        0.0,
    );
    let placed = place(&frame, (0, 0, 1000, 800), 1.0, 0);
    let (_, one_y, _, one_h) = preview_popup_rect(&frame, placed, 0, 1, 1.0);
    let (_, two_y, _, two_h) = preview_popup_rect(&frame, placed, 0, 2, 1.0);
    assert!(one_y + one_h as i32 <= placed.1);
    assert!(two_h > one_h && two_y < one_y);
}
