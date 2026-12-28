use super::*;

#[test]
fn cursor_kind_covers_eight_directions() {
    use flamewm_render_core::CursorKind;
    let edges = |left, top, right, bottom| ResizeEdges {
        left,
        right,
        top,
        bottom,
    };
    let cases = [
        (
            edges(true, true, false, false),
            CursorKind::ResizeNorthWestSouthEast,
        ),
        (
            edges(false, false, true, true),
            CursorKind::ResizeNorthWestSouthEast,
        ),
        (
            edges(false, true, true, false),
            CursorKind::ResizeNorthEastSouthWest,
        ),
        (
            edges(true, false, false, true),
            CursorKind::ResizeNorthEastSouthWest,
        ),
        (
            edges(true, false, false, false),
            CursorKind::ResizeHorizontal,
        ),
        (
            edges(false, false, true, false),
            CursorKind::ResizeHorizontal,
        ),
        (edges(false, true, false, false), CursorKind::ResizeVertical),
        (edges(false, false, false, true), CursorKind::ResizeVertical),
    ];
    for (e, expected) in cases {
        assert_eq!(e.cursor_kind(), expected);
    }
    assert_eq!(ResizeEdges::default().cursor_kind(), CursorKind::Default);
}

#[test]
fn start_menu_toggle_flag_defaults_to_false() {
    assert!(!WmChangeSet::default().start_menu_toggle);
    let mut changes = WmChangeSet {
        start_menu_toggle: true,
        ..WmChangeSet::default()
    };
    let drained = changes.take();
    assert!(drained.start_menu_toggle);
    assert!(!changes.start_menu_toggle);
}

#[test]
fn super_tap_toggles_exactly_once() {
    let mut tap = SuperTap::default();
    assert_eq!(run_batch(&mut tap, &[("super-press", SUPER_KEY, 100)]), 0);
    assert_eq!(run_batch(&mut tap, &[("super-release", SUPER_KEY, 150)]), 1);
    assert_eq!(tap.commit(), SuperTapOutcome::Idle);
}

#[test]
fn super_autorepeat_pairs_while_held_never_toggle() {
    let mut tap = SuperTap::default();
    assert_eq!(run_batch(&mut tap, &[("super-press", SUPER_KEY, 100)]), 0);
    // Each repeat is a KeyRelease and KeyPress sharing one timestamp.
    for stamp in [200, 225, 250] {
        let batch = [
            ("super-release", SUPER_KEY, stamp),
            ("super-press", SUPER_KEY, stamp),
        ];
        assert_eq!(run_batch(&mut tap, &batch), 0, "repeat at {stamp}");
    }
    // The final real release is the single toggle for the whole hold.
    assert_eq!(run_batch(&mut tap, &[("super-release", SUPER_KEY, 400)]), 1);
}

#[test]
fn super_press_with_no_release_yet_is_a_repeat_not_a_new_tap() {
    let mut tap = SuperTap::default();
    assert_eq!(
        run_batch(
            &mut tap,
            &[
                ("super-press", SUPER_KEY, 100),
                ("super-press", SUPER_KEY, 125),
                ("super-press", SUPER_KEY, 150),
            ],
        ),
        0
    );
    assert_eq!(run_batch(&mut tap, &[("super-release", SUPER_KEY, 175)]), 1);
}

#[test]
fn super_right_chord_never_toggles() {
    let mut tap = SuperTap::default();
    assert_eq!(
        run_batch(
            &mut tap,
            &[
                ("super-press", SUPER_KEY, 100),
                ("other-press", RIGHT_KEY, 120),
                ("super-release", SUPER_KEY, 150),
            ],
        ),
        0
    );
    // The Right key's own autorepeat must not start a tap either.
    assert_eq!(
        run_batch(
            &mut tap,
            &[
                ("other-press", RIGHT_KEY, 200),
                ("other-press", RIGHT_KEY, 225),
            ],
        ),
        0
    );
}

#[test]
fn ctrl_super_right_never_starts_a_tap() {
    // Ctrl is a plain other-key press; Super with Ctrl held is not bare.
    let mut tap = SuperTap::default();
    assert_eq!(
        run_batch(
            &mut tap,
            &[
                ("other-press", 37, 100),
                ("other-press", SUPER_KEY, 110),
                ("other-press", RIGHT_KEY, 120),
                ("other-press", RIGHT_KEY, 150),
            ],
        ),
        0
    );
    assert_eq!(run_batch(&mut tap, &[("super-release", SUPER_KEY, 200)]), 0);
}

#[test]
fn tap_followed_by_other_key_in_same_batch_still_toggles_once() {
    let mut tap = SuperTap::default();
    assert_eq!(
        run_batch(
            &mut tap,
            &[
                ("super-press", SUPER_KEY, 100),
                ("super-release", SUPER_KEY, 150),
                ("other-press", RIGHT_KEY, 160),
            ],
        ),
        1
    );
}

