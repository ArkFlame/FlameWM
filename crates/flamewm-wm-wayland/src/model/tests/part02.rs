use super::*;

/// `titlebars=false` is X11 `reflow_titlebars(false)`: the frame's top edge moves down by the
/// band, so the client keeps its on-screen position and the frame equals the client rect. The
/// band above the client is then outside the frame and hits nothing at all.
#[test]
fn titlebars_off_drops_the_band_from_geometry_and_hit_testing() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    // Baseline, titlebars on: the band is part of the frame and grabs the click.
    assert!(model.get(1).unwrap().decorated());
    assert_eq!(
        model.get(1).unwrap().frame(),
        Rect::new(100, 100 - TITLEBAR_HEIGHT, 300, 300 + TITLEBAR_HEIGHT)
    );
    assert_eq!(model.hit(110.0, 100.0 - 10.0), Some(Hit::Titlebar(1)));

    model.configure(false, 0);
    let window = model.get(1).unwrap().clone();
    assert!(!window.decorated());
    assert_eq!(
        window.rect,
        Rect::new(100, 100, 300, 300),
        "client stays put"
    );
    assert_eq!(
        window.frame(),
        window.rect,
        "frame no longer includes a band"
    );
    assert_eq!(
        model.hit(110.0, 100.0 - 10.0),
        None,
        "band is not hit-testable"
    );
    // Inside the client the hit is a plain client hit: no titlebar and no buttons.
    assert_eq!(model.hit(200.0, 200.0), Some(Hit::Client(1)));
    assert_eq!(model.hit(350.0, 120.0), Some(Hit::Client(1)));
    // The resize grip still belongs to the client rect.
    assert_eq!(model.hit(102.0, 200.0), Some(Hit::Resize(1)));
}

/// Turning titlebars back on restores the band above the unchanged client rect, which is the
/// same reflow X11 applies when the setting flips, so the hit test classifies it again.
#[test]
fn titlebars_on_again_restores_the_band_above_the_same_client() {
    let mut model = WindowModel::new(1);
    model.add(1, Rect::new(100, 100, 300, 300), 0);
    model.configure(false, 0);
    model.configure(true, 0);
    let window = model.get(1).unwrap().clone();
    assert!(window.decorated());
    assert_eq!(window.rect, Rect::new(100, 100, 300, 300));
    assert_eq!(
        window.frame(),
        Rect::new(100, 100 - TITLEBAR_HEIGHT, 300, 300 + TITLEBAR_HEIGHT)
    );
    assert_eq!(model.hit(110.0, 100.0 - 10.0), Some(Hit::Titlebar(1)));
    let close = button_rect(window.frame(), Button::Close);
    assert_eq!(
        model.hit(
            f64::from(close.x + close.w / 2),
            f64::from(close.y + close.h / 2)
        ),
        Some(Hit::Button(1, Button::Close))
    );
}

/// Windows added after the settings were applied inherit them; a negative margin is "no margin",
/// as `apply_window_margin` itself treats it.
#[test]
fn configure_reaches_new_windows_and_clamps_a_negative_margin() {
    let mut model = WindowModel::new(1);
    model.configure(false, -5);
    assert_eq!(model.window_margin, 0, "a negative margin means none");
    model.add(2, Rect::new(0, 0, 200, 200), 0);
    assert!(!model.get(2).unwrap().decorated());
    assert_eq!(model.get(2).unwrap().frame(), Rect::new(0, 0, 200, 200));
}

