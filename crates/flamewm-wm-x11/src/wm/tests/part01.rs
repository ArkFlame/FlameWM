use super::*;

#[test]
fn desktop_configure_is_forced_to_bottom_and_keeps_geometry() {
    let raise_request = ConfigureWindowAux::new()
        .x(0)
        .y(0)
        .width(1350)
        .height(641)
        .sibling(0x0020_0000)
        .stack_mode(StackMode::ABOVE);
    let aux = desktop_stack_policy(raise_request, WindowKind::Desktop);
    assert_eq!(aux.stack_mode, Some(StackMode::BELOW));
    assert_eq!(aux.sibling, None);
    assert_eq!(
        (aux.x, aux.y, aux.width, aux.height),
        (Some(0), Some(0), Some(1350), Some(641))
    );
    // A desktop geometry-only request (no stack mask) still ends at the bottom.
    let geometry_only = ConfigureWindowAux::new().width(1350).height(600);
    assert_eq!(
        desktop_stack_policy(geometry_only, WindowKind::Desktop).stack_mode,
        Some(StackMode::BELOW)
    );
}

#[test]
fn non_desktop_configure_keeps_stack_intent() {
    let request = ConfigureWindowAux::new()
        .sibling(0x0020_0000)
        .stack_mode(StackMode::ABOVE);
    for kind in [
        WindowKind::Normal,
        WindowKind::Utility,
        WindowKind::Dock,
        WindowKind::Popup,
    ] {
        let aux = desktop_stack_policy(request, kind);
        assert_eq!(aux.stack_mode, Some(StackMode::ABOVE), "{kind:?}");
        assert_eq!(aux.sibling, Some(0x0020_0000), "{kind:?}");
    }
}

/// Desktop menus live in a `DropdownMenu` popup window (`WindowKind::Popup`) beside the desktop
/// window. The desktop stays forced below every normal window; the popup keeps its raise above the
/// normal window it sits over, so the menu paints above that window.
#[test]
fn desktop_menu_popup_raise_is_kept_while_the_desktop_stays_below() {
    let normal_window = 0x0040_0001;
    let raise_over_window = ConfigureWindowAux::new()
        .sibling(normal_window)
        .stack_mode(StackMode::ABOVE);
    let popup = desktop_stack_policy(raise_over_window, WindowKind::Popup);
    assert_eq!(popup.stack_mode, Some(StackMode::ABOVE));
    assert_eq!(popup.sibling, Some(normal_window));
    let desktop = desktop_stack_policy(raise_over_window, WindowKind::Desktop);
    assert_eq!(desktop.stack_mode, Some(StackMode::BELOW));
    assert_eq!(desktop.sibling, None);
}

#[test]
fn manage_skips_only_destroyed_window_races_and_every_turn_survives_x_errors() {
    use x11rb::x11_utils::X11Error;
    let error = |kind: ErrorKind| {
        ReplyOrIdError::X11Error(X11Error {
            error_kind: kind,
            error_code: 3,
            sequence: 1,
            bad_value: 0,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: Some("GetProperty"),
        })
    };
    assert!(is_destroyed_window_race(&error(ErrorKind::Window)));
    assert!(is_destroyed_window_race(&error(ErrorKind::Drawable)));
    assert!(is_destroyed_window_race(&error(ErrorKind::Match)));
    assert!(!is_destroyed_window_race(&error(ErrorKind::Access)));
    assert!(!is_destroyed_window_race(&ReplyOrIdError::IdsExhausted));

    let reply = |kind: ErrorKind| {
        ReplyError::X11Error(X11Error {
            error_kind: kind,
            error_code: 3,
            sequence: 1,
            bad_value: 0,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: Some("GetGeometry"),
        })
    };
    assert!(ignore_destroyed_window_race(Err(reply(ErrorKind::Window))).is_ok());
    assert!(ignore_destroyed_window_race(Ok(())).is_ok());
    // One policy with event dispatch: a rejected value is survived, a lost connection is not.
    assert!(ignore_destroyed_window_race(Err(reply(ErrorKind::Value))).is_ok());
    assert!(
        ignore_destroyed_window_race(Err(ReplyError::ConnectionError(
            x11rb::errors::ConnectionError::UnknownError
        )))
        .is_err()
    );
}

