use super::*;

#[test]
fn stacking_is_bottom_to_top_and_raise_moves_to_top() {
    let mut model = model_with(&[1, 2, 3]);
    assert_eq!(model.visible_top_first(), vec![3, 2, 1]);
    model.raise(1);
    assert_eq!(model.visible_top_first(), vec![1, 3, 2]);
}

#[test]
fn alt_tab_raises_second_window_and_toggles() {
    let mut model = model_with(&[1, 2, 3]);
    assert_eq!(model.cycle_focus(), Some(2));
    assert_eq!(model.visible_top_first()[0], 2);
    assert_eq!(model.cycle_focus(), Some(3));
    assert_eq!(WindowModel::new(1).cycle_focus(), None);
}

/// `Super+K` steps backwards: from the topmost window it wraps to the bottom of the stack,
/// which is where X11 `cycle_window(-1)` lands. Minimized windows and other workspaces are
/// never candidates, and a lone window stays focused.
#[test]
fn cycle_focus_prev_wraps_to_the_bottom_of_the_stack() {
    let mut model = model_with(&[1, 2, 3]);
    assert_eq!(model.cycle_focus_prev(), Some(1));
    assert_eq!(model.visible_top_first(), vec![1, 3, 2]);
    assert_eq!(model.cycle_focus_prev(), Some(2));
    assert_eq!(model.visible_top_first(), vec![2, 1, 3]);

    // One window is its own predecessor, as X11's modular step returns it unchanged.
    assert_eq!(model_with(&[7]).cycle_focus_prev(), Some(7));
    assert_eq!(WindowModel::new(1).cycle_focus_prev(), None);

    // Skipped candidates: a minimized window and a window on another workspace.
    let mut model = model_with(&[1, 2]);
    model.add(9, Rect::new(0, 0, 200, 200), 1);
    model.minimize(2);
    assert_eq!(model.cycle_focus_prev(), Some(1));
}

/// The directional search scores distance along the axis four times the drift across it, so the
/// nearest window on that side wins even when a farther one is better aligned. Anything not on
/// the requested side is never a target.
#[test]
fn focus_direction_picks_the_nearest_window_on_that_side() {
    let mut model = WindowModel::new(2);
    model.add(1, Rect::new(100, 100, 200, 200), 0);
    model.add(2, Rect::new(500, 100, 200, 200), 0);
    model.add(3, Rect::new(100, 500, 200, 200), 0);
    assert_eq!(model.focus_direction(1, D::Right), Some(2));
    assert_eq!(model.focus_direction(1, D::Down), Some(3));
    assert_eq!(model.focus_direction(1, D::Left), None);
    assert_eq!(model.focus_direction(1, D::Up), None);
    // Both windows sit to the left of 2 at the same distance along the axis; the one that also
    // lines up horizontally wins on the across term.
    assert_eq!(model.focus_direction(2, D::Left), Some(1));

    // A minimized window is not a candidate, and neither is one on another workspace.
    model.minimize(2);
    assert_eq!(model.focus_direction(1, D::Right), None);
    model.restore(2);
    assert_eq!(model.focus_direction(1, D::Right), Some(2));
    model.move_to_workspace(2, 1);
    assert_eq!(model.focus_direction(1, D::Right), None);
}

/// `Super+equal` / `Super+minus` follow X11 `resize_active`: 40x30 per press, floored at
/// 160x96, and only for a floating window.
#[test]
fn resize_step_grows_shrinks_and_floors_a_floating_window() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(10, 10, 200, 200), 0);
    model.resize_step(1, true);
    assert_eq!(model.get(1).unwrap().rect, Rect::new(10, 10, 240, 230));
    model.resize_step(1, false);
    assert_eq!(model.get(1).unwrap().rect, Rect::new(10, 10, 200, 200));
    for _ in 0..20 {
        model.resize_step(1, false);
    }
    assert_eq!(model.get(1).unwrap().rect, Rect::new(10, 10, 160, 96));

    // A maximized window is not floating: the step leaves its geometry alone.
    model.set_rect(1, Rect::new(10, 10, 500, 400));
    model.toggle_maximize(1, WORK);
    let maximized = model.get(1).unwrap().rect;
    model.resize_step(1, false);
    assert_eq!(model.get(1).unwrap().rect, maximized);
}

