use super::*;

const OUT_A: &str = "DP-1";
const OUT_B: &str = "DP-2";
const RECT_A: Rect = Rect::new(0, 0, 1920, 1080);
const RECT_B: Rect = Rect::new(1920, 0, 1280, 1024);

fn floating() -> Rect {
    Rect::new(120, 130, 640, 420)
}

#[test]
fn request_on_named_output_fills_that_output_and_records_owner() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    assert!(model.set_fullscreen_on(1, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Fullscreen);
    assert_eq!(window.rect, RECT_B);
    assert_eq!(window.fullscreen_phase, FullscreenPhase::Pending);
    assert_eq!(window.fullscreen_owner.as_deref(), Some(OUT_B));
    assert!(window.fullscreen_advertised());
    assert_eq!(model.fullscreen_owner_on(OUT_B, 0), Some(1));
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), None);
}

#[test]
fn fullscreen_on_one_output_does_not_touch_another_outputs_window() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.add(2, Rect::new(200, 200, 640, 420), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    let before = model.get(1).unwrap().clone();
    model.set_fullscreen_on(2, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested);
    assert_eq!(model.get(1), Some(&before));
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), Some(1));
    assert_eq!(model.fullscreen_owner_on(OUT_B, 0), Some(2));
}

#[test]
fn fullscreen_on_another_workspace_does_not_own_the_current_output() {
    let mut model = WindowModel::new(2);
    model.add(1, floating(), 1);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert_eq!(model.current_workspace(), 0);
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), None);
    assert_eq!(model.fullscreen_owner_on(OUT_A, 1), Some(1));
}

#[test]
fn topmost_fullscreen_window_owns_a_shared_output() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.add(2, Rect::new(200, 200, 640, 420), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    model.set_fullscreen_on(2, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), Some(2));
}

#[test]
fn asked_fullscreen_is_sticky_and_not_set_by_the_model_alone() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    assert!(!model.get(1).unwrap().asked_fullscreen());
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(
        !model.get(1).unwrap().asked_fullscreen(),
        "only a client request marks it"
    );
    model.note_fullscreen_requested(1);
    assert!(model.get(1).unwrap().asked_fullscreen());
    model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested);
    assert!(
        model.get(1).unwrap().asked_fullscreen(),
        "leaving fullscreen keeps the record"
    );
}

#[test]
fn unfullscreen_restores_the_exact_placement_it_left() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.toggle_maximize(1, WORK);
    let maximized = model.get(1).unwrap().clone();
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Maximized);
    assert_eq!(window.rect, maximized.rect);
    assert_eq!(window.frame(), maximized.frame());
    assert_eq!(window.fullscreen_phase, FullscreenPhase::RestorePending);
    assert_eq!(window.fullscreen_owner, None);
    model.settle_fullscreen(1);
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::Windowed
    );
}

#[test]
fn moving_a_fullscreen_window_leaves_no_fullscreen_residue() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.toggle_maximize(1, WORK);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    let moved = Rect::new(260, 90, 640, 420);
    model.commit_move(1, moved);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(window.rect, moved);
    assert_eq!(window.restore, moved);
    assert_eq!(window.fullscreen_phase, FullscreenPhase::Windowed);
    assert_eq!(window.fullscreen_owner, None);
    assert_eq!(window.fullscreen_intent, FullscreenIntent::Requested);
    assert_eq!(window.fullscreen_restore_mode, Mode::Normal);
    assert!(!window.fullscreen_advertised());
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), None);

    // A later fullscreen cycle must not bring back the maximize the drag left behind.
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested);
    assert_eq!(model.get(1).unwrap().mode, Mode::Normal);
    assert_eq!(model.get(1).unwrap().rect, moved);
}

#[test]
fn borderless_covers_the_output_without_advertising_fullscreen() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Borderless));
    let window = model.get(1).unwrap();
    // A cover is a floating placement, not a fullscreen one: `Normal` keeps it movable and
    // resizable, and the detached flag keeps the band (and its gap) off.
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(window.rect, RECT_A);
    assert!(window.borderless_detached());
    assert!(!window.decorated(), "no band or gap around a cover");
    assert!(!window.fullscreen_advertised());
    assert_eq!(
        model.fullscreen_windows().count(),
        0,
        "never a scanout candidate"
    );

    // The same placement upgraded to a real request is a change: the client must now be told.
    assert!(model.set_fullscreen_on(1, None, RECT_A, true, FullscreenIntent::Requested));
    assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);
    assert!(model.get(1).unwrap().fullscreen_advertised());
    assert!(!model.set_fullscreen_on(1, None, RECT_A, true, FullscreenIntent::Requested));
}

#[test]
fn borderless_cover_is_movable_and_resizable() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Borderless);
    model.nudge(1, D::Right);
    assert_eq!(
        model.get(1).unwrap().rect,
        Rect::new(RECT_A.x + 40, RECT_A.y, RECT_A.w, RECT_A.h)
    );
    model.resize_step(1, true);
    assert_eq!(model.get(1).unwrap().rect.w, RECT_A.w + 40);
    assert!(
        model.get(1).unwrap().borderless_detached(),
        "a moved cover stays borderless"
    );
}