#[test]
fn client_moveresize_clamps_client_values_instead_of_wrapping() {
    use super::super::rects::{clamp_i16, clamp_u16};
    // A zero width is rejected by X (BadValue, fatal to the WM); a 0x10000 width wrapped to 0.
    assert_eq!(clamp_u16(0), 1);
    assert_eq!(clamp_u16(0x1_0000), u16::MAX);
    assert_eq!(clamp_i16(0x8000), i16::MAX);
    assert_eq!(clamp_i16(-0x8001), i16::MIN);
}
#[test]
fn focus_reverts_to_pointer_root_so_root_shortcut_grabs_survive_focus_loss() {
    assert_eq!(FOCUS_REVERT_TO, InputFocus::POINTER_ROOT);
}

#[test]
fn wm_class_parse_characterization_trims_and_keeps_empty_tokens() {
    assert_eq!(
        wm_class_owned(b"firefox\0Firefox\0"),
        ("firefox".to_owned(), "Firefox".to_owned())
    );
    assert_eq!(
        wm_class_owned(b" app \0class\0"),
        ("app".to_owned(), "class".to_owned())
    );
    assert_eq!(
        wm_class_owned(b"firefox\0Firefox\0\0\0"),
        ("firefox".to_owned(), "Firefox".to_owned())
    );
    assert_eq!(
        wm_class_owned(b"firefox"),
        ("firefox".to_owned(), String::new())
    );
    assert_eq!(wm_class_owned(b""), (String::new(), String::new()));
    assert_eq!(
        wm_class_owned(b"\xffapp\0Cl\xe9ss\0"),
        ("\u{FFFD}app".to_owned(), "Cl\u{FFFD}ss".to_owned())
    );
}

#[test]
fn catalog_result_requires_matching_client_lifetime_and_full_icon_key() {
    let key = test_icon_key("terminal");
    assert!(icon_completion_matches(42, Some(&key), 42, &key));
    assert!(!icon_completion_matches(43, Some(&key), 42, &key));
    assert!(!icon_completion_matches(
        42,
        Some(&test_icon_key("other")),
        42,
        &key
    ));
    let mut stale_theme = key.clone();
    stale_theme.theme_generation += 1;
    assert!(!icon_completion_matches(42, Some(&stale_theme), 42, &key));
    assert!(!icon_completion_matches(42, None, 42, &key));
}

#[test]
fn deferred_high_icon_work_is_bounded_to_one_current_job_per_client() {
    use flamewm_integrations_linux::icon_service::{IconJob, IconPriority};
    let mut deferred = HashMap::new();
    retain_deferred_icon_job(
        &mut deferred,
        5,
        10,
        IconJob {
            key: test_icon_key("old"),
            priority: IconPriority::High,
        },
    );
    retain_deferred_icon_job(
        &mut deferred,
        5,
        11,
        IconJob {
            key: test_icon_key("new"),
            priority: IconPriority::High,
        },
    );
    assert_eq!(deferred.len(), 1);
    assert_eq!(
        deferred
            .get(&5)
            .map(|(token, job)| (*token, job.key.clone())),
        Some((11, test_icon_key("new")))
    );
}

#[test]
fn local_output_selection_handles_adjacent_vertical_gap_and_spanning_windows() {
    let outputs = vec![
        output(
            "left",
            Rect::new(0, 0, 1000, 800),
            Rect::new(0, 0, 1000, 756),
            true,
        ),
        output(
            "right",
            Rect::new(1000, 0, 1200, 900),
            Rect::new(1000, 0, 1200, 845),
            false,
        ),
        output(
            "above",
            Rect::new(0, -700, 900, 700),
            Rect::new(0, -700, 900, 656),
            false,
        ),
    ];
    assert_eq!(
        select_output_for_rect(&outputs, Rect::new(1100, 40, 100, 100)),
        Some(1)
    );
    assert_eq!(
        select_output_for_rect(&outputs, Rect::new(50, -650, 200, 200)),
        Some(2)
    );
    assert_eq!(
        select_output_for_rect(&outputs, Rect::new(900, 100, 200, 100)),
        Some(1)
    );
    assert_eq!(
        select_output_for_rect(&outputs, Rect::new(2300, 100, 100, 100)),
        Some(0)
    );
}