/// `Super+Shift+arrows` nudge a floating window 40 px and a maximized one never moves.
#[test]
fn nudge_moves_only_a_floating_window() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 200, 200), 0);
    model.nudge(1, D::Left);
    model.nudge(1, D::Down);
    assert_eq!(model.get(1).unwrap().rect, Rect::new(60, 140, 200, 200));

    model.toggle_maximize(1, WORK);
    let maximized = model.get(1).unwrap().rect;
    model.nudge(1, D::Right);
    assert_eq!(model.get(1).unwrap().rect, maximized);
}

/// `Super+V` is X11 `toggle_float`: a floating window fills the work area, and pressing again
/// returns it to its floating rect. From fullscreen the first press lands on the floating rect,
/// dropping the maximize underneath.
#[test]
fn toggle_float_fills_the_work_area_and_returns_to_floating() {
    let mut model = model_with(&[1]);
    let floating = model.get(1).unwrap().rect;
    model.toggle_float(1, WORK, WORK);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().frame(), WORK);
    model.toggle_float(1, WORK, WORK);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, floating);

    // Fullscreen over a maximized layout: leaving it returns to floating, not to maximized.
    model.toggle_maximize(1, WORK);
    model.set_fullscreen(1, WORK, true);
    model.toggle_float(1, WORK, WORK);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, floating);
}

#[test]
fn workspaces_hide_other_windows_and_respect_grid_bounds() {
    let mut model = model_with(&[1]);
    model.add(9, Rect::new(0, 0, 200, 200), 1);
    assert_eq!(model.visible_top_first(), vec![1]);
    assert!(model.switch_workspace(1));
    assert_eq!(model.visible_top_first(), vec![9]);
    assert!(!model.switch_workspace(1), "same workspace is a no-op");
    assert!(!model.switch_workspace(4), "out of range is rejected");
    // 4 workspaces form a 2x2 grid: down of 1 is 3, and the row edge right of 1 stops the move
    // when wrapping is off; with `workspaceWrap` on it continues at the row's other cell, 0.
    assert_eq!(model.workspace_step(D::Right, false), None);
    assert_eq!(model.workspace_step(D::Down, false), Some(3));
    assert_eq!(model.workspace_step(D::Right, true), Some(0));
}

// OBSERVABLE: by default the switcher lists the current workspace only; the setting lists all.
// MUTATION: a filter that ignores `all_workspaces`, or keeps the other workspace by default, fails.
#[test]
fn switcher_scope_lists_only_the_current_workspace_by_default() {
    let mut model = model_with(&[1, 2]);
    model.add(9, Rect::new(0, 0, 200, 200), 1);
    assert_eq!(model.switcher_order_in_scope(false), vec![2, 1]);
    assert_eq!(model.switcher_order_in_scope(true), vec![9, 2, 1]);
}

// OBSERVABLE: a minimised window on the current workspace stays in the default list.
#[test]
fn switcher_scope_keeps_minimised_windows_of_the_current_workspace() {
    let mut model = model_with(&[1, 2]);
    model.minimize(2);
    assert_eq!(model.switcher_order_in_scope(false), vec![2, 1]);
}

// OBSERVABLE: an empty workspace gives an empty default list (no switcher opens), and the setting
// still lists the windows that exist on other workspaces. Switching back restores the default.
#[test]
fn switcher_scope_is_empty_on_a_workspace_without_windows() {
    let mut model = model_with(&[1]);
    model.add(9, Rect::new(0, 0, 200, 200), 1);
    assert!(model.switch_workspace(2));
    assert_eq!(model.switcher_order_in_scope(false).len(), 0);
    assert_eq!(model.switcher_order_in_scope(true), vec![9, 1]);
    assert!(model.switch_workspace(1));
    assert_eq!(model.switcher_order_in_scope(false), vec![9]);
}