/// `windowMargin` parity with X11: a maximized frame is the work area inset by
/// `flamewm_window_core::apply_window_margin`, and the titlebar band comes out of the client.
#[test]
fn maximize_insets_the_work_area_by_the_window_margin() {
    let mut model = model_with(&[1]);
    model.configure(true, 2);
    model.toggle_maximize(1, WORK);
    let window = model.get(1).unwrap().clone();
    let frame = Rect::new(2, 2, 996, 696);
    assert_eq!(window.frame(), frame);
    assert_eq!(
        window.rect,
        Rect::new(
            frame.x,
            frame.y + TITLEBAR_HEIGHT,
            frame.w,
            frame.h - TITLEBAR_HEIGHT
        )
    );
    // Same rectangle the shared policy produces for a tile that fills the work area.
    assert_eq!(
        flamewm_window_core::apply_window_margin(
            flamewm_api::Rect::new(0, 0, 1000, 700),
            flamewm_api::Rect::new(0, 0, 1000, 700),
            2
        ),
        flamewm_api::Rect::new(frame.x, frame.y, frame.w, frame.h)
    );
    // Leaving maximized restores the floating rect untouched by the margin.
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
}

/// Margin 0 is today's geometry byte for byte: the frame fills the work area exactly.
#[test]
fn zero_margin_maximize_is_unchanged_from_today() {
    let mut model = model_with(&[1]);
    model.configure(true, 0);
    model.toggle_maximize(1, WORK);
    let frame = model.get(1).unwrap().frame();
    assert_eq!(frame, WORK);
    assert_eq!(
        model.get(1).unwrap().rect,
        Rect::new(0, TITLEBAR_HEIGHT, WORK.w, WORK.h - TITLEBAR_HEIGHT)
    );
    model.configure(true, 0);
    assert_eq!(
        model.get(1).unwrap().frame(),
        frame,
        "re-applying is a no-op"
    );
}

/// Without titlebars the maximized client fills the margined work area, as X11 does when
/// `titlebar_height()` is 0 and the frame equals the client.
#[test]
fn maximize_without_titlebars_fills_the_margined_work_area() {
    let mut model = model_with(&[1]);
    model.configure(false, 2);
    model.toggle_maximize(1, WORK);
    let window = model.get(1).unwrap().clone();
    assert!(!window.decorated());
    assert_eq!(window.rect, Rect::new(2, 2, 996, 696));
    assert_eq!(window.frame(), window.rect);
}

/// `Super+V` goes through the same maximize path, so it picks the margin up too.
#[test]
fn toggle_float_fills_the_margined_work_area() {
    let mut model = model_with(&[1]);
    model.configure(true, 2);
    model.toggle_float(1, WORK, WORK);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 996, 696));
}

/// An output size change re-applies the margin through `refit_output`, for the live maximized
/// window and for the maximized rect a fullscreen window restores to.
#[test]
fn refit_output_reapplies_the_margin_after_an_output_change() {
    let mut model = model_with(&[1]);
    model.configure(true, 2);
    model.toggle_maximize(1, WORK);

    let resized = Rect::new(0, 0, 1280, 720);
    let usable = Rect::new(0, 0, 1280, 688);
    model.refit_output(1, usable);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 1276, 684));

    // Fullscreen over the maximized layout: the saved maximize rect tracks the new margin too.
    model.set_fullscreen(1, resized, true);
    let bigger_work = Rect::new(0, 0, 1600, 868);
    model.refit_output(1, bigger_work);
    assert_eq!(
        model.get(1).unwrap().rect,
        resized,
        "fullscreen keeps the whole output rect: the refit leaves it to the caller"
    );
    model.set_fullscreen(1, bigger_work, false);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 1596, 864));
}

/// A live settings change reflows a maximized frame at once, the way X11 `reflow_titlebars`
/// plus `reconcile_work_area` do, without waiting for the next maximize keypress.
#[test]
fn configure_reflows_a_maximized_frame_immediately() {
    let mut model = model_with(&[1]);
    model.configure(true, 2);
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 996, 696));

    // Margin change: same work area, new inset, no second maximize call.
    model.configure(true, 8);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(8, 8, 984, 684));

    // Titlebars off: the frame still fills the margined work area, no band to subtract.
    model.configure(false, 8);
    let window = model.get(1).unwrap().clone();
    assert!(!window.decorated());
    assert_eq!(window.frame(), Rect::new(8, 8, 984, 684));
    assert_eq!(window.rect, window.frame());

    // Back to the defaults: the unconfigured geometry this model always produced.
    model.configure(true, 0);
    assert_eq!(model.get(1).unwrap().frame(), WORK);
}