#[test]
fn cross_output_window_selects_output_containing_centre_for_unequal_layouts() {
    // Horizontal: 1920x1080 left, 1280x720 right offset down by 180.
    let horizontal = vec![
        output(
            "left",
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 0, 1920, 1050),
            true,
        ),
        output(
            "right",
            Rect::new(1920, 180, 1280, 720),
            Rect::new(1920, 180, 1280, 690),
            false,
        ),
    ];
    // 400x300 window straddling x=1920 with centre (2020, 330) on the right output.
    assert_eq!(
        select_output_for_rect(&horizontal, Rect::new(1820, 180, 400, 300)),
        Some(1)
    );
    // Centre (1900, 330) stays on the left output even though the window spills right.
    assert_eq!(
        select_output_for_rect(&horizontal, Rect::new(1700, 180, 400, 300)),
        Some(0)
    );

    // Negative-coordinate: 1280x720 left at x=-1280, 1920x1080 primary right.
    let negative = vec![
        output(
            "left",
            Rect::new(-1280, 0, 1280, 720),
            Rect::new(-1280, 0, 1280, 690),
            false,
        ),
        output(
            "right",
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 0, 1920, 1050),
            true,
        ),
    ];
    assert_eq!(
        select_output_for_rect(&negative, Rect::new(-500, 100, 400, 300)),
        Some(0)
    );
    assert_eq!(
        select_output_for_rect(&negative, Rect::new(-100, 100, 400, 300)),
        Some(1)
    );
    // The selected output's work area (panel strut) is the one used for maximize/snap.
    assert_eq!(
        negative[select_output_for_rect(&negative, Rect::new(-500, 100, 400, 300)).unwrap()]
            .work_area,
        Rect::new(-1280, 0, 1280, 690)
    );
    assert_eq!(
        horizontal[select_output_for_rect(&horizontal, Rect::new(1820, 180, 400, 300)).unwrap()]
            .work_area,
        Rect::new(1920, 180, 1280, 690)
    );
    // Vertical: right output stacked above at negative y.
    let vertical = vec![
        output(
            "below",
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 0, 1920, 1050),
            true,
        ),
        output(
            "above",
            Rect::new(0, -720, 1280, 720),
            Rect::new(0, -720, 1280, 690),
            false,
        ),
    ];
    assert_eq!(
        select_output_for_rect(&vertical, Rect::new(100, -600, 300, 200)),
        Some(1)
    );
    assert_eq!(
        select_output_for_rect(&vertical, Rect::new(100, -200, 300, 400)),
        Some(0)
    );
}

#[test]
fn output_reconciliation_drops_unplugged_and_accepts_replugged_geometry() {
    let mut outputs = vec![output(
        "panel",
        Rect::new(0, 0, 100, 100),
        Rect::new(0, 0, 100, 56),
        true,
    )];
    assert_eq!(
        select_output_for_rect(&outputs, Rect::new(20, 20, 10, 10)),
        Some(0)
    );
    outputs.clear();
    assert_eq!(
        select_output_for_rect(&outputs, Rect::new(20, 20, 10, 10)),
        None
    );
    outputs.push(output(
        "panel",
        Rect::new(0, 0, 100, 100),
        Rect::new(0, 0, 100, 45),
        true,
    ));
    assert_eq!(outputs[0].work_area.height, 45);
}

#[test]
fn next_wait_timeout_is_none_without_pending_deadline() {
    assert_eq!(next_wait_timeout(1_000, None), None);
}

#[test]
fn next_wait_timeout_returns_remaining_time_until_deadline() {
    assert_eq!(
        next_wait_timeout(1_000, Some(1_500)),
        Some(std::time::Duration::from_millis(500))
    );
}