// OBSERVABLE: the scoped list keeps recency (stacking, most recent first) across workspaces.
#[test]
fn switcher_scope_keeps_recency_order_across_workspaces() {
    let mut model = model_with(&[1]);
    model.add(9, Rect::new(0, 0, 200, 200), 1);
    model.add(3, Rect::new(0, 0, 200, 200), 0);
    model.raise(1);
    assert_eq!(model.switcher_order_in_scope(true), vec![1, 3, 9]);
    assert_eq!(model.switcher_order_in_scope(false), vec![1, 3]);
}

#[test]
fn resize_edges_pick_sides_and_corners_in_the_grip_band() {
    let rect = Rect::new(100, 100, 300, 200);
    let edge = ResizeEdge::at(rect, Grips::UNIT, 101.0, 150.0);
    assert!(edge.left && !edge.right && !edge.top && !edge.bottom);
    let corner = ResizeEdge::at(rect, Grips::UNIT, 398.0, 298.0);
    assert!(corner.right && corner.bottom && !corner.left && !corner.top);
    assert!(in_resize_grip(rect, Grips::UNIT, false, 150.0, 101.0));
    assert!(!in_resize_grip(rect, Grips::UNIT, false, 200.0, 200.0));
}

#[test]
fn left_and_top_edges_move_the_origin_and_clamp_to_minimum() {
    let start = Rect::new(100, 100, 300, 200);
    let left = ResizeEdge {
        left: true,
        right: false,
        top: false,
        bottom: false,
    };
    assert_eq!(left.resized(start, -40, 0), Rect::new(60, 100, 340, 200));
    let top = ResizeEdge {
        left: false,
        right: false,
        top: true,
        bottom: false,
    };
    assert_eq!(top.resized(start, 0, 20), Rect::new(100, 120, 300, 180));
    // Dragging past the minimum keeps the opposite side fixed.
    let clamped = left.resized(start, 500, 0);
    assert_eq!(clamped.x + clamped.w, start.x + start.w);
    assert_eq!(clamped.w, MIN_CLIENT_W);
}

#[test]
fn right_bottom_and_corner_edges_resize_only_the_grabbed_sides() {
    let start = Rect::new(100, 100, 300, 200);
    let right = ResizeEdge {
        left: false,
        right: true,
        top: false,
        bottom: false,
    };
    assert_eq!(right.resized(start, 50, 0), Rect::new(100, 100, 350, 200));
    let bottom = ResizeEdge {
        left: false,
        right: false,
        top: false,
        bottom: true,
    };
    assert_eq!(bottom.resized(start, 0, -30), Rect::new(100, 100, 300, 170));
    let bottom_right = ResizeEdge {
        left: false,
        right: true,
        top: false,
        bottom: true,
    };
    assert_eq!(
        bottom_right.resized(start, 20, 10),
        Rect::new(100, 100, 320, 210)
    );
    // Far sides shrinking past the minimum keep the origin fixed.
    let shrunk = bottom_right.resized(start, -500, -500);
    assert_eq!((shrunk.x, shrunk.y), (100, 100));
    assert_eq!((shrunk.w, shrunk.h), (MIN_CLIENT_W, MIN_CLIENT_H));
}

#[test]
fn top_left_corner_moves_both_origin_axes_and_keeps_the_far_corner() {
    let start = Rect::new(100, 100, 300, 200);
    let top_left = ResizeEdge {
        left: true,
        right: false,
        top: true,
        bottom: false,
    };
    assert_eq!(
        top_left.resized(start, 10, 10),
        Rect::new(110, 110, 290, 190)
    );
    // Past the minimum on both axes the far corner (400, 300) stays put.
    let clamped = top_left.resized(start, 500, 500);
    assert_eq!(clamped.x + clamped.w, start.x + start.w);
    assert_eq!(clamped.y + clamped.h, start.y + start.h);
    assert_eq!((clamped.w, clamped.h), (MIN_CLIENT_W, MIN_CLIENT_H));
}

