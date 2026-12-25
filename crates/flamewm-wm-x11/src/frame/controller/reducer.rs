//! Frame-controller reducer: one event in, one changeset and effect list out.
use super::*;

/// Pure reducer: one event -> (next state, native effect plan).
/// Borrowing convenience over [`reduce_owned`]; clones the state once.
#[must_use]
pub fn reduce(state: &ControllerState, event: FrameEvent) -> (ControllerState, Vec<FrameEffect>) {
    reduce_owned(state.clone(), event)
}

/// Pure reducer on owned state: consumes the previous state and returns the
/// next one without cloning the registry or outputs.
#[must_use]
pub fn reduce_owned(
    mut state: ControllerState,
    event: FrameEvent,
) -> (ControllerState, Vec<FrameEffect>) {
    match event {
        FrameEvent::Press { source, pointer } => {
            let target = target_for_xid(&state.registry, state.client, source);
            if !matches!(target.region, FrameRegion::TitleDrag) {
                state.last_title_click = None;
            }
            match target.region {
                FrameRegion::TitleDrag => {
                    let (start_mode, start_rect) = match state.placement.mode {
                        // Fullscreen has no titlebar, but the WM's modifier-drag also
                        // enters here. Detach only after the normal move threshold.
                        PlacementMode::Fullscreen
                        | PlacementMode::Maximized
                        | PlacementMode::Snapped(_) => {
                            // Re-anchor the floating restore rect to the visible frame.
                            let visible_anchor = move_anchor(
                                pointer,
                                state.placement.current,
                                state.extents.titlebar_h,
                            );
                            (
                                PlacementMode::Floating,
                                fit_restore_rect(
                                    maximized_restore_rect(
                                        state.placement.floating_restore,
                                        pointer,
                                        visible_anchor.frac_num,
                                        visible_anchor.frac_den,
                                        pointer.y.saturating_sub(state.placement.current.y),
                                        state.extents.titlebar_h,
                                    ),
                                    state.work_area,
                                ),
                            )
                        }
                        PlacementMode::Floating => {
                            (PlacementMode::Floating, state.placement.current)
                        }
                    };
                    if state.placement.mode == PlacementMode::Fullscreen {
                        state.last_title_click = None;
                    }
                    let anchor = move_anchor(pointer, start_rect, state.extents.titlebar_h);
                    state.pre_activation_placement = None;
                    state.session.begin_move(MoveSession {
                        client: state.client,
                        start_pointer: pointer,
                        start_placement: PlacementSnapshot {
                            mode: start_mode,
                            rect: start_rect,
                        },
                        anchor,
                        grab_window: state.grab,
                    });
                    let effects = vec![FrameEffect::Grab {
                        window: state.grab,
                        cursor: CursorKind::Default,
                    }];
                    (state, effects)
                }
                FrameRegion::Resize(edges) => {
                    if matches!(
                        state.placement.mode,
                        PlacementMode::Maximized | PlacementMode::Fullscreen
                    ) {
                        return (state, vec![FrameEffect::Noop]);
                    }
                    state.session.begin_resize(ResizeSession {
                        client: state.client,
                        start_pointer: pointer,
                        start_placement: PlacementSnapshot {
                            mode: state.placement.mode,
                            rect: state.placement.current,
                        },
                        edges,
                        grab_window: state.grab,
                    });
                    let effects = vec![FrameEffect::Grab {
                        window: state.grab,
                        cursor: cursor_for_region(FrameRegion::Resize(edges)),
                    }];
                    (state, effects)
                }
                FrameRegion::Control(control) => {
                    state.session.begin_control(ControlPressSession::new(
                        state.client,
                        control,
                        state.grab,
                    ));
                    let effects = vec![
                        FrameEffect::Grab {
                            window: state.grab,
                            cursor: cursor_for_region(FrameRegion::Control(control)),
                        },
                        FrameEffect::PaintChrome,
                    ];
                    (state, effects)
                }
                FrameRegion::Client => (state, vec![FrameEffect::Noop]),
            }
        }
        FrameEvent::Motion { pointer } => match state.session {
            InteractionSession::Move(m) => move_step(state, m, pointer, false),
            InteractionSession::Resize(r) => resize_step(state, r, pointer, false),
            InteractionSession::ControlPress(_) | InteractionSession::Idle => {
                (state, vec![FrameEffect::Noop])
            }
        },
        FrameEvent::Release { pointer, time_ms } => match state.session {
            InteractionSession::Move(m) => {
                // Only a release beyond the double-click slop is a drag. Inside it a touchpad tap
                // is a click, even when the move activated: the activated move is undone first, and
                // a release that completes a double click still wins.
                let dragged =
                    m.anchor.is_carried() || !within_title_click_slop(m.start_pointer, pointer);
                if dragged && !title_double_click_completes(&state, pointer, time_ms) {
                    let contents = state.contents_while_dragging;
                    let (mut next, effects) = move_step(state, m, pointer, true);
                    next.session = InteractionSession::Idle;
                    next.last_title_click = None;
                    next.pre_activation_placement = None;
                    // Move is position-only: no layout/paint/shape, just MoveFrameRoot + notify.
                    return (next, release_tail(contents, effects));
                }
                let activated = m.anchor.is_activated().then_some(m.start_placement);
                let (mut state, mut effects) = match activated {
                    Some(start) => {
                        let contents = state.contents_while_dragging;
                        let (state, mut effects) = undo_move_activation(state, start);
                        if !contents {
                            effects.insert(0, FrameEffect::DragOutline { rect: None });
                        }
                        (state, effects)
                    }
                    None => (state, Vec::new()),
                };
                // A modifier click on a fullscreen client is never a titlebar click.
                if state.placement.mode == PlacementMode::Fullscreen {
                    state.session = InteractionSession::Idle;
                    state.last_title_click = None;
                    effects.push(FrameEffect::Ungrab);
                    return (state, effects);
                }
                let (next, click) = title_click_release(state, pointer, time_ms);
                effects.extend(click);
                (next, effects)
            }
            InteractionSession::Resize(r) => {
                let contents = state.contents_while_dragging;
                let (mut next, effects) = resize_step(state, r, pointer, true);
                next.session = InteractionSession::Idle;
                (next, release_tail(contents, effects))
            }
            InteractionSession::ControlPress(c) => {
                state.session = InteractionSession::Idle;
                if !c.armed {
                    return (state, vec![FrameEffect::Ungrab, FrameEffect::PaintChrome]);
                }
                match c.control {
                    FrameControl::MaximizeRestore => {
                        let (mut out, effects) = toggle_max(state);
                        out.session = InteractionSession::Idle;
                        (
                            out,
                            std::iter::once(FrameEffect::Ungrab)
                                .chain(effects)
                                .collect(),
                        )
                    }
                    FrameControl::Minimize | FrameControl::Close => {
                        (state, vec![FrameEffect::Ungrab, FrameEffect::PaintChrome])
                    }
                }
            }
            InteractionSession::Idle => (state, vec![FrameEffect::Noop]),
        },
        FrameEvent::Enter => {
            if matches!(state.session, InteractionSession::ControlPress(_)) {
                state.session.control_enter();
                (state, vec![FrameEffect::PaintChrome])
            } else {
                (state, vec![FrameEffect::Noop])
            }
        }
        FrameEvent::Leave => {
            if matches!(state.session, InteractionSession::ControlPress(_)) {
                state.session.control_leave();
                (state, vec![FrameEffect::PaintChrome])
            } else {
                (state, vec![FrameEffect::Noop])
            }
        }
        #[cfg(test)]
        FrameEvent::ClientConfigureRequest { root_origin, size } => {
            let req = request(
                &state,
                GeometryReason::ClientConfigure,
                PlacementSnapshot {
                    mode: state.placement.mode,
                    rect: state.placement.current,
                },
                (0, 0),
                ResizeEdges::none(),
            );
            let plan = plan_client_configure(&req, root_origin, size);
            if plan.noop {
                return (state, vec![FrameEffect::Noop]);
            }
            state.placement.current = plan.frame;
            let mut effects = configure_effects(plan.frame, state.extents);
            effects.extend([
                FrameEffect::LayoutInput,
                FrameEffect::PaintChrome,
                FrameEffect::ApplyShape,
            ]);
            (state, effects)
        }
        FrameEvent::SnapTile { tile } => {
            let rect = state.layout_rect(tile);
            state.placement.current = rect;
            let mut effects = configure_effects(rect, state.extents);
            effects.extend([
                FrameEffect::LayoutInput,
                FrameEffect::PaintChrome,
                FrameEffect::ApplyShape,
            ]);
            (state, effects)
        }
        FrameEvent::Snap { target, work_area } => {
            // The zone's output owns the snapped frame from here on.
            state.work_area = work_area;
            let rect = state.layout_rect(snap_rect(work_area, target));
            state.session = InteractionSession::Idle;
            if state.placement.mode == PlacementMode::Floating {
                state.placement.resume = Some(PlacementSnapshot {
                    mode: PlacementMode::Floating,
                    rect: state.placement.floating_restore,
                });
            } else {
                state.placement.resume = Some(PlacementSnapshot {
                    mode: state.placement.mode,
                    rect: state.placement.current,
                });
            }
            state.placement.mode = PlacementMode::Snapped(target);
            state.placement.current = rect;
            // Final geometry first, Ungrab last.
            let mut effects = configure_effects(rect, state.extents);
            effects.extend([
                FrameEffect::LayoutInput,
                FrameEffect::PaintChrome,
                FrameEffect::ApplyShape,
                FrameEffect::SnapPreview {
                    target: Some(target),
                },
            ]);
            effects.push(FrameEffect::Ungrab);
            (state, effects)
        }
        FrameEvent::Maximize { work_area } => {
            if state.placement.mode == PlacementMode::Fullscreen {
                return (state, vec![FrameEffect::Noop]);
            }
            state.work_area = work_area;
            let rect = state.layout_rect(work_area);
            if state.placement.mode != PlacementMode::Maximized {
                return toggle_placement(state, PlacementMode::Maximized, rect);
            }
            if state.placement.current == rect {
                return (state, vec![FrameEffect::Noop]);
            }
            state.placement.current = rect;
            let effects = full_configure(rect, state.extents);
            (state, effects)
        }
        FrameEvent::ToggleMax => toggle_max(state),
        FrameEvent::ToggleFullscreen => toggle_fullscreen(state),
        FrameEvent::Cancel => {
            if state.session.is_idle() {
                (state, vec![FrameEffect::Noop])
            } else {
                let contents = state.contents_while_dragging;
                // An activated move may have replaced the placement or the native frame: undo it.
                let activated = match state.session {
                    InteractionSession::Move(m) if m.anchor.is_activated() => {
                        Some(m.start_placement)
                    }
                    _ => None,
                };
                let (mut state, mut effects) = match activated {
                    Some(start) => undo_move_activation(state, start),
                    None => (state, Vec::new()),
                };
                state.session.cancel();
                effects.extend([
                    FrameEffect::Ungrab,
                    FrameEffect::SnapPreview { target: None },
                ]);
                if !contents {
                    effects.insert(0, FrameEffect::DragOutline { rect: None });
                }
                (state, effects)
            }
        }
    }
}