/// `configure` never touches a floating window and never overwrites its restore rect.
#[test]
fn configure_leaves_floating_and_restore_geometry_alone() {
    let mut model = model_with(&[1]);
    let floating = model.get(1).unwrap().rect;
    model.configure(false, 4);
    assert_eq!(model.get(1).unwrap().rect, floating);

    model.configure(true, 0);
    model.toggle_maximize(1, WORK);
    model.configure(true, 6);
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().rect, floating);
}

/// A new window cascades below the band only when the model draws one.
#[test]
fn cascade_reserves_the_band_only_with_titlebars() {
    let mut model = WindowModel::new(1);
    let with_band = model.cascade_rect(0, SCREEN);
    assert_eq!(with_band.y, 60 + TITLEBAR_HEIGHT);
    model.configure(false, 0);
    let without_band = model.cascade_rect(0, SCREEN);
    assert_eq!(without_band.y, 60);
    assert_eq!(
        without_band,
        Rect::new(with_band.x, 60, with_band.w, with_band.h)
    );
}

/// A new window opens on the output it is placed for: on a second output to the right, the cascade
/// starts inside that output, not at the global (60, 60) origin of the first.
#[test]
fn cascade_opens_inside_the_output_it_is_placed_on() {
    let right = Rect::new(1920, 0, 1280, 1024);
    let first = WindowModel::new(1).cascade_rect(0, right);
    assert_eq!(first.x, right.x + 60);
    assert_eq!(first.y, 60 + TITLEBAR_HEIGHT);

    // Ten windows cover every cascade step (it wraps at ten); each frame must stay on `right`.
    let mut model = WindowModel::new(1);
    for id in 1..=10 {
        let rect = model.cascade_rect(0, right);
        let frame_top = rect.y - TITLEBAR_HEIGHT;
        assert!(rect.x >= right.x && rect.x + rect.w <= right.x + right.w);
        assert!(frame_top >= right.y && rect.y + rect.h <= right.y + right.h);
        model.add(id, rect, 0);
    }
}

/// A frame larger than its output anchors to the output's top-left, as the X11 initial map does,
/// so its controls stay reachable. Negative origins (an output left of the primary) work too.
#[test]
fn oversize_cascade_anchors_to_its_output_top_left() {
    let small = Rect::new(-1000, 0, 300, 200);
    let placed = WindowModel::new(1).cascade_rect(0, small);
    assert_eq!(placed.x, small.x);
    assert_eq!(placed.y, TITLEBAR_HEIGHT);
}

#[test]
fn fullscreen_resize_and_restore_maximized_window() {
    let mut model = model_with(&[1, 2]);
    let initial = model.get(1).unwrap().rect;
    model.toggle_maximize(1, WORK);
    let maximized = model.get(1).unwrap().rect;
    model.set_fullscreen(1, WORK, true);
    let resized = Rect::new(0, 0, 1280, 720);
    model.set_fullscreen(1, resized, true);
    assert_eq!(model.get(1).unwrap().rect, resized);
    model.set_fullscreen(1, resized, false);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().rect, maximized);
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().rect, initial);
}