#[test]
fn top_edge_of_a_decorated_frame_resizes_and_the_rest_of_the_titlebar_drags() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    let window = model.get(1).unwrap();
    let (frame, rect) = (window.frame(), window.rect);
    let top_edge = ResizeEdge {
        left: false,
        right: false,
        top: true,
        bottom: false,
    };
    // Top RESIZE_GRIP rows of the frame (the titlebar band) grab the top edge, mid-width.
    let mid_x = f64::from(frame.x + frame.w / 2);
    let top_y = f64::from(frame.y) + 2.0;
    assert_eq!(model.hit(mid_x, top_y), Some(Hit::Resize(1)));
    assert_eq!(
        resize_edge_at(frame, rect, Grips::UNIT, mid_x, top_y),
        top_edge
    );
    // Below the grip the titlebar still drags.
    let below = f64::from(frame.y + RESIZE_GRIP) + 2.0;
    assert_eq!(model.hit(mid_x, below), Some(Hit::Titlebar(1)));
    // Buttons keep their clicks inside the top band.
    let close = button_rect(frame, Button::Close);
    let close_x = f64::from(close.x + close.w / 2);
    assert_eq!(
        model.hit(close_x, top_y),
        Some(Hit::Button(1, Button::Close))
    );
    // Corners keep their two-axis edges.
    let corner = resize_edge_at(frame, rect, Grips::UNIT, f64::from(frame.x) + 2.0, top_y);
    assert_eq!(
        corner,
        ResizeEdge {
            left: true,
            right: false,
            top: true,
            bottom: false
        }
    );
    // Titlebars off: the frame is the client rect and the top band is the client's own grip.
    model.configure(false, 0);
    let window = model.get(1).unwrap();
    let (frame, rect) = (window.frame(), window.rect);
    assert_eq!(frame, rect);
    let edge = resize_edge_at(frame, rect, Grips::UNIT, mid_x, f64::from(frame.y) + 2.0);
    assert_eq!(edge, top_edge);
    assert_eq!(
        model.hit(mid_x, f64::from(frame.y) + 2.0),
        Some(Hit::Resize(1))
    );
}

#[test]
fn top_edge_drag_up_grows_down_shrinks_and_clamps_with_the_bottom_fixed() {
    let start = Rect::new(100, 100, 300, 200);
    let top = ResizeEdge {
        left: false,
        right: false,
        top: true,
        bottom: false,
    };
    // Drag up: origin moves up, bottom edge (300) stays.
    assert_eq!(top.resized(start, 0, -30), Rect::new(100, 70, 300, 230));
    // Drag down: origin moves down, bottom edge stays.
    assert_eq!(top.resized(start, 0, 50), Rect::new(100, 150, 300, 150));
    // Past the minimum height the top edge stops at bottom - MIN_CLIENT_H.
    let clamped = top.resized(start, 0, 500);
    assert_eq!(clamped.h, MIN_CLIENT_H);
    assert_eq!(clamped.y + clamped.h, start.y + start.h);
    assert_eq!(clamped.y, start.y + start.h - MIN_CLIENT_H);
}

#[test]
fn quadrant_picks_the_corner_nearest_the_grab() {
    let rect = Rect::new(0, 0, 200, 100);
    let q = ResizeEdge::quadrant(rect, 150.0, 80.0);
    assert!(q.right && q.bottom && !q.left && !q.top);
    assert_eq!(q.resized(rect, 10, 10), Rect::new(0, 0, 210, 110));
}

