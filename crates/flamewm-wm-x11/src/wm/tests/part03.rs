use super::*;

#[test]
fn negative_origin_outputs_clamp_without_unsigned_wrap() {
    let global = Rect::new(0, 0, 1920, 1040);
    let outputs = vec![
        output(
            "L",
            Rect::new(-1920, 0, 1920, 1080),
            Rect::new(-1920, 0, 1920, 1040),
            false,
        ),
        output(
            "P",
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 0, 1920, 1040),
            true,
        ),
        output(
            "T",
            Rect::new(0, -1080, 1920, 1080),
            Rect::new(0, -1080, 1920, 1040),
            false,
        ),
    ];
    // Overlaps the left output with y above its work area: floating windows may overflow the
    // work area, and this one keeps a quarter visible on the outputs, so it is left alone.
    assert_eq!(
        rehome_outer(
            PlacementMode::Floating,
            Rect::new(-1900, -50, 400, 300),
            &outputs,
            global,
            0
        ),
        Rect::new(-1900, -50, 400, 300)
    );
    // Lives entirely on the negative-y output: already inside its work area, unchanged.
    let above = Rect::new(100, -1000, 400, 300);
    assert_eq!(
        rehome_outer(PlacementMode::Floating, above, &outputs, global, 0),
        above
    );
    // Fully outside every output: pulled to the nearest output so 1/4 (100 px) stays visible.
    assert_eq!(
        rehome_outer(
            PlacementMode::Floating,
            Rect::new(-2500, 100, 400, 300),
            &outputs,
            global,
            0
        ),
        Rect::new(-2220, 100, 400, 300)
    );
    // Snapped re-snaps: no output contains the frame, so the primary work area wins and the Left
    // half of it is what a fresh snap would commit (not the lost frame's 400x300 size).
    assert_eq!(
        rehome_outer(
            PlacementMode::Snapped(crate::frame::model::SnapTarget::Left),
            Rect::new(-2500, 100, 400, 300),
            &outputs,
            global,
            0
        ),
        Rect::new(0, 0, 960, 1040)
    );
}

#[test]
fn dock_raise_targets_frame_sibling_above_so_dock_stays_over_focused_normal() {
    let aux = dock_above_frame_aux(0x42);
    assert_eq!(aux.sibling, Some(0x42));
    assert_eq!(aux.stack_mode, Some(StackMode::ABOVE));
}

#[test]
fn grab_reaches_dismissed_counter_static_shape() {
    // Serial-owner static check: switch path must carry the split
    // metadata/current pair plus the renamed counters/spans without
    // touching query_tree or client-list publish.
    let src = WM_SOURCE;
    assert!(src.contains("fn publish_workspace_metadata("));
    assert!(src.contains("fn publish_current_workspace("));
    assert!(src.contains("\"wm.workspace.switch.total\""));
    assert!(src.contains("\"wm.workspace.switch.visibility\""));
    assert!(src.contains("\"wm.workspace.switch.ewmh_current\""));
    assert!(src.contains("\"wm.workspace.switch.shell_publish\""));
    assert!(src.contains("\"wm.workspace.query_tree.count\""));
    assert!(src.contains("NotifyClientRoot"));
    assert!(src.contains("ConfigureClientLocal"));
    assert!(src.contains("ConfigureFrameRoot"));
    assert!(src.contains("with_screen_rect"));
}

#[test]
fn workspace_switch_publishes_before_reporting_a_focus_error() {
    // A focus failure during a switch must not early-return past the publish tail:
    // the focus result is held and returned only after the desktop state is published.
    let src = WM_SOURCE;
    assert!(src.contains("let focus = match target_focus {"));
    assert!(src.contains(
        "self.publish_active()?;\n            workspace_counters().shell_publish.increment();\n        }\n        visibility.map(|_| ())?;\n        settled?;\n        focus\n"
    ));
    assert!(!src.contains(
        "            self.focus(window)?;\n        }\n        if workspace_switch_touches_windows"
    ));
}