/// Reusable-buffer variant of [`reduce_owned`] for the pointer motion hot path.
///
/// `out` is cleared and filled with exactly the effects [`reduce_owned`] would return; its
/// heap capacity is retained across calls, so a steady-state move motion reuses one
/// allocation instead of allocating a fresh `Vec` per `MotionNotify`. Resize/control/idle
/// motion and every non-motion event delegate to [`reduce_owned`] and move its plan into
/// `out`, so effects, ordering, and pixels are unchanged. Step 1 of the hot-path plan:
/// callers still use [`reduce_owned`]; wiring one long-lived buffer into `Wm` is step 2.
#[cfg(test)]
#[must_use]
pub fn reduce_owned_into(
    state: ControllerState,
    event: FrameEvent,
    out: &mut Vec<FrameEffect>,
) -> ControllerState {
    if let FrameEvent::Motion { pointer } = event
        && let InteractionSession::Move(session) = state.session
    {
        return move_step_into(state, session, pointer, false, out);
    }
    let (next, effects) = reduce_owned(state, event);
    *out = effects;
    next
}

/// Whether `pointer` stays inside the title double-click distance from a previous click.
pub(super) fn within_title_click_slop(previous: RootPoint, pointer: RootPoint) -> bool {
    let dx = i64::from(pointer.x) - i64::from(previous.x);
    let dy = i64::from(pointer.y) - i64::from(previous.y);
    dx * dx + dy * dy <= TITLE_DOUBLE_CLICK_SLOP_PX * TITLE_DOUBLE_CLICK_SLOP_PX
}

