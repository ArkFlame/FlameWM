use super::*;

/// A zero or negative output has no usable area: nothing moves and nothing panics.
#[test]
#[allow(clippy::assert_is_empty)]
fn clamp_floating_into_ignores_zero_sized_outputs() {
    let mut model = model_with(&[1]);
    model.get_mut(1).unwrap().rect = Rect::new(40, 40, 300, 200);
    assert_eq!(model.clamp_floating_into(Rect::new(0, 0, 0, 0)).len(), 0);
    assert!(
        model
            .clamp_floating_into(Rect::new(0, 0, -5, 300))
            .is_empty()
    );
    assert_eq!(model.get(1).unwrap().rect, Rect::new(40, 40, 300, 200));
}

/// A pointer left past a shrunk or unplugged output lands on that output's last pixel.
#[test]
fn clamp_point_into_pulls_pointer_onto_shrunk_output() {
    let shrunk = Rect::new(0, 0, 800, 600);
    assert_eq!(clamp_point_into(1900.0, 1000.0, shrunk), (799.0, 599.0));
    assert_eq!(clamp_point_into(-5.0, -3.0, shrunk), (0.0, 0.0));
    assert_eq!(clamp_point_into(120.5, 40.0, shrunk), (120.5, 40.0));
    let offset = Rect::new(1920, 0, 1280, 1024);
    assert_eq!(clamp_point_into(100.0, 2000.0, offset), (1920.0, 1023.0));
    let empty = Rect::new(0, 0, 0, 0);
    assert_eq!(clamp_point_into(7.0, 9.0, empty), (7.0, 9.0));
}

/// Odd-sized outputs (1px, non-even dimensions) clamp without an inverted range.
#[test]
fn clamp_into_output_handles_one_pixel_and_odd_outputs() {
    let one = clamp_into_output(Rect::new(50, 50, 30, 30), Rect::new(0, 0, 1, 1));
    assert_eq!(one, Rect::new(0, 0, 1, 1));
    let odd = clamp_into_output(Rect::new(1000, -20, 333, 333), Rect::new(0, 0, 1921, 1081));
    assert_eq!(odd, Rect::new(1000, 0, 333, 333));
    let inside = Rect::new(3, 4, 5, 6);
    assert_eq!(clamp_into_output(inside, Rect::new(0, 0, 999, 999)), inside);
}

/// Right and bottom handles never take the client's last pixels: a press 3 px inside either edge
/// stays a client press (scrollbar). `KWin`'s Normal border has no resize-only borders, so nothing
/// reaches outside the frame.
#[test]
fn right_and_bottom_handles_leave_the_scrollbar_clickable() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 200), 0);
    let window = model.get(1).unwrap();
    let (rect, frame) = (window.rect, window.frame());
    let mid_x = f64::from(rect.x + rect.w / 2);
    let mid_y = f64::from(rect.y + rect.h / 2);
    let right = f64::from(rect.x + rect.w);
    let bottom = f64::from(rect.y + rect.h);
    assert_eq!(model.hit(right - 3.0, mid_y), Some(Hit::Client(1)));
    assert_eq!(model.hit(mid_x, bottom - 3.0), Some(Hit::Client(1)));
    assert_eq!(model.hit(right - 1.0, mid_y), Some(Hit::Resize(1)));
    assert_eq!(model.hit(mid_x, bottom - 1.0), Some(Hit::Resize(1)));
    assert_eq!(model.hit(right + 3.0, mid_y), None, "no outside reach");
    assert_eq!(model.hit(mid_x, bottom + 3.0), None, "no outside reach");
    // Bottom-right corner: both axes, inside and outside the client.
    let corner = resize_edge_at(frame, rect, Grips::UNIT, right + 3.0, bottom + 3.0);
    assert_eq!(
        corner,
        ResizeEdge {
            left: false,
            right: true,
            top: false,
            bottom: true,
        }
    );
    assert_eq!(model.hit(right - 1.0, bottom - 1.0), Some(Hit::Resize(1)));
    // Left keeps its band: RESIZE_GRIP (4 px, Breeze Normal at 100 %).
    assert_eq!(
        model.hit(f64::from(rect.x) + f64::from(RESIZE_GRIP) - 1.0, mid_y),
        Some(Hit::Resize(1))
    );
    assert_eq!(
        model.hit(f64::from(rect.x) + f64::from(RESIZE_GRIP), mid_y),
        Some(Hit::Client(1))
    );
}