#[test]
fn output_resize_refits_fullscreen_maximized_and_inactive_windows() {
    let mut model = model_with(&[1, 2, 3]);
    let original = model.get(1).unwrap().rect;
    model.toggle_maximize(1, WORK);
    model.set_fullscreen(1, WORK, true);
    model.move_to_workspace(1, 1);
    model.toggle_maximize(2, WORK);
    let resized = Rect::new(0, 0, 1280, 720);
    let usable = Rect::new(0, 0, 1280, 688);
    for id in [1, 2, 3] {
        model.refit_output(id, usable);
    }
    // Window 1 is fullscreen: its rect is the output, which the refit leaves to the caller.
    assert_eq!(model.get(1).unwrap().rect, WORK);
    assert_eq!(model.get(2).unwrap().frame(), usable);
    assert_eq!(model.get(3).unwrap().mode, Mode::Normal);
    model.set_fullscreen(1, resized, false);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().frame(), usable);
    model.toggle_maximize(1, WORK);
    assert_eq!(model.get(1).unwrap().rect, original);
}

#[test]
fn fullscreen_resized_while_on_other_workspace_is_not_clipped() {
    let mut model = model_with(&[1]);
    model.move_to_workspace(1, 1);
    model.set_fullscreen(1, WORK, true);
    model.set_fullscreen(1, Rect::new(0, 0, 640, 360), true);
    assert_eq!(model.get(1).unwrap().rect, Rect::new(0, 0, 640, 360));
    model.set_fullscreen(1, WORK, false);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
}

#[test]
fn set_fullscreen_is_idempotent() {
    let mut model = model_with(&[1]);
    let before = model.get(1).unwrap().rect;
    model.set_fullscreen(1, WORK, true);
    model.set_fullscreen(1, WORK, true);
    model.set_fullscreen(1, WORK, false);
    model.set_fullscreen(1, WORK, false);
    assert_eq!(model.get(1).unwrap().rect, before);
}

#[test]
fn fullscreen_has_no_frame_and_restores() {
    let mut model = model_with(&[1]);
    let before = model.get(1).unwrap().rect;
    model.set_fullscreen(1, WORK, true);
    assert_eq!(model.get(1).unwrap().frame(), WORK);
    assert!(!model.get(1).unwrap().decorated());
    model.set_fullscreen(1, WORK, false);
    assert_eq!(model.get(1).unwrap().rect, before);
}

#[test]
fn edge_resize_moves_the_shared_seam_and_refuses_a_collapsed_tile() {
    use flamewm_window_core::keyboard_tile::Direction;
    let floating = Rect::new(120, 130, 640, 420);
    let mut model = WindowModel::new(2);
    model.configure(false, 0);
    model.add(1, floating, 0);
    model.add(2, floating, 0);
    model.snap_to(1, SnapTarget::LeftHalf, WORK, floating, (0, 0));
    model.snap_to(2, SnapTarget::RightHalf, WORK, floating, (0, 0));
    assert_eq!(
        model.resize_snapped_edge(1, Direction::Right, 100, WORK, |_| (0, 0)),
        Some(2)
    );
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(0, 0, 600, 700));
    assert_eq!(model.get(2).unwrap().frame(), Rect::new(600, 0, 400, 700));
    assert_eq!(
        model.get(1).unwrap().mode,
        Mode::Snapped(SnapTarget::LeftHalf)
    );
    // The right tile moving its left edge left hands the same seam back.
    assert_eq!(
        model.resize_snapped_edge(2, Direction::Left, 100, WORK, |_| (0, 0)),
        Some(1)
    );
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(0, 0, 500, 700));
    // Pushing the seam past the 120 px minimum on the right tile is refused.
    assert_eq!(
        model.resize_snapped_edge(1, Direction::Right, 400, WORK, |_| (0, 0)),
        None
    );
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(0, 0, 500, 700));
    // A floating window has no snapped seam to move.
    model.add(3, floating, 0);
    assert_eq!(
        model.resize_snapped_edge(3, Direction::Right, 100, WORK, |_| (0, 0)),
        None
    );
}

