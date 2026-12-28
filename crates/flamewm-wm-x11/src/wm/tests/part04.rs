use super::*;
use flamewm_window_core::desktop_edge::MouseWorkspaceAxis;

/// An edge transfer is still an ordinary frame move. Exercise the same pure
/// reducer that the live transfer uses so a change to move clamping or effect
/// ordering cannot silently break the arrival position or server-grab safety.
#[test]
fn edge_arrival_reducer_preserves_window_geometry_and_defers_renderer_work() {
    let root = RootRect::new(0, 0, 1920, 1080);
    let start = RootRect::new(1200, 100, 700, 400);
    let placement = PlacementState {
        mode: PlacementMode::Floating,
        current: start,
        floating_restore: start,
        resume: None,
    };
    let mut anchor = MoveAnchor::new(20, 700, 30);
    anchor.activate();
    let mut controller = interaction::build_controller(
        42,
        142,
        placement,
        root,
        root,
        ClientSizeHints::default(),
        FrameExtents::new(31, 1),
        InteractionSession::Move(MoveSession {
            client: 42,
            start_pointer: RootPoint::new(1919, 130),
            start_placement: PlacementSnapshot {
                mode: PlacementMode::Floating,
                rect: start,
            },
            anchor,
            grab_window: 142,
        }),
        std::rc::Rc::new(HashMap::new()),
    );
    let pointer = drag_edge_destination(
        RootPoint::new(1919, 130),
        Rect::new(0, 0, 1920, 1080),
        DragEdge::Right,
        400,
    );
    let entry_x = drag_entry_frame_x(pointer, start.w, DragEdge::Right);
    let synthetic_start = RootPoint::new(pointer.x - (entry_x - start.x), pointer.y);
    if let InteractionSession::Move(ref mut move_session) = controller.session {
        move_session.start_pointer = synthetic_start;
        move_session.start_placement = PlacementSnapshot {
            mode: PlacementMode::Floating,
            rect: start,
        };
    }
    let (next, plan) = interaction::step_owned(controller, FrameEvent::Motion { pointer });
    assert_eq!(
        next.placement.current,
        RootRect::new(entry_x, start.y, start.w, start.h)
    );
    assert!(
        plan.effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::MoveFrameRoot { .. }))
    );
    assert!(
        plan.effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::PaintChrome))
    );
    let (native, repaint) =
        defer_drag_arrival_paint(plan).expect("pure move effects are safe in a server grab");
    assert!(repaint);
    assert!(
        native
            .effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::MoveFrameRoot { .. }))
    );
    assert!(
        native
            .effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::NotifyClientRoot { .. }))
    );
    assert!(
        !native
            .effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::PaintChrome))
    );
}

#[test]
fn vertical_edge_arrival_keeps_pointer_in_titlebar_and_half_frame_visible() {
    let root = RootRect::new(0, 0, 1920, 1080);
    let start = RootRect::new(500, 100, 600, 400);
    let placement = PlacementState {
        mode: PlacementMode::Floating,
        current: start,
        floating_restore: start,
        resume: None,
    };
    let mut anchor = MoveAnchor::new(20, 600, 30);
    anchor.activate();
    let mut controller = interaction::build_controller(
        42,
        142,
        placement,
        root,
        root,
        ClientSizeHints::default(),
        FrameExtents::new(31, 1),
        InteractionSession::Move(MoveSession {
            client: 42,
            start_pointer: RootPoint::new(760, 0),
            start_placement: PlacementSnapshot {
                mode: PlacementMode::Floating,
                rect: start,
            },
            anchor,
            grab_window: 142,
        }),
        std::rc::Rc::new(HashMap::new()),
    );
    let pointer = drag_edge_destination(
        RootPoint::new(760, 0),
        Rect::new(0, 0, 1920, 1080),
        DragEdge::Top,
        start.h,
    );
    let entry_y = drag_entry_frame_y(pointer, DragEdge::Top);
    let synthetic_start = RootPoint::new(pointer.x, pointer.y - (entry_y - start.y));
    if let InteractionSession::Move(ref mut move_session) = controller.session {
        move_session.start_pointer = synthetic_start;
        move_session.start_placement = PlacementSnapshot {
            mode: PlacementMode::Floating,
            rect: start,
        };
    }
    let (next, commit) = interaction::step_owned(controller, FrameEvent::Motion { pointer });
    assert_eq!(
        next.placement.current,
        RootRect::new(start.x, entry_y, start.w, start.h)
    );
    assert!(pointer.y >= entry_y && pointer.y < entry_y + 31);
    assert!(entry_y + start.h / 2 <= root.y + root.h);
    let (native, repaint) = defer_drag_arrival_paint(commit).expect("vertical move native effects");
    assert!(repaint);
    assert!(
        native
            .effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::MoveFrameRoot { .. }))
    );
    assert!(
        !native
            .effects
            .iter()
            .any(|effect| matches!(effect, FrameEffect::PaintChrome))
    );
}

#[test]
fn edge_arrival_rejects_non_move_or_grab_effects_while_server_is_grabbed() {
    let mut plan = interaction::PointerCommit::plan(vec![FrameEffect::PaintChrome]);
    assert_eq!(
        defer_drag_arrival_paint(plan.clone()).map(|(_, paint)| paint),
        Some(true)
    );
    plan.effects.push(FrameEffect::LayoutInput);
    assert!(defer_drag_arrival_paint(plan).is_none());
    assert!(
        defer_drag_arrival_paint(interaction::PointerCommit::plan(vec![FrameEffect::Ungrab]))
            .is_none()
    );
}

#[test]
fn workspace_mouse_cooldowns_are_independent_per_axis() {
    let now = std::time::Instant::now();
    let ms = std::time::Duration::from_millis;
    let mut state = MouseWorkspaceCooldowns::default();
    state.record(MouseWorkspaceAxis::Horizontal, now);
    assert_eq!(DragEdge::Left.axis(), DragEdge::Right.axis());
    assert_eq!(
        state.remaining(MouseWorkspaceAxis::Horizontal, now + ms(100)),
        ms(250)
    );
    assert!(
        state
            .remaining(MouseWorkspaceAxis::Vertical, now + ms(100))
            .is_zero()
    );
    state.record(MouseWorkspaceAxis::Vertical, now + ms(200));
    assert_eq!(
        state.remaining(MouseWorkspaceAxis::Vertical, now + ms(300)),
        ms(250)
    );
    assert_eq!(
        state.remaining(MouseWorkspaceAxis::Horizontal, now + ms(300)),
        ms(50)
    );
}

#[test]
fn workspace_mouse_edge_timer_waits_for_cooldown_without_spinning() {
    let now = std::time::Instant::now();
    let ms = std::time::Duration::from_millis;
    let mut state = MouseWorkspaceCooldowns::default();
    state.record(MouseWorkspaceAxis::Horizontal, now);
    let (pending, _) = drag_edge_ready_at(
        None,
        42,
        DragEdge::Right,
        RootPoint::new(1919, 500),
        now + ms(100),
    );
    assert_eq!(
        drag_edge_wait(pending, state, now + ms(320), None),
        Some(ms(30))
    );
    assert_eq!(
        drag_edge_wait(pending, state, now + ms(500), None),
        Some(ms(0))
    );
}