#[test]
fn switcher_lists_minimised_and_other_workspace_windows_most_recent_first() {
    let mut model = model_with(&[1, 2, 3]);
    model.minimize(2);
    model.switch_workspace(1);
    assert_eq!(model.switcher_order_in_scope(true), vec![3, 2, 1]);
    assert!(model.is_hidden(1) && model.is_hidden(2) && model.is_hidden(3));
    assert_eq!(model.visible_top_first().len(), 0);
}

#[test]
fn reveal_restores_a_minimised_window_and_switches_to_its_workspace() {
    let mut model = model_with(&[1, 2]);
    model.minimize(1);
    model.switch_workspace(1);
    assert!(model.reveal(1));
    assert!(!model.is_hidden(1));
    assert_eq!(model.visible_top_first(), vec![1, 2]);
    assert!(!model.reveal(9), "unknown window is refused");
}

#[test]
fn unknown_window_is_never_shown_even_though_it_is_not_hidden() {
    let mut model = model_with(&[1, 2]);
    assert!(model.is_shown(1));
    assert!(!model.is_shown(9), "unknown id shows nothing");
    assert!(!model.is_hidden(9));
    model.switch_workspace(1);
    assert!(!model.is_shown(1), "other workspace is not shown");
}

/// Two outputs: a titlebar toggle reflows each maximized window inside its own output's work area.
/// The window laid out last must not pull the other output's window into its area.
#[test]
fn configure_reflows_each_window_in_its_own_output_work_area() {
    let left = Rect::new(0, 0, 1000, 700);
    let right = Rect::new(1000, 0, 800, 600);
    let mut model = model_with(&[1, 2]);
    model.configure(true, 0);
    model.toggle_maximize(1, left);
    model.toggle_maximize(2, right);
    model.record_work_area("left", left);
    model.record_work_area("right", right);
    model.set_primary_output("left");
    assert_eq!(model.work_area_on("right"), Some(right));
    assert_eq!(model.work_area(), Some(left));
    model.configure(false, 0);
    assert_eq!(model.get(1).unwrap().frame(), left);
    assert_eq!(model.get(2).unwrap().frame(), right);
}

/// A window moves with its output, including its saved placements.
#[test]
fn reflow_moves_a_window_with_its_restore_rects() {
    let mut model = model_with(&[1, 2]);
    model.configure(false, 0);
    model.set_rect(1, Rect::new(900, 40, 300, 200));
    let old = Rect::new(800, 0, 1000, 700);
    let new = Rect::new(1500, 0, 1000, 700);
    model.reflow_with_output(1, old, new);
    let moved = model.get(1).unwrap();
    assert_eq!(moved.rect, Rect::new(1600, 40, 300, 200));
    assert_eq!(moved.restore, Rect::new(1600, 40, 300, 200));
    let before = model.revision();
    model.reflow_with_output(2, old, old);
    assert_eq!(model.revision(), before);
}