/// A work-area change refits snapped tiles, and the next edge resize must cut the refitted tiles,
/// not the ones cached before the change.
#[test]
fn edge_resize_after_a_work_area_change_uses_the_new_tiles() {
    use flamewm_window_core::keyboard_tile::Direction;
    let floating = Rect::new(120, 130, 640, 420);
    let bigger = Rect::new(0, 0, 1200, 800);
    let mut model = WindowModel::new(2);
    model.configure(false, 0);
    model.add(1, floating, 0);
    model.add(2, floating, 0);
    model.snap_to(1, SnapTarget::LeftHalf, WORK, floating, (0, 0));
    model.snap_to(2, SnapTarget::RightHalf, WORK, floating, (0, 0));
    model.refit_output(1, bigger);
    model.refit_output(2, bigger);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(0, 0, 600, 800));
    assert_eq!(
        model.resize_snapped_edge(1, Direction::Right, 100, bigger, |_| (0, 0)),
        Some(2)
    );
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(0, 0, 700, 800));
    assert_eq!(model.get(2).unwrap().frame(), Rect::new(700, 0, 500, 800));
}

#[test]
fn edge_resize_never_moves_a_tile_on_another_output() {
    use flamewm_window_core::keyboard_tile::Direction;
    let floating = Rect::new(120, 130, 640, 420);
    // Output B sits right of output A, so A's right-half seam at x=1000 meets B's left half.
    let output_b = Rect::new(1000, 0, 1000, 700);
    let mut model = WindowModel::new(2);
    model.configure(false, 0);
    model.add(1, floating, 0);
    model.add(2, floating, 0);
    model.snap_to(1, SnapTarget::RightHalf, WORK, floating, (0, 0));
    model.snap_to(2, SnapTarget::LeftHalf, output_b, floating, (0, 0));
    assert_eq!(
        model.resize_snapped_edge(1, Direction::Right, 100, WORK, |_| (0, 0)),
        None
    );
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(500, 0, 500, 700));
    assert_eq!(model.get(2).unwrap().frame(), Rect::new(1000, 0, 500, 700));
}

#[test]
fn snapped_modes_commit_every_shared_edge_and_corner_target() {
    let placements = [
        (SnapTarget::LeftHalf, Rect::new(0, 0, 500, 700)),
        (SnapTarget::RightHalf, Rect::new(500, 0, 500, 700)),
        (SnapTarget::TopHalf, Rect::new(0, 0, 1000, 350)),
        (SnapTarget::BottomHalf, Rect::new(0, 350, 1000, 350)),
        (SnapTarget::TopLeftQuarter, Rect::new(0, 0, 500, 350)),
        (SnapTarget::TopRightQuarter, Rect::new(500, 0, 500, 350)),
        (SnapTarget::BottomLeftQuarter, Rect::new(0, 350, 500, 350)),
        (
            SnapTarget::BottomRightQuarter,
            Rect::new(500, 350, 500, 350),
        ),
    ];
    let floating = Rect::new(120, 130, 640, 420);
    for (target, expected_frame) in placements {
        let mut model = WindowModel::new(1);
        model.configure(true, 0);
        model.add(1, floating, 0);
        model.snap_to(1, target, WORK, floating, (0, 0));
        let window = model.get(1).unwrap();
        assert_eq!(window.mode, Mode::Snapped(target));
        assert_eq!(window.frame(), expected_frame, "{target:?}");
        assert_eq!(
            window.restore, floating,
            "{target:?} keeps floating restore"
        );
    }

    let mut model = WindowModel::new(1);
    model.configure(true, 0);
    model.add(1, floating, 0);
    model.maximize_to(1, WORK, floating);
    assert_eq!(model.get(1).unwrap().mode, Mode::Maximized);
    assert_eq!(model.get(1).unwrap().frame(), WORK);
    assert_eq!(model.get(1).unwrap().restore, floating);
}