/// Whether `pointer` completes a title double click with the pending first click.
fn title_double_click_completes(state: &ControllerState, pointer: RootPoint, time_ms: u32) -> bool {
    state.last_title_click.is_some_and(|prev| {
        let elapsed = time_ms.wrapping_sub(prev.time_ms);
        prev.client == state.client
            && elapsed <= crate::pointer_input::double_click_ms()
            && within_title_click_slop(prev.pointer, pointer)
    })
}

/// Title release inside the double-click slop. Second such release from the
/// same client within the window (same slop) toggles maximize; otherwise it
/// is recorded as the pending first click.
pub(super) fn title_click_release(
    mut state: ControllerState,
    pointer: RootPoint,
    time_ms: u32,
) -> (ControllerState, Vec<FrameEffect>) {
    state.session = InteractionSession::Idle;
    let completes = title_double_click_completes(&state, pointer, time_ms);
    if !completes {
        state.last_title_click = Some(TitleClick {
            client: state.client,
            time_ms,
            pointer,
        });
        return (state, vec![FrameEffect::Ungrab]);
    }
    state.last_title_click = None;
    match state.title_double_click {
        super::super::title_action::TitleDoubleClick::Maximize => toggle_max(state),
        super::super::title_action::TitleDoubleClick::Off => (state, vec![FrameEffect::Ungrab]),
    }
}