#[test]
fn hit_test_prefers_topmost_and_classifies_titlebar_and_buttons() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    model.add(2, Rect::new(150, 150, 300, 300), 0);
    // Window 2 covers (200,200) client area; window 1 is below it.
    assert_eq!(model.hit(200.0, 200.0), Some(Hit::Client(2)));
    // Titlebar of window 1 above its client rect, away from buttons.
    assert_eq!(model.hit(110.0, 100.0 - 10.0), Some(Hit::Titlebar(1)));
    // Close button sits at the right edge of the frame; its corner-grip overlap is tested
    // separately, so sample the centre.
    let frame = model.get(1).unwrap().frame();
    let close = button_rect(frame, Button::Close);
    let (close_x, close_y) = (
        f64::from(close.x + close.w / 2),
        f64::from(close.y + close.h / 2),
    );
    assert_eq!(
        model.hit(close_x, close_y),
        Some(Hit::Button(1, Button::Close))
    );
}

#[test]
fn resize_grip_is_bottom_right_corner_of_client() {
    let mut model = WindowModel::new(1);
    model.add(7, Rect::new(0, 28, 200, 200), 0);
    // The grip reaches 2 px into the client's bottom-right pixels; 195,225 is the scrollbar area.
    assert_eq!(model.hit(199.0, 227.0), Some(Hit::Resize(7)));
    assert_eq!(model.hit(195.0, 225.0), Some(Hit::Client(7)));
    assert_eq!(model.hit(50.0, 50.0), Some(Hit::Client(7)));
}

/// A press on any frame corner starts a resize, including the two top corners in the titlebar
/// band where the client grip band cannot reach. With `titlebars=false` the frame is the client
/// rect, so the same squares sit exactly on the client corners.
#[test]
fn frame_corners_resize_with_and_without_titlebars() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    let frame = model.get(1).unwrap().frame();
    let left = f64::from(frame.x + 2);
    let right = f64::from(frame.x + frame.w - 2);
    let top = f64::from(frame.y + 2);
    let bottom = f64::from(frame.y + frame.h - 2);
    for (px, py) in [(left, top), (left, bottom), (right, bottom)] {
        assert_eq!(model.hit(px, py), Some(Hit::Resize(1)), "frame corner");
    }
    // The top-right square is the Close button's: the button wins there.
    assert_eq!(model.hit(right, top), Some(Hit::Button(1, Button::Close)));

    model.configure(false, 0);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(100, 100, 300, 300));
    for (px, py) in [
        (102.0, 102.0),
        (398.0, 102.0),
        (102.0, 398.0),
        (398.0, 398.0),
    ] {
        assert_eq!(model.hit(px, py), Some(Hit::Resize(1)), "client corner");
    }
}

/// The resolver reports both axes inside a frame corner square and keeps the single-edge band
/// result for presses between the corners.
#[test]
fn resize_edges_pick_frame_corners_before_the_client_band() {
    let rect = Rect::new(100, 100, 300, 200);
    let frame = rect.frame();
    let top = f64::from(frame.y + 2);
    let bottom = f64::from(frame.y + frame.h - 2);
    let corners = [
        ((102.0, top), (true, false, true, false)),
        ((398.0, top), (false, true, true, false)),
        ((102.0, bottom), (true, false, false, true)),
        ((398.0, bottom), (false, true, false, true)),
    ];
    for ((px, py), (left, right, top_edge, bottom_edge)) in corners {
        assert_eq!(
            resize_edge_at(frame, rect, Grips::UNIT, px, py),
            ResizeEdge {
                left,
                right,
                top: top_edge,
                bottom: bottom_edge,
            },
            "corner at {px}, {py}"
        );
    }
    // Middle of the top frame edge and the left client band stay single-edge.
    assert_eq!(
        resize_edge_at(frame, rect, Grips::UNIT, 250.0, top),
        ResizeEdge {
            left: false,
            right: false,
            top: true,
            bottom: false,
        }
    );
    assert_eq!(
        resize_edge_at(frame, rect, Grips::UNIT, 101.0, 150.0),
        ResizeEdge {
            left: true,
            right: false,
            top: false,
            bottom: false,
        }
    );
}