#[test]
fn shrinking_an_output_keeps_windows_and_fullscreen_restores_on_it() {
    let mut model = model_with(&[1, 2]);
    model.configure(false, 0);
    let old = Rect::new(1000, 0, 1000, 800);
    let new = Rect::new(1000, 0, 500, 400);
    model.set_rect(1, Rect::new(1750, 600, 300, 200));
    model.set_rect(2, Rect::new(1700, 500, 300, 200));
    assert!(model.set_fullscreen(2, old, true));
    model.get_mut(2).unwrap().cover_restore_rect = Rect::new(1650, 550, 250, 150);
    model.reflow_with_output(1, old, new);
    model.reflow_with_output(2, old, new);
    assert_eq!(model.get(1).unwrap().rect, Rect::new(1200, 200, 300, 200));
    assert_eq!(
        model.get(1).unwrap().restore,
        Rect::new(1200, 200, 300, 200)
    );
    let fullscreen = model.get(2).unwrap();
    assert_eq!(fullscreen.mode, Mode::Fullscreen);
    assert_eq!(fullscreen.rect, new);
    assert_eq!(
        fullscreen.fullscreen_restore_rect,
        Rect::new(1200, 200, 300, 200)
    );
    assert_eq!(
        fullscreen.cover_restore_rect,
        Rect::new(1250, 250, 250, 150)
    );
    assert!(model.set_fullscreen(2, new, false));
    assert_eq!(model.get(2).unwrap().rect, Rect::new(1200, 200, 300, 200));
}

/// With titlebars on, a borderless cover that went fullscreen and comes back after a shrink must
/// return to the shrunk output exactly, with no band offset at its top edge.
#[test]
fn shrinking_an_output_returns_a_cover_without_a_titlebar_offset() {
    let mut model = model_with(&[1]);
    model.configure(true, 0);
    let old = Rect::new(1000, 0, 1000, 800);
    let new = Rect::new(1000, 0, 500, 400);
    model.set_rect(1, Rect::new(1100, 100, 300, 200));
    assert!(model.set_fullscreen_on(1, None, old, true, FullscreenIntent::Borderless));
    assert!(model.set_fullscreen_on(1, None, old, true, FullscreenIntent::Requested));
    assert!(model.reflow_with_output(1, old, new));
    assert!(model.set_fullscreen_on(1, None, new, false, FullscreenIntent::Requested));
    assert_eq!(model.get(1).unwrap().rect, new);
}

/// An unplugged output must not keep its cached work area forever.
#[test]
fn retain_work_areas_drops_unplugged_outputs_and_keeps_primary() {
    let left = Rect::new(0, 0, 1000, 700);
    let right = Rect::new(1000, 0, 800, 600);
    let mut model = model_with(&[]);
    model.record_work_area("left", left);
    model.record_work_area("right", right);
    model.record_work_area("old-dock", Rect::new(2000, 0, 400, 300));
    model.set_primary_output("left");
    model.retain_work_areas(&["left".to_owned(), "right".to_owned()]);
    assert_eq!(model.work_area_on("left"), Some(left));
    assert_eq!(model.work_area_on("right"), Some(right));
    assert_eq!(model.work_area_on("old-dock"), None);
    assert_eq!(model.work_area(), Some(left));
}

/// A titlebar move that activated from a maximized window moved its rect live in content mode.
/// Reverting to the press placement leaves the window maximized, so the next toggle restores it.
#[test]
fn reverted_live_move_leaves_a_maximized_window_restorable() {
    let work = Rect::new(0, 0, 1000, 700);
    let mut model = model_with(&[1]);
    model.toggle_maximize(1, work);
    let window = model.get(1).unwrap();
    let press = MovePlacement {
        rect: window.rect,
        mode: window.mode,
        restore: window.restore,
        maximize_restore_mode: window.maximize_restore_mode,
        maximize_restore_rect: window.maximize_restore_rect,
    };
    let (maximized, floating) = (window.rect, window.restore);
    assert_eq!(press.mode, Mode::Maximized);
    model.set_rect(
        1,
        Rect::new(floating.x + 5, floating.y + 1, floating.w, floating.h),
    );
    assert_ne!(
        model.get(1).unwrap().rect,
        maximized,
        "the live move moved the rect"
    );
    assert!(model.revert_move(1, press));
    assert_eq!(model.get(1).unwrap().rect, maximized);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert!(
        !model.revert_move(1, press),
        "a second revert finds nothing to undo"
    );
    model.toggle_maximize(1, work);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, floating);
}