#[test]
fn next_wait_timeout_clamps_past_deadline_to_zero() {
    assert_eq!(
        next_wait_timeout(2_000, Some(1_500)),
        Some(std::time::Duration::ZERO)
    );
    assert_eq!(
        next_wait_timeout(1_500, Some(1_500)),
        Some(std::time::Duration::ZERO)
    );
}

#[test]
fn desktop_publish_echo_and_external_switch_are_distinguished() {
    // Echo of our own _NET_CURRENT_DESKTOP write must not advance the fence.
    assert!(!desktop_change_is_external(Some(2), 2));
    assert!(!desktop_change_is_external(Some(0), 0));
    // A foreign pager/client change must still switch the visible desktop.
    assert!(desktop_change_is_external(Some(1), 2));
    // An unreadable property is external, but cannot select a workspace.
    assert!(desktop_change_is_external(None, 2));
}

#[test]
fn own_workspace_metadata_publish_echo_does_not_bump_workspace_revision() {
    let names = desktop_names_payload(2);
    // Echo of our own publish (count + names) must not advance the fence.
    assert!(!workspace_metadata_is_external(Some(2), &names, 2));
    // A foreign count or name change must still advance the fence.
    assert!(workspace_metadata_is_external(Some(3), &names, 2));
    assert!(workspace_metadata_is_external(Some(2), b"Web\0Mail\0", 2));
    // Unreadable count is treated as external (conservative fence advance).
    assert!(workspace_metadata_is_external(None, &names, 2));
}

#[test]
fn desktop_names_match_agrees_with_payload_builder() {
    for count in 0..=12 {
        let names = desktop_names_payload(count);
        assert!(desktop_names_match(&names, count), "count={count}");
        assert!(!desktop_names_match(&names, count + 1), "count={count}");
    }
    assert!(!desktop_names_match(b"Workspace 1\0Workspace 3\0", 2));
    assert!(!desktop_names_match(b"Workspace 1\0Workspace 2", 2));
    assert!(!desktop_names_match(b"Workspace 1\0", 2));
    assert!(!desktop_names_match(b"Workspace 1\0Workspace 2\0x", 2));
    assert!(desktop_names_match(b"", 0));
}

#[test]
fn workspace_move_maps_only_on_visibility_flips() {
    assert_eq!(frame_visibility_delta(true, false), Some(false));
    assert_eq!(frame_visibility_delta(false, true), Some(true));
    assert_eq!(
        frame_visibility_delta(false, false),
        None,
        "minimized/hidden windows must not produce repeated unmaps"
    );
    assert_eq!(
        frame_visibility_delta(true, true),
        None,
        "sticky and same-workspace windows must not be remapped"
    );
}

#[test]
fn workspace_switch_marks_windows_only_on_visibility_or_focus_change() {
    assert!(!workspace_switch_touches_windows(false, false));
    assert!(workspace_switch_touches_windows(true, false));
    assert!(workspace_switch_touches_windows(false, true));
    assert!(workspace_switch_touches_windows(true, true));
}

#[test]
fn resize_from_left_preserves_right_edge() {
    let original = Rect::new(100, 100, 600, 400);
    let edges = ResizeEdges {
        left: true,
        ..ResizeEdges::default()
    };
    let resized = ResizeEdges::resized_rect(original, edges, 100, 0);
    assert_eq!(resized, Rect::new(200, 100, 500, 400));
}

#[test]
fn resize_enforces_minimum_size() {
    let original = Rect::new(100, 100, 600, 400);
    let edges = ResizeEdges {
        left: true,
        top: true,
        ..ResizeEdges::default()
    };
    let resized = ResizeEdges::resized_rect(original, edges, 1_000, 1_000);
    assert_eq!(resized.width, 160);
    assert_eq!(resized.height, 96);
}

fn wm_class_owned(raw: &[u8]) -> (String, String) {
    let (instance, class) = crate::parse_wm_class(raw);
    (instance.into_owned(), class.into_owned())
}