/// A top corner grabbed in the titlebar band resizes from the client rect: the pointer delta
/// moves the client top, so the frame top moves with it and the bottom stays fixed.
#[test]
fn top_corner_resize_moves_the_frame_top_from_the_client_rect() {
    let rect = Rect::new(100, 100, 300, 200);
    let frame = rect.frame();
    let edge = resize_edge_at(frame, rect, Grips::UNIT, 102.0, f64::from(frame.y + 2));
    assert!(edge.left && edge.top && !edge.right && !edge.bottom);
    let resized = edge.resized(rect, -10, 10);
    assert_eq!(resized, Rect::new(90, 110, 310, 190));
    assert_eq!(resized.frame().y, frame.y + 10, "frame top tracks the drag");
}

/// The top-right corner zone overlaps the Close button; the button wins there, so the button
/// centre still closes and the rest of the titlebar still drags.
#[test]
fn corner_grip_never_takes_the_close_button() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    let frame = model.get(1).unwrap().frame();
    let close = button_rect(frame, Button::Close);
    let centre = (
        f64::from(close.x + close.w / 2),
        f64::from(close.y + close.h / 2),
    );
    assert_eq!(
        model.hit(centre.0, centre.1),
        Some(Hit::Button(1, Button::Close))
    );
    // The corner square overlaps the Close button; the button wins at every scale.
    assert_eq!(
        model.hit(f64::from(frame.x + frame.w - 2), f64::from(frame.y + 2)),
        Some(Hit::Button(1, Button::Close)),
        "titlebar buttons win over the corner square"
    );
    // The top band left of all three buttons still resizes (KDE: 4 px above the titlebar).
    assert_eq!(
        model.hit(
            f64::from(frame.x + frame.w - 120),
            f64::from(frame.y + RESIZE_GRIP - 1)
        ),
        Some(Hit::Resize(1))
    );
    // One full grip below the frame top, at its middle, is a titlebar drag.
    assert_eq!(
        model.hit(
            f64::from(frame.x + frame.w / 2),
            f64::from(frame.y + CORNER_GRIP)
        ),
        Some(Hit::Titlebar(1))
    );
    assert_eq!(model.hit(200.0, 200.0), Some(Hit::Client(1)));
}

/// Every point of the Close button that lies inside the KDE corner zone at each supported scale
/// stays a button press, and the resize band just outside it stays a resize.
#[test]
fn close_button_corner_wins_at_every_scale() {
    use flamewm_window_core::resize_chrome::{SCALE_MAX_PCT, SCALE_MIN_PCT, resize_chrome};
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    let frame = model.get(1).unwrap().frame();
    let close = button_rect(frame, Button::Close);
    for pct in (SCALE_MIN_PCT..=SCALE_MAX_PCT).step_by(5) {
        model.record_output("OUT-1", Rect::new(0, 0, 4000, 4000), pct);
        model.set_primary_output("OUT-1");
        let chrome = resize_chrome(pct);
        let corner = chrome.corner_logical();
        let band = chrome.band_logical();
        for dx in (0..corner.min(close.w)).step_by(2) {
            for dy in (0..corner.min(close.h)).step_by(2) {
                let (px, py) = (
                    f64::from(frame.x + frame.w - 1 - dx),
                    f64::from(frame.y + dy),
                );
                assert_eq!(
                    model.hit(px, py),
                    Some(Hit::Button(1, Button::Close)),
                    "{pct}%: ({dx},{dy}) inside the corner {corner}px must press Close"
                );
            }
        }
        // Top band left of all three buttons, at this output's band depth.
        assert_eq!(
            model.hit(
                f64::from(frame.x + frame.w - 120),
                f64::from(frame.y + band - 1)
            ),
            Some(Hit::Resize(1)),
            "{pct}%: top band {band}px"
        );
    }
}

#[test]
fn minimize_and_show_desktop_round_trip() {
    let mut model = model_with(&[1, 2]);
    model.minimize(2);
    assert_eq!(model.visible_top_first(), vec![1]);
    model.restore(2);
    assert_eq!(model.visible_top_first(), vec![2, 1]);

    model.toggle_show_desktop();
    assert_eq!(model.visible_top_first().len(), 0);
    model.toggle_show_desktop();
    assert_eq!(model.visible_top_first().len(), 2);
}