#[test]
fn leaving_a_borderless_cover_restores_the_floating_placement() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Borderless);
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(window.rect, floating());
    assert!(!window.borderless_detached());
    assert_eq!(window.fullscreen_intent, FullscreenIntent::Requested);
}

#[test]
fn zero_sized_output_is_refused_and_keeps_the_last_valid_placement() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    let degenerate = Rect::new(0, 0, 0, 0);
    assert!(!model.set_fullscreen_on(
        1,
        Some(OUT_B),
        degenerate,
        true,
        FullscreenIntent::Requested
    ));
    let window = model.get(1).unwrap();
    assert_eq!(window.rect, RECT_A);
    assert_eq!(window.fullscreen_owner.as_deref(), Some(OUT_A));
}

#[test]
fn losing_the_owning_output_suspends_and_keeps_the_last_valid_rect() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested);
    model.settle_fullscreen(1);
    model.retain_work_areas(&[OUT_A.to_owned()]);
    let window = model.get(1).unwrap();
    assert_eq!(window.fullscreen_phase, FullscreenPhase::Suspended);
    assert_eq!(window.rect, RECT_B);
    assert_eq!(model.fullscreen_owner_on(OUT_B, 0), None);
    assert_eq!(model.suspended_fullscreen_on(OUT_B), vec![1]);

    // The output returns: re-requesting it restates the placement and leaves suspension.
    assert!(model.set_fullscreen_on(1, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested));
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::Pending
    );
    assert_eq!(model.suspended_fullscreen_on(OUT_B).len(), 0);
    assert_eq!(model.fullscreen_owner_on(OUT_B, 0), Some(1));
}

#[test]
fn pending_becomes_effective_on_settle_and_leaving_becomes_windowed() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::Pending
    );
    model.settle_fullscreen(1);
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::Effective
    );
    model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested);
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::RestorePending
    );
    model.settle_fullscreen(1);
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::Windowed
    );
}

#[test]
fn a_windowed_window_is_never_suspended_by_an_output_loss() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.retain_work_areas(&[]);
    assert_eq!(
        model.get(1).unwrap().fullscreen_phase,
        FullscreenPhase::Windowed
    );
    assert_eq!(model.suspended_fullscreen_on(OUT_A).len(), 0);
}

#[test]
fn super_grab_detaches_fullscreen_into_a_centred_borderless_window() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    assert!(model.get(1).unwrap().decorated());
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);

    assert!(model.detach_fullscreen_borderless(1, (960, 540)));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(
        window.rect,
        Rect::new(640, 330, 640, 420),
        "restore size under the cursor"
    );
    assert_eq!(window.restore, window.rect);
    assert!(window.borderless_detached());
    assert!(!window.decorated(), "no band while detached");
    assert_eq!(
        window.frame(),
        window.rect,
        "no outline frame grows around it"
    );
    assert_eq!(window.fullscreen_phase, FullscreenPhase::Windowed);
    assert_eq!(window.fullscreen_owner, None);
    assert_eq!(window.fullscreen_intent, FullscreenIntent::Requested);
    assert!(!window.fullscreen_advertised());
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), None);
    assert_eq!(model.fullscreen_windows().count(), 0);
}

#[test]
fn detached_window_is_clamped_into_the_output_it_left() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(model.detach_fullscreen_borderless(1, (5, 5)));
    assert_eq!(model.get(1).unwrap().rect, Rect::new(0, 0, 640, 420));
}

#[test]
fn detach_ignores_windows_that_are_not_fullscreen() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    let before = model.get(1).unwrap().clone();
    assert!(!model.detach_fullscreen_borderless(1, (960, 540)));
    assert_eq!(model.get(1), Some(&before));
    assert!(!before.detached_borderless);
}

#[test]
fn requesting_fullscreen_again_after_detach_restores_the_decorated_placement() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(model.detach_fullscreen_borderless(1, (960, 540)));
    let detached = model.get(1).unwrap().rect;

    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested));
    assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);
    assert!(!model.get(1).unwrap().borderless_detached());
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(
        window.rect, detached,
        "exit restores the detached placement exactly"
    );
    assert!(
        window.decorated(),
        "a fullscreen round trip ends decorated, not borderless"
    );
}

#[test]
fn minimised_or_off_workspace_fullscreen_windows_do_not_cover_the_screen() {
    let mut model = WindowModel::new(2);
    model.add(1, floating(), 0);
    model.add(2, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    model.set_fullscreen_on(2, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested);
    assert_eq!(model.fullscreen_windows().count(), 2);

    model.minimize(1);
    assert_eq!(
        model.fullscreen_windows().map(|w| w.id).collect::<Vec<_>>(),
        vec![2]
    );

    assert!(model.switch_workspace(1));
    assert_eq!(
        model.fullscreen_windows().count(),
        0,
        "other workspace is not visible"
    );
}

#[test]
fn maximize_and_snap_clear_the_detached_borderless_flag() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(model.detach_fullscreen_borderless(1, (960, 540)));

    model.toggle_maximize(1, RECT_A);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Maximized);
    assert!(!window.detached_borderless);

    // Back to Normal: the window must come back decorated, not borderless.
    model.toggle_maximize(1, RECT_A);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert!(!window.borderless_detached());
    assert!(window.decorated());
}