#[test]
fn workspace_left_right_stay_inside_the_current_row() {
    // Four workspaces read 1 2 / 3 4: the row edge is a no-op, never a row jump.
    assert_eq!(
        workspace_shortcut_target(0, 4, ACTION_WORKSPACE_RIGHT, false),
        Some(1)
    );
    assert_eq!(
        workspace_shortcut_target(1, 4, ACTION_WORKSPACE_RIGHT, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(1, 4, ACTION_WORKSPACE_LEFT, false),
        Some(0)
    );
    assert_eq!(
        workspace_shortcut_target(0, 4, ACTION_WORKSPACE_LEFT, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(2, 4, ACTION_WORKSPACE_RIGHT, false),
        Some(3)
    );
    assert_eq!(
        workspace_shortcut_target(2, 4, ACTION_WORKSPACE_LEFT, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(3, 4, ACTION_WORKSPACE_RIGHT, false),
        None
    );
    // Six workspaces read 1 2 3 / 4 5 6 with the same same-row rule.
    assert_eq!(
        workspace_shortcut_target(0, 6, ACTION_WORKSPACE_RIGHT, false),
        Some(1)
    );
    assert_eq!(
        workspace_shortcut_target(2, 6, ACTION_WORKSPACE_RIGHT, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(5, 6, ACTION_WORKSPACE_LEFT, false),
        Some(4)
    );
    assert_eq!(
        workspace_shortcut_target(3, 6, ACTION_WORKSPACE_LEFT, false),
        None
    );
}

#[test]
fn workspace_up_down_switch_rows_without_wrap() {
    // Four workspaces 1 2 / 3 4: down from 1 lands on 3, never on 2.
    assert_eq!(
        workspace_shortcut_target(0, 4, ACTION_WORKSPACE_DOWN, false),
        Some(2)
    );
    assert_eq!(
        workspace_shortcut_target(2, 4, ACTION_WORKSPACE_UP, false),
        Some(0)
    );
    assert_eq!(
        workspace_shortcut_target(0, 4, ACTION_WORKSPACE_UP, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(2, 4, ACTION_WORKSPACE_DOWN, false),
        None
    );
    // Six workspaces 1 2 3 / 4 5 6: down from 3 (index 2) lands on 6 (index 5).
    assert_eq!(
        workspace_shortcut_target(2, 6, ACTION_WORKSPACE_DOWN, false),
        Some(5)
    );
    assert_eq!(
        workspace_shortcut_target(5, 6, ACTION_WORKSPACE_UP, false),
        Some(2)
    );
    // Odd tail: five workspaces 1 2 3 / 4 5 hold no cell under 3.
    assert_eq!(
        workspace_shortcut_target(2, 5, ACTION_WORKSPACE_DOWN, false),
        None
    );
    // Vertical-only topologies: one workspace has no neighbour, a pair moves down/up only.
    assert_eq!(
        workspace_shortcut_target(0, 1, ACTION_WORKSPACE_DOWN, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(0, 1, ACTION_WORKSPACE_RIGHT, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(0, 1, ACTION_WORKSPACE_LEFT, false),
        None
    );
    assert_eq!(
        workspace_shortcut_target(0, 2, ACTION_WORKSPACE_DOWN, false),
        Some(1)
    );
    assert_eq!(
        workspace_shortcut_target(1, 2, ACTION_WORKSPACE_UP, false),
        Some(0)
    );
    assert_eq!(
        workspace_shortcut_target(0, 2, ACTION_WORKSPACE_RIGHT, false),
        None
    );
}

#[test]
fn workspace_shortcuts_wrap_at_grid_edges_when_enabled() {
    // Two workspaces are one column: left and right alternate, and so do up and down.
    assert_eq!(
        workspace_shortcut_target(1, 2, ACTION_WORKSPACE_RIGHT, true),
        Some(0)
    );
    assert_eq!(
        workspace_shortcut_target(0, 2, ACTION_WORKSPACE_LEFT, true),
        Some(1)
    );
    assert_eq!(
        workspace_shortcut_target(1, 2, ACTION_WORKSPACE_DOWN, true),
        Some(0)
    );
    // Four workspaces 1 2 / 3 4: the row edge wraps to the other cell of the same row.
    assert_eq!(
        workspace_shortcut_target(1, 4, ACTION_WORKSPACE_RIGHT, true),
        Some(0)
    );
    assert_eq!(
        workspace_shortcut_target(2, 4, ACTION_WORKSPACE_LEFT, true),
        Some(3)
    );
    // Up from the top row wraps to the bottom cell of its column.
    assert_eq!(
        workspace_shortcut_target(0, 4, ACTION_WORKSPACE_UP, true),
        Some(2)
    );
    // Single workspace: nothing to wrap to.
    assert_eq!(
        workspace_shortcut_target(0, 1, ACTION_WORKSPACE_RIGHT, true),
        None
    );
}

#[test]
fn workspace_shortcut_actions_pin_their_grid_direction() {
    assert_eq!(
        flamewm_api::shortcuts::workspace_direction(ACTION_WORKSPACE_LEFT),
        Some(flamewm_api::workspace::GridDirection::Left)
    );
    assert_eq!(
        flamewm_api::shortcuts::workspace_direction(ACTION_WORKSPACE_RIGHT),
        Some(flamewm_api::workspace::GridDirection::Right)
    );
    assert_eq!(
        flamewm_api::shortcuts::workspace_direction(ACTION_WORKSPACE_UP),
        Some(flamewm_api::workspace::GridDirection::Up)
    );
    assert_eq!(
        flamewm_api::shortcuts::workspace_direction(ACTION_WORKSPACE_DOWN),
        Some(flamewm_api::workspace::GridDirection::Down)
    );
    // The window close shortcut must never resolve to a workspace target.
    assert_eq!(
        workspace_shortcut_target(0, 4, ACTION_WINDOW_CLOSE, true),
        None
    );
    // An out-of-range current workspace is a no-op rather than a panic.
    assert_eq!(
        workspace_shortcut_target(9, 4, ACTION_WORKSPACE_LEFT, true),
        None
    );
}

#[test]
fn desktop_publish_exposes_the_two_row_grid() {
    let screen = Rect::new(0, 0, 1920, 1080);
    // Six workspaces 1 2 3 / 4 5 6 occupy three columns of two rows.
    assert_eq!(publish::desktop_geometry_payload(6, screen), [5760, 2160]);
    assert_eq!(
        publish::desktop_viewport_payload(6, screen),
        vec![0, 0, 1920, 0, 3840, 0, 0, 1080, 1920, 1080, 3840, 1080]
    );
    // Four workspaces 1 2 / 3 4 use two columns; the odd tail of five keeps its own cell.
    assert_eq!(publish::desktop_geometry_payload(4, screen), [3840, 2160]);
    assert_eq!(
        publish::desktop_viewport_payload(4, screen),
        vec![0, 0, 1920, 0, 0, 1080, 1920, 1080]
    );
    assert_eq!(publish::desktop_geometry_payload(5, screen), [5760, 2160]);
    assert_eq!(
        publish::desktop_viewport_payload(5, screen),
        vec![0, 0, 1920, 0, 3840, 0, 0, 1080, 1920, 1080]
    );
}

#[test]
fn drag_edge_wraps_both_directions_and_warps_opposite_at_same_y() {
    let root = Rect::new(0, 0, 1920, 1080);
    assert_eq!(
        drag_edge_at(RootPoint::new(0, 400), root),
        Some(DragEdge::Left)
    );
    assert_eq!(
        drag_edge_at(RootPoint::new(1919, 400), root),
        Some(DragEdge::Right)
    );
    assert_eq!(drag_edge_at(RootPoint::new(960, 400), root), None);
    assert_eq!(drag_edge_target(0, 4, DragEdge::Left), Some(1));
    assert_eq!(drag_edge_target(3, 4, DragEdge::Right), Some(2));
    assert_eq!(drag_edge_target(0, 1, DragEdge::Right), None);
    // Six workspaces are 1 2 3 / 4 5 6. Both edges wrap *inside* that row.
    assert_eq!(drag_edge_target(2, 6, DragEdge::Right), Some(0));
    assert_eq!(drag_edge_target(3, 6, DragEdge::Left), Some(5));
    assert_eq!(drag_edge_target(4, 6, DragEdge::Left), Some(3));
    assert_eq!(drag_edge_target(4, 6, DragEdge::Right), Some(5));
    // Five workspaces are 1 2 3 / 4 5; never jump from 5 to row 1.
    assert_eq!(drag_edge_target(4, 5, DragEdge::Right), Some(3));
    assert_eq!(drag_edge_target(3, 5, DragEdge::Left), Some(4));
    // A one-cell lower row has no mouse-edge destination, preventing self-switch.
    assert_eq!(drag_edge_target(2, 3, DragEdge::Right), None);
    assert_eq!(drag_edge_target(2, 3, DragEdge::Left), None);
    assert_eq!(
        drag_edge_destination(RootPoint::new(1919, 400), root, DragEdge::Right, 400),
        RootPoint::new(24, 400)
    );
    assert_eq!(
        drag_edge_destination(RootPoint::new(0, 400), root, DragEdge::Left, 400),
        RootPoint::new(1895, 400)
    );
    assert_eq!(
        drag_edge_at(RootPoint::new(960, 0), root),
        Some(DragEdge::Top)
    );
    assert_eq!(
        drag_edge_at(RootPoint::new(960, 1079), root),
        Some(DragEdge::Bottom)
    );
    assert_eq!(
        drag_edge_at(RootPoint::new(0, 0), root),
        Some(DragEdge::Left)
    );
    assert_eq!(
        drag_edge_at(RootPoint::new(1919, 1079), root),
        Some(DragEdge::Right)
    );
    assert_eq!(drag_edge_at(RootPoint::new(1920, 400), root), None);
    assert_eq!(drag_edge_target(0, 6, DragEdge::Bottom), Some(3));
    assert_eq!(drag_edge_target(2, 6, DragEdge::Bottom), Some(5));
    assert_eq!(drag_edge_target(5, 6, DragEdge::Bottom), Some(2));
    assert_eq!(drag_edge_target(3, 6, DragEdge::Top), Some(0));
    assert_eq!(drag_edge_target(2, 5, DragEdge::Bottom), None);
    assert_eq!(drag_edge_target(0, 1, DragEdge::Top), None);
    assert_eq!(drag_edge_target(0, 2, DragEdge::Bottom), Some(1));
    let from_bottom = drag_edge_destination(RootPoint::new(960, 1079), root, DragEdge::Bottom, 400);
    assert_eq!(from_bottom, RootPoint::new(960, 24));
    assert_eq!(drag_entry_frame_y(from_bottom, DragEdge::Bottom), 8);
    let from_top = drag_edge_destination(RootPoint::new(960, 0), root, DragEdge::Top, 400);
    assert_eq!(from_top, RootPoint::new(960, 895));
    assert_eq!(drag_entry_frame_y(from_top, DragEdge::Top), 879);
    assert!(root.bottom() - drag_entry_frame_y(from_top, DragEdge::Top) >= 400 / 2);
    assert_eq!(DragEdge::Top.axis(), DragEdge::Bottom.axis());
    assert_ne!(DragEdge::Right.axis(), DragEdge::Top.axis());
}

#[test]
fn drag_edge_requires_same_active_move_dwell_and_resets_on_direction_change() {
    let now = std::time::Instant::now();
    let ms = std::time::Duration::from_millis;
    // The pointer stays still here, so only the side and timing decide the dwell.
    let at = RootPoint::new(1919, 500);
    let (pending, ready) = drag_edge_ready_at(None, 42, DragEdge::Right, at, now);
    assert!(!ready);
    assert_eq!(
        drag_edge_wait(pending, MouseWorkspaceCooldowns::default(), now, None),
        Some(ms(75))
    );
    assert_eq!(
        drag_edge_wait(
            pending,
            MouseWorkspaceCooldowns::default(),
            now + ms(35),
            Some(ms(400))
        ),
        Some(ms(40))
    );
    assert_eq!(
        drag_edge_wait(
            pending,
            MouseWorkspaceCooldowns::default(),
            now + ms(35),
            Some(ms(20))
        ),
        Some(ms(20))
    );
    let (pending, ready) = drag_edge_ready_at(pending, 42, DragEdge::Right, at, now + ms(74));
    assert!(!ready);
    let (_, ready) = drag_edge_ready_at(pending, 42, DragEdge::Right, at, now + ms(75));
    assert!(
        ready,
        "no additional motion event is needed when the timer expires"
    );
    let (pending, ready) = drag_edge_ready_at(pending, 42, DragEdge::Left, at, now + ms(76));
    assert!(!ready);
    let (_, ready) = drag_edge_ready_at(pending, 42, DragEdge::Left, at, now + ms(151));
    assert!(ready);
    let (vertical, ready) = drag_edge_ready_at(pending, 42, DragEdge::Bottom, at, now + ms(152));
    assert!(!ready, "changing axis must restart edge dwell");
    let (_, ready) = drag_edge_ready_at(vertical, 42, DragEdge::Bottom, at, now + ms(227));
    assert!(ready);
    let (pending, ready) = drag_edge_ready_at(None, 99, DragEdge::Right, at, now);
    assert!(!ready);
    assert_eq!(
        drag_edge_wait(pending, MouseWorkspaceCooldowns::default(), now, None),
        Some(ms(75))
    );
    assert_eq!(
        drag_edge_wait(None, MouseWorkspaceCooldowns::default(), now, None),
        None
    );
}

#[test]
fn drag_edge_respects_negative_root_origin_and_rebases_titlebar_grip() {
    let root = Rect::new(-1280, 40, 1280, 900);
    assert_eq!(
        drag_edge_at(RootPoint::new(-1279, 240), root),
        Some(DragEdge::Left)
    );
    assert_eq!(
        drag_edge_at(RootPoint::new(-1, 240), root),
        Some(DragEdge::Right)
    );
    assert_eq!(
        drag_edge_destination(RootPoint::new(-1, 240), root, DragEdge::Right, 400),
        RootPoint::new(-1256, 240)
    );
    let dest = drag_edge_destination(
        RootPoint::new(1919, 240),
        Rect::new(0, 0, 1920, 1080),
        DragEdge::Right,
        400,
    );
    assert_eq!(drag_entry_frame_x(dest, 700, DragEdge::Right), 8);
    let dest = drag_edge_destination(
        RootPoint::new(0, 240),
        Rect::new(0, 0, 1920, 1080),
        DragEdge::Left,
        400,
    );
    assert_eq!(drag_entry_frame_x(dest, 700, DragEdge::Left), 1211);
    assert_eq!(
        drag_entry_frame_x(RootPoint::new(24, 240), 40, DragEdge::Right),
        8
    );
    assert_eq!(
        drag_entry_frame_x(RootPoint::new(1895, 240), 40, DragEdge::Left),
        1871
    );
}