/// Undoes what an activated move changed, for a move that ends as a click or a cancel. The
/// placement goes back to the one it replaced, and the native frame follows it again. The
/// outline is the caller's to hide.
fn undo_move_activation(
    mut state: ControllerState,
    start: PlacementSnapshot,
) -> (ControllerState, Vec<FrameEffect>) {
    if let Some(before) = state.pre_activation_placement.take() {
        // Leaving a tiled or fullscreen placement reconfigured the frame at activation.
        state.placement = before;
        let extents = if before.mode == PlacementMode::Fullscreen {
            FrameExtents::new(0, 0)
        } else {
            state.extents
        };
        let effects = full_configure(before.current, extents);
        return (state, effects);
    }
    // A floating move only moved the stored rect while the frame stayed still (outline mode);
    // live content mode also moved the native frame.
    let mut effects = Vec::new();
    if state.placement.current != start.rect {
        state.placement.current = start.rect;
        state.placement.floating_restore = start.rect;
        if state.contents_while_dragging {
            move_effects_into(&mut effects, start.rect, state.extents);
        }
    }
    (state, effects)
}

/// Enter `mode` at `rect`, or return to the resume snapshot when already in it.
pub(super) fn toggle_placement(
    mut state: ControllerState,
    mode: PlacementMode,
    rect: RootRect,
) -> (ControllerState, Vec<FrameEffect>) {
    state.session = InteractionSession::Idle;
    if state.placement.mode == mode {
        let snap = state.placement.resume.unwrap_or(PlacementSnapshot {
            mode: PlacementMode::Floating,
            rect: state.placement.floating_restore,
        });
        state.placement.mode = snap.mode;
        // A floating restore never leaves the work area, whatever it was saved from.
        state.placement.current = if snap.mode == PlacementMode::Floating {
            fit_restore_rect(snap.rect, state.work_area)
        } else {
            snap.rect
        };
        state.placement.resume = None;
    } else {
        state.placement.resume = Some(PlacementSnapshot {
            mode: state.placement.mode,
            rect: state.placement.current,
        });
        if state.placement.mode == PlacementMode::Floating {
            state.placement.floating_restore = state.placement.current;
        }
        state.placement.mode = mode;
        state.placement.current = rect;
    }
    let mut effects = full_configure(state.placement.current, state.extents);
    effects.push(FrameEffect::Ungrab);
    (state, effects)
}

pub(super) fn toggle_max(state: ControllerState) -> (ControllerState, Vec<FrameEffect>) {
    let work_area = state.layout_rect(state.work_area);
    toggle_placement(state, PlacementMode::Maximized, work_area)
}

pub(super) fn toggle_fullscreen(mut state: ControllerState) -> (ControllerState, Vec<FrameEffect>) {
    // Fullscreen covers the whole output, panels and docks included, as KWin's FullScreenArea does:
    // a game gets the full screen and no dock is left over it. The output rect is `screen_rect`.
    let output = state.screen_rect;
    // Entering fullscreen drops the chrome inset the caller computed for the old mode, so the
    // client covers its whole output. Leaving keeps the caller's decoration extents.
    if state.placement.mode != PlacementMode::Fullscreen {
        state.extents = FrameExtents::new(0, 0);
    }
    toggle_placement(state, PlacementMode::Fullscreen, output)
}

#[cfg(test)]
mod reusable_buffer_reducer_tests {
    use super::*;
    use crate::frame::controller::tests::{floating_state, motion, press};

    fn moved() -> ControllerState {
        reduce(&floating_state(), press(1, 150, 120)).0
    }

    /// Step 1 equivalence: the reusable-buffer motion reducer matches the allocating
    /// reducer exactly (effects and next state) and retains capacity across events.
    #[test]
    fn move_motion_into_matches_allocating_reducer() {
        for (x, y) in [(200, 170), (150, 120), (400, 300), (1950, 1100)] {
            let (expected_next, expected_effects) = reduce(&moved(), motion(x, y));
            let mut out = Vec::new();
            let next = reduce_owned_into(moved(), motion(x, y), &mut out);
            assert_eq!(next.placement, expected_next.placement);
            assert_eq!(next.session, expected_next.session);
            assert_eq!(out, expected_effects);
            let capacity = out.capacity();
            let next = reduce_owned_into(moved(), motion(x, y), &mut out);
            assert_eq!(next.placement, expected_next.placement);
            assert_eq!(next.session, expected_next.session);
            assert_eq!(out.capacity(), capacity);
        }
    }

    #[test]
    fn non_move_event_into_matches_allocating_reducer() {
        let mut out = Vec::new();
        let (expected_next, expected_effects) = reduce(&floating_state(), press(3, 10, 10));
        let next = reduce_owned_into(floating_state(), press(3, 10, 10), &mut out);
        assert_eq!(next.placement, expected_next.placement);
        assert_eq!(next.session, expected_next.session);
        assert_eq!(out, expected_effects);
    }
}