#[test]
fn snapping_a_detached_window_clears_the_borderless_flag() {
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(model.detach_fullscreen_borderless(1, (960, 540)));
    let floating_rect = model.get(1).unwrap().rect;

    model.snap_to(1, SnapTarget::LeftHalf, RECT_A, floating_rect, (0, 0));
    let window = model.get(1).unwrap();
    assert!(!window.detached_borderless);
    assert!(!window.borderless_detached());
}

#[test]
fn inferred_cover_round_trip_restores_borderless_cover() {
    // An inferred cover (also the X11 implied-cover path) entered fullscreen with Alt+Return and left
    // with Alt+Return must come back as the same borderless cover: no band, still movable.
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Borderless));
    assert!(model.get(1).unwrap().borderless_cover());

    // Alt+Return in: a real fullscreen request on the cover.
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested));
    assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);
    assert!(model.get(1).unwrap().fullscreen_restore_borderless);

    // Alt+Return out: the cover returns at its cover rect, band-free.
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Normal);
    assert_eq!(window.rect, RECT_A);
    assert!(window.borderless_detached());
    assert!(window.borderless_cover());
    assert!(
        !window.decorated(),
        "exit from a cover must not draw a band"
    );
    assert!(!window.fullscreen_restore_borderless);

    // Second Alt+Return cycle behaves the same way.
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested));
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert!(window.borderless_cover());
    assert!(!window.decorated());
    assert_eq!(window.rect, RECT_A);
}

#[test]
fn cover_round_trip_ignores_pre_cover_snapped_rect() {
    // A cover built over a snapped window must not return to the snapped rect on Alt+Return out.
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.snap_to(1, SnapTarget::LeftHalf, RECT_A, floating(), (0, 0));
    let snapped = model.get(1).unwrap().clone();
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Borderless));
    assert!(model.get(1).unwrap().borderless_cover());

    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested));
    assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert!(window.borderless_cover());
    assert!(!window.decorated());
    assert_eq!(window.rect, RECT_A);
    assert_ne!(window.rect, snapped.rect);
}

#[test]
fn super_detached_round_trip_ends_decorated_not_borderless() {
    // A Super-detached window is not a cover: its fullscreen round trip ends decorated.
    let mut model = WindowModel::new(1);
    model.configure(true, 2);
    model.add(1, floating(), 0);
    model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested);
    assert!(model.detach_fullscreen_borderless(1, (960, 540)));
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested));
    assert!(!model.get(1).unwrap().fullscreen_restore_borderless);
    assert!(model.set_fullscreen_on(1, None, RECT_A, false, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert!(!window.borderless_detached());
    assert!(window.decorated());
}

/// A fullscreen window moved to another output (its rect follows the move, the mode stays) is covered
/// again on that output by a request naming it: the owner and the rect move with it, and a repeat is a
/// no-op.
#[test]
fn fullscreen_moved_to_another_output_is_covered_there_on_request() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    assert!(model.set_fullscreen_on(1, Some(OUT_A), RECT_A, true, FullscreenIntent::Requested));

    model.set_outer_rect(1, Rect::new(2000, 100, 640, 420));
    assert_eq!(model.get(1).unwrap().mode, Mode::Fullscreen);

    assert!(model.set_fullscreen_on(1, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested));
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Fullscreen);
    assert_eq!(window.rect, RECT_B);
    assert_eq!(window.fullscreen_owner.as_deref(), Some(OUT_B));
    assert_eq!(model.fullscreen_owner_on(OUT_A, 0), None);
    assert_eq!(model.fullscreen_owner_on(OUT_B, 0), Some(1));
    assert!(!model.set_fullscreen_on(1, Some(OUT_B), RECT_B, true, FullscreenIntent::Requested));
}

/// A maximized window moved to another output keeps the maximize mode; refitting it into the new work
/// area lays it out there instead of restoring the floating placement.
#[test]
fn maximized_moved_to_another_output_is_laid_out_in_the_new_work_area() {
    let mut model = WindowModel::new(1);
    model.add(1, floating(), 0);
    model.toggle_maximize(1, RECT_A);
    model.set_outer_rect(1, Rect::new(2000, 100, 640, 420));

    let work_b = Rect::new(1920, 0, 1280, 1000);
    model.refit_output(1, work_b);
    let window = model.get(1).unwrap();
    assert_eq!(window.mode, Mode::Maximized);
    assert_eq!(window.work, Some(work_b));
    assert!(
        window.rect.x >= work_b.x && window.rect.x + window.rect.w <= work_b.x + work_b.w,
        "maximized rect {:?} must sit inside the new work area",
        window.rect
    );
}