#[test]
fn focus_loss_while_held_cancels_the_tap() {
    let mut tap = SuperTap::default();
    assert_eq!(run_batch(&mut tap, &[("super-press", SUPER_KEY, 100)]), 0);
    tap.focus_lost();
    assert_eq!(run_batch(&mut tap, &[("super-release", SUPER_KEY, 150)]), 0);
}

#[test]
fn focus_loss_after_release_cancels_pending_commit() {
    let mut tap = SuperTap::default();
    assert_eq!(run_batch(&mut tap, &[("super-press", SUPER_KEY, 100)]), 0);
    tap.release_super(SUPER_KEY, 150);
    tap.focus_lost();
    assert_eq!(tap.commit(), SuperTapOutcome::Idle);
}

#[test]
fn two_separate_taps_toggle_twice() {
    let mut tap = SuperTap::default();
    assert_eq!(
        run_batch(
            &mut tap,
            &[
                ("super-press", SUPER_KEY, 100),
                ("super-release", SUPER_KEY, 150),
                ("super-press", SUPER_KEY, 300),
                ("super-release", SUPER_KEY, 350),
            ],
        ),
        2
    );
}

#[test]
fn bare_state_ignores_lock_bits_only() {
    assert!(is_bare_state(0));
    assert!(is_bare_state(0x0002)); // CapsLock
    assert!(is_bare_state(0x0010)); // NumLock
    assert!(!is_bare_state(0x0040)); // Super held as modifier
    assert!(!is_bare_state(0x0004)); // Ctrl
}

#[test]
fn change_set_drains_once_per_turn() {
    let mut changes = WmChangeSet::default();
    assert!(!changes.any());
    changes.windows = true;
    changes.work_area = true;
    let drained = changes.take();
    assert!(drained.windows && drained.work_area);
    assert!(!changes.any());
}

#[test]
fn frame_control_hit_targets_unchanged() {
    use crate::frame::input::frame_control_at;
    use crate::frame::model::FrameControl as EngineControl;
    let titlebar = chrome::TITLEBAR_HEIGHT;
    // Skin chrome: button_width=38, controls tile the right edge.
    // 400-wide frame: min [286,324), max [324,362), close [362,400).
    assert_eq!(
        frame_control_at(400, titlebar, 390),
        Some(EngineControl::Close)
    );
    assert_eq!(
        frame_control_at(400, titlebar, 362),
        Some(EngineControl::Close)
    );
    assert_eq!(
        frame_control_at(400, titlebar, 360),
        Some(EngineControl::MaximizeRestore)
    );
    assert_eq!(
        frame_control_at(400, titlebar, 328),
        Some(EngineControl::MaximizeRestore)
    );
    assert_eq!(
        frame_control_at(400, titlebar, 324),
        Some(EngineControl::MaximizeRestore)
    );
    assert_eq!(
        frame_control_at(400, titlebar, 286),
        Some(EngineControl::Minimize)
    );
    assert_eq!(frame_control_at(400, titlebar, 285), None);
    assert_eq!(frame_control_at(400, titlebar, 100), None);
}

#[test]
fn frame_event_source_prefers_live_registered_child() {
    let mut registry = FrameRegistry::new();
    registry.register(test_frame_resources());
    assert_eq!(resolve_frame_event_source(&registry, 99, 7), 7);
    assert_eq!(resolve_frame_event_source(&registry, 99, 0), 99);
    assert_eq!(resolve_frame_event_source(&registry, 99, 42), 99);
}

#[test]
fn pointer_grab_target_accepts_live_frame_or_input_child() {
    let resources = test_frame_resources();
    assert!(pointer_grab_target(2, resources));
    assert!(pointer_grab_target(7, resources));
    assert!(!pointer_grab_target(99, resources));
}

// CONTRACT-REGRESSION T10: release mapping is total and typed.
// TRIGGER: release policy receives each snap candidate, including None.
// OBSERVABLE RESULT: None is no action, Maximize stays Maximize, and the
// eight half/quarter candidates become their matching engine snaps.
// UNCOVERED GAP: release mapping collapses Maximize and None to Left.
// FAILURE MUTATION: retain a Maximize/None -> Left fallback arm.
// REPRESENTATIVE CASE: the complete release-candidate mapping table.
#[test]
fn t10_release_action_mapping_is_total() {
    use crate::frame::model::SnapTarget as EngineSnapTarget;

    let cases = [
        (SnapTarget::None, ReleaseAction::None),
        (SnapTarget::Maximize, ReleaseAction::Maximize),
        (
            SnapTarget::LeftHalf,
            ReleaseAction::Snap(EngineSnapTarget::Left),
        ),
        (
            SnapTarget::RightHalf,
            ReleaseAction::Snap(EngineSnapTarget::Right),
        ),
        (
            SnapTarget::TopHalf,
            ReleaseAction::Snap(EngineSnapTarget::Top),
        ),
        (
            SnapTarget::BottomHalf,
            ReleaseAction::Snap(EngineSnapTarget::Bottom),
        ),
        (
            SnapTarget::TopLeftQuarter,
            ReleaseAction::Snap(EngineSnapTarget::TopLeft),
        ),
        (
            SnapTarget::TopRightQuarter,
            ReleaseAction::Snap(EngineSnapTarget::TopRight),
        ),
        (
            SnapTarget::BottomLeftQuarter,
            ReleaseAction::Snap(EngineSnapTarget::BottomLeft),
        ),
        (
            SnapTarget::BottomRightQuarter,
            ReleaseAction::Snap(EngineSnapTarget::BottomRight),
        ),
    ];
    let mismatches = cases
        .into_iter()
        .filter_map(|(target, expected)| {
            let actual = release_action(target);
            (actual != expected).then_some((target, expected, actual))
        })
        .collect::<Vec<_>>();
    assert!(
        mismatches.is_empty(),
        "release mapping mismatches: {mismatches:?}"
    );
}