#[test]
fn maximize_restores_previous_rect_and_drops_titlebar_offset() {
    let mut model = model_with(&[1]);
    let before = model.get(1).unwrap().rect;
    model.toggle_maximize(1, WORK);
    let maximized = model.get(1).unwrap().clone();
    assert_eq!(maximized.mode, Mode::Maximized);
    assert_eq!(maximized.frame(), Rect::new(0, 0, 1000, 700));
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().rect, before);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
}

/// A model that is never configured keeps the defaults, which are also the regression baseline:
/// titlebars on and no margin, i.e. exactly the geometry and hit testing this model had before
/// the two settings were read.
#[test]
fn defaults_are_titlebars_on_and_no_margin() {
    for model in [WindowModel::new(2), WindowModel::default()] {
        assert!(model.titlebars);
        assert_eq!(model.titlebars, DEFAULT_TITLEBARS);
        assert_eq!(model.window_margin, 0);
        assert_eq!(model.window_margin, DEFAULT_WINDOW_MARGIN);
        assert_eq!(model.work_area(), None);
    }
}

#[test]
fn titlebar_resizes_from_its_top_only_not_the_band_below_it() {
    let rect = Rect::new(100, 130, 400, 300);
    let frame = Rect::new(100, 100, 400, 330);
    // First client rows under the titlebar: no top handle on a decorated window.
    assert!(!in_resize_grip(rect, Grips::UNIT, true, 300.0, 131.0));
    assert!(in_resize_grip(rect, Grips::UNIT, false, 300.0, 131.0));
    assert!(!resize_edge_at(frame, rect, Grips::UNIT, 300.0, 131.0).top);
    // The top rows of the titlebar still resize from the top.
    assert!(resize_edge_at(frame, rect, Grips::UNIT, 300.0, 102.0).top);
    // The lower part of the titlebar drags and does not resize.
    assert!(!resize_edge_at(frame, rect, Grips::UNIT, 300.0, 120.0).any());
}

#[test]
fn each_workspace_keeps_its_last_active_window_on_top() {
    let mut model = model_with(&[1]);
    model.add(2, Rect::new(0, 0, 200, 200), 0);
    model.add(3, Rect::new(0, 0, 200, 200), 1);
    model.raise(1);
    model.switch_workspace(1);
    model.raise(3);
    model.switch_workspace(0);
    assert_eq!(model.visible_top_first_iter().next(), Some(1));
    // Minimised: fall back to the next most recently used.
    model.minimize(1);
    assert_eq!(model.visible_top_first_iter().next(), Some(2));
    // A window moved over keeps its recency, so the moved active window leads.
    model.restore(1);
    model.raise(1);
    model.move_to_workspace(1, 1);
    model.switch_workspace(1);
    assert_eq!(model.visible_top_first_iter().next(), Some(1));
}

#[test]
fn show_desktop_restores_the_stacking_order() {
    let mut model = model_with(&[1, 2, 3, 4]);
    model.minimize(2);
    let before = model.visible_top_first();
    model.toggle_show_desktop();
    model.toggle_show_desktop();
    assert_eq!(model.visible_top_first(), before);
}

#[test]
fn show_desktop_restore_matches_restoring_one_window_at_a_time() {
    let mut fast = model_with(&[1, 2, 3, 4, 5]);
    fast.toggle_show_desktop();
    let mut slow = model_with(&[1, 2, 3, 4, 5]);
    slow.toggle_show_desktop();
    // The user brings one window back and one closes while the desktop is shown.
    for model in [&mut fast, &mut slow] {
        model.restore(2);
        model.remove(4);
    }
    fast.toggle_show_desktop();
    for id in [1, 2, 3, 5] {
        slow.restore(id);
    }
    assert_eq!(fast.visible_top_first(), slow.visible_top_first());
}