#[test]
fn snap_to_tile_keeps_the_exact_tile_and_its_work_area() {
    let floating = Rect::new(120, 130, 640, 420);
    // A stack slot of half height: its canonical target is the top-right quarter's neighbour, but the
    // stored tile must survive as the frame rather than collapsing onto a canonical rect.
    let tile = flamewm_api::Rect::new(400, 300, 400, 300);
    let mut model = WindowModel::new(1);
    model.configure(true, 0);
    model.add(1, floating, 0);
    model.snap_to_tile(
        1,
        SnapTarget::BottomRightQuarter,
        tile,
        WORK,
        floating,
        (0, 0),
    );
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Snapped(SnapTarget::BottomRightQuarter));
    assert_eq!(window.snap_frame, tile);
    assert_eq!(window.snap_tile.map(|(_, stored)| stored), Some(tile));
    assert_eq!(window.restore, floating);
    // A plain snap clears the exact tile again.
    model.snap_to(1, SnapTarget::LeftHalf, WORK, floating, (0, 0));
    assert_eq!(model.get(1).unwrap().snap_tile, None);
}

#[test]
fn snap_preview_and_commit_share_margin_and_titlebar_conversion() {
    let work = Rect::new(0, 0, 1000, 700);
    let floating = Rect::new(120, 130, 640, 420);
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating, 0);
    let preview = model
        .snap_client_geometry(1, SnapTarget::LeftHalf, work, (0, 0))
        .unwrap();
    model.snap_to(1, SnapTarget::LeftHalf, work, floating, (0, 0));
    let window = model.get(1).unwrap();
    assert_eq!(window.rect, preview);
    assert_eq!(window.frame(), Rect::new(2, 2, 497, 696));
    assert_eq!(window.rect.y, 2 + TITLEBAR_HEIGHT);
    assert_eq!(window.rect.h, 696 - TITLEBAR_HEIGHT);
    assert_eq!(window.restore, floating);

    model.configure(false, 2);
    model.snap_to(1, SnapTarget::BottomRightQuarter, work, floating, (0, 0));
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(501, 351, 497, 347));
    assert_eq!(model.get(1).unwrap().rect, model.get(1).unwrap().frame());

    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating, 0);
    let preview = model
        .snap_client_geometry(1, SnapTarget::Maximize, work, (0, 0))
        .unwrap();
    model.maximize_to(1, work, floating);
    assert_eq!(model.get(1).unwrap().rect, preview);
    assert_eq!(model.get(1).unwrap().frame(), Rect::new(2, 2, 996, 696));
}

/// #547: a maximized window cannot be resized from its edges, so its client-edge grips and frame
/// #547: a maximized window cannot be resized from its edges, so its client-edge grips and frame
/// corners must not swallow presses on the client. Restoring the window brings the grips back.
#[test]
fn maximized_window_has_no_resize_grips_on_its_client_edges() {
    fn resizes_at(model: &WindowModel, (x, y): (f64, f64)) -> bool {
        matches!(model.hit(x, y), Some(Hit::Resize(_)))
    }
    let mut model = model_with(&[1]);
    model.configure(true, 2);
    model.toggle_maximize(1, WORK);
    let rect = model.get(1).unwrap().rect;
    let left_edge = (f64::from(rect.x) + 0.5, f64::from(rect.y) + 100.0);
    let bottom_right = (
        f64::from(rect.x + rect.w) - 0.5,
        f64::from(rect.y + rect.h) - 0.5,
    );
    assert!(
        !resizes_at(&model, left_edge),
        "maximized client edge must not resize"
    );
    assert!(
        !resizes_at(&model, bottom_right),
        "maximized client corner must not resize"
    );
    // Restoring moves the window back to its floating rect, so the grip point is recomputed.
    model.toggle_maximize(1, WORK);
    let restored = model.get(1).unwrap().rect;
    let restored_edge = (f64::from(restored.x) + 0.5, f64::from(restored.y) + 100.0);
    assert!(
        resizes_at(&model, restored_edge),
        "restored client edge keeps its resize grip"
    );
}