// CONTRACT-REGRESSION T11: an unactivated move cannot snap on release.
// TRIGGER: title press arms Move, then release reaches an edge before any
// activating motion crosses the threshold.
// OBSERVABLE RESULT: release eligibility is None; no Snap action exists.
// UNCOVERED GAP: release_from_move currently treats a pending Move as
// activated and evaluates the edge target anyway.
// FAILURE MUTATION: admit every InteractionSession::Move at release.
// REPRESENTATIVE CASE: floating title press/release with LeftHalf target.
#[test]
fn t11_unactivated_move_release_is_not_snap_eligible() {
    let session = pending_move();
    assert!(matches!(session, InteractionSession::Move(_)));
    assert_eq!(
        observed_release_action(session, PlacementMode::Floating, SnapTarget::LeftHalf),
        ReleaseAction::None
    );
}

#[test]
fn topology_dirty_is_consumed_exactly_once_per_change() {
    // A RandR notification must survive until the runtime consumes it, then clear.
    let mut dirty = TopologyDirty::default();
    assert!(!dirty.take());
    dirty.mark();
    dirty.mark();
    assert!(dirty.take());
    assert!(!dirty.take());
}

#[test]
fn removed_output_rehomes_floating_snapped_and_maximized_clients() {
    let global = Rect::new(0, 0, 1920, 1040);
    let surviving = vec![output(
        "A",
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
        true,
    )];
    // A window on the removed right output is pulled onto the surviving output, keeping 1/4
    // (100 px) visible; it may overflow the primary work area (taskbar band included).
    let floating = rehome_outer(
        PlacementMode::Floating,
        Rect::new(2500, 900, 400, 300),
        &surviving,
        global,
        0,
    );
    assert_eq!(floating, Rect::new(1820, 900, 400, 300));
    let snapped = rehome_outer(
        PlacementMode::Snapped(crate::frame::model::SnapTarget::Right),
        Rect::new(2900, 0, 960, 1040),
        &surviving,
        global,
        0,
    );
    assert_eq!(snapped, Rect::new(960, 0, 960, 1040));
    let maximized = rehome_outer(
        PlacementMode::Maximized,
        Rect::new(2000, 0, 1920, 1040),
        &surviving,
        global,
        0,
    );
    assert_eq!(maximized, Rect::new(0, 0, 1920, 1040));
    let margined = rehome_outer(
        PlacementMode::Maximized,
        Rect::new(2000, 0, 1920, 1040),
        &surviving,
        global,
        2,
    );
    assert_eq!(margined, Rect::new(2, 2, 1916, 1036));
    // Fullscreen fills the surviving output, including its taskbar area.
    let fullscreen = Rect::new(2000, 0, 1920, 1080);
    assert_eq!(
        rehome_outer(PlacementMode::Fullscreen, fullscreen, &surviving, global, 0),
        Rect::new(0, 0, 1920, 1080)
    );
    // A client already inside the surviving layout is untouched.
    let inside = Rect::new(100, 100, 300, 200);
    assert_eq!(
        rehome_outer(PlacementMode::Floating, inside, &surviving, global, 0),
        inside
    );
}

#[test]
fn removed_output_resnaps_snapped_client_to_the_target_quarter() {
    let global = Rect::new(0, 0, 1920, 1040);
    let surviving = vec![output(
        "A",
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
        true,
    )];
    // A quarter-snapped window from a removed output keeps no stale size: it takes the surviving
    // output's bottom-right quarter, as a fresh snap would. Clamping kept 500x400 at (1420, 300).
    let quarter = rehome_outer(
        PlacementMode::Snapped(crate::frame::model::SnapTarget::BottomRight),
        Rect::new(2000, 300, 500, 400),
        &surviving,
        global,
        0,
    );
    assert_eq!(quarter, Rect::new(960, 520, 960, 520));
}
