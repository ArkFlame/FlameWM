use super::*;
use flamewm_window_core::desktop_edge::Area;
use x11rb::protocol::xproto::NotifyMode;

/// Root pointer state from one `QueryPointer` in `tick_edge_drag`, reused by the second tick of
/// the same loop turn. `pending_since` ties it to one pending edge dwell.
#[derive(Clone, Copy, Debug)]
pub(super) struct EdgeSample {
    pending_since: std::time::Instant,
    same_screen: bool,
    button1: bool,
    pointer: RootPoint,
}

/// Whether the second edge tick must query the server. A held sample on the same edge is reused
/// only when no event was drained since it was taken: any pointer change would have arrived as one.
pub(super) fn edge_tick_needs_query(drained_events: usize, edge_active: bool) -> bool {
    drained_events > 0 || !edge_active
}

/// Whether a button release is routed into the pointer state machine. With a session running,
/// only the button that began it ends it: a right-click during a left-button move, or a left
/// release during a right-drag resize, must not. Without a session only the primary button counts.
pub(super) fn release_routes_to_session(
    session_active: bool,
    session_button: u8,
    released: u8,
) -> bool {
    if session_active {
        released == session_button
    } else {
        released == BUTTON_PRIMARY
    }
}

/// Whether a Meta+button press may start a move. One pointer grab serves one session: while one
/// runs, a second press must not overwrite `session_button`, which decides which release ends it.
pub(super) fn meta_move_may_start(session_active: bool) -> bool {
    !session_active
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn handle_enter(&mut self, event: EnterNotifyEvent) -> Result<(), ReplyError> {
        let source = resolve_frame_event_source(&self.registry, event.event, event.child);
        let Some(client_id) = self.client_for(source) else {
            return Ok(());
        };
        // Passive observers only: Enter/Motion-to-idle-session repaint paths
        // must not reconfigure native input children, or each Enter =>
        // ConfigureNotify => Enter feedback loop sustains a motion storm.
        // Focus/hover state updates stay; layout stays frozen.
        // A pointer warp during an active drag may enter a *different*
        // window. Do not let focus-follows-mouse steal focus from the window
        // we are carrying between workspaces. Ignore passive enters until
        // the pointer interaction completes, regardless of the event client.
        if self.session_client().is_some() {
            return Ok(());
        }
        // Default is click-to-focus: pointer entry (title bar included) only focuses when the user
        // opted in with focusFollowsMouse. Grab-mode crossings (a menu or a drag holds the
        // pointer) are not a request to focus the window under it; icewm filters the same way
        // in `wmframe.cc` `handleCrossing`.
        if event.mode == NotifyMode::NORMAL && crate::live_settings::focus_follows_mouse() {
            self.focus_hover(client_id)?;
        }
        let _ = self.reduce_and_execute(client_id, FrameEvent::Enter);
        Ok(())
    }

    pub(super) fn handle_leave(&mut self, event: LeaveNotifyEvent) -> Result<(), ReplyError> {
        let source = resolve_frame_event_source(&self.registry, event.event, event.child);
        let Some(client_id) = self.client_for(source) else {
            return Ok(());
        };
        if self.is_session_active(client_id) {
            return Ok(());
        }
        let _ = self.reduce_and_execute(client_id, FrameEvent::Leave);
        let cleared = self
            .clients
            .get_mut(&client_id)
            .is_some_and(ManagedClient::clear_hover);
        // Repaint only when a control was actually highlighted: leave fires on every child
        // crossing, and an unpainted leave keeps the chrome pixels unchanged.
        if cleared {
            self.paint_chrome(client_id)?;
        }
        Ok(())
    }

    pub(super) fn handle_button_press(
        &mut self,
        event: ButtonPressEvent,
    ) -> Result<(), ReplyError> {
        self.end_keyboard_grab(None)?;
        self.focus_guard
            .note_user_activity(std::time::Instant::now(), event.time);
        if self.clients.contains_key(&event.event) {
            return self.handle_client_press(event);
        }
        let target = resolve_frame_event_source(&self.registry, event.event, event.child);
        if let Some(client) = self.client_for(target) {
            self.cancel_open_for(client)?;
        }
        if event.detail != BUTTON_PRIMARY {
            if let Some(session) = self
                .client_for(target)
                .and_then(|client| self.sessions.get_mut(&client))
            {
                session.last_title_click = None;
            }
            return Ok(());
        }
        self.edge_drag = None;
        self.session_button = BUTTON_PRIMARY;
        // Same event window as `target` above; the registry walk resolved it once already.
        let source = target;
        let Some(client_id) = self.client_for(source) else {
            return Ok(());
        };
        self.focus(client_id)?;
        let root = self.screen().root;
        self.snap_preview.prepare(self.conn, root);
        // Route press through controller reduce(); execute FrameEffects diff-aware.
        let pointer = RootPoint::new(i32::from(event.root_x), i32::from(event.root_y));
        let event = FrameEvent::Press { source, pointer };
        let pre = self.session_of(client_id);
        let region = self
            .registry
            .lookup_by_xid(source)
            .map_or(FrameRegion::Client, |target| target.region);
        if let FrameRegion::Resize(_) = region {
            self.resize_probe = Some(ResizeProbe {
                client: client_id,
                source,
                region,
                start_pointer: pointer,
                last_pointer: pointer,
                effect_seen: false,
                native_first: None,
                native_last: None,
            });
            if let Some(probe) = self.resize_probe.as_ref() {
                emit_resize_probe("press", "first", probe, Some(pointer), pre, None);
            }
        }
        emit_pointer_trace(
            flamewm_debug::WM_FRAME_EVENT_DISPATCH,
            "button_press",
            client_id,
            source,
            Some(region),
            event,
            pre,
            None,
            None,
            self.clients
                .get(&client_id)
                .map(|state| state.placement.mode),
            None,
            None,
            None,
        );
        let _ = self.reduce_and_execute(client_id, event);
        Ok(())
    }

    /// Corner for a modifier-drag resize: the pointer's quadrant inside `outer` picks the
    /// corner, so the edge that moves is the one nearest the grab point. Directions match
    /// `resize_edges_for_direction` (0 top-left, 2 top-right, 4 bottom-right, 6 bottom-left).
    fn meta_resize_direction(outer: crate::geometry::Rect, pointer: RootPoint) -> u32 {
        let left = pointer.x < outer.x + outer.width as i32 / 2;
        let top = pointer.y < outer.y + outer.height as i32 / 2;
        match (top, left) {
            (true, true) => 0,
            (true, false) => 2,
            (false, false) => 4,
            (false, true) => 6,
        }
    }

    /// Press inside a managed client (sync passive grab). Focus/raise when needed, then
    /// always release the frozen pointer so the client receives the press.
    pub(super) fn handle_client_press(
        &mut self,
        event: ButtonPressEvent,
    ) -> Result<(), ReplyError> {
        let client = event.event;
        if drag_modifier::is_meta_resize_press(
            event.detail,
            u16::from(event.state),
            self.config.drag_modifier.mask(),
        ) && let Some(outer) = self.clients.get(&client).map(|state| state.outer)
        {
            let pointer = RootPoint::new(i32::from(event.root_x), i32::from(event.root_y));
            let direction = Self::meta_resize_direction(outer, pointer);
            // Consume the frozen press as the Meta-move path does, then reuse the
            // edge-handle resize reducer; the handles are mapped for client-drawn frames too.
            self.conn.allow_events(Allow::ASYNC_POINTER, event.time)?;
            self.begin_client_moveresize(client, pointer, direction, event.detail)?;
            return Ok(());
        }
        if drag_modifier::is_meta_move_press(
            event.detail,
            u16::from(event.state),
            self.config.drag_modifier.mask(),
        ) && let Some(resources) = self.registry.lookup_by_client(client)
        {
            self.super_tap.press_other();
            // The sync passive grab froze this physical click. Consume it
            // before any fallible focus request: an early `?` must never
            // leave the pointer frozen. Then use the exact same move
            // controller and pointer capture as title dragging.
            self.conn.allow_events(Allow::ASYNC_POINTER, event.time)?;
            if !meta_move_may_start(self.session_client().is_some()) {
                return Ok(());
            }
            self.session_button = event.detail;
            self.focus(client)?;
            let pointer = RootPoint::new(i32::from(event.root_x), i32::from(event.root_y));
            self.reduce_and_execute(
                client,
                FrameEvent::Press {
                    source: resources.title_drag,
                    pointer,
                },
            )?;
            return Ok(());
        }
        if let Some(session) = self.sessions.get_mut(&client) {
            session.last_title_click = None;
        }
        let under_fullscreen = self.clients.iter().any(|(id, state)| {
            *id != client && state.is_fullscreen() && state.visible_on(self.current_workspace)
        });
        let focus = match press_focus_action(self.active, client, event.detail, under_fullscreen) {
            PressFocus::Focus => self.focus(client),
            PressFocus::Reassert => self.reassert_input_focus(client),
            PressFocus::Skip => Ok(()),
        };
        self.conn.allow_events(Allow::REPLAY_POINTER, event.time)?;
        focus
    }

    pub(super) fn handle_button_release(
        &mut self,
        event: ButtonReleaseEvent,
    ) -> Result<(), ReplyError> {
        let session = self.session_client();
        if !release_routes_to_session(session.is_some(), self.session_button, event.detail) {
            return Ok(());
        }
        // Route release through controller reduce(); control clicks execute here.
        let source = resolve_frame_event_source(&self.registry, event.event, event.child);
        let Some(client_id) = session.or_else(|| self.client_for(source)) else {
            return Ok(());
        };
        let pointer = RootPoint::new(i32::from(event.root_x), i32::from(event.root_y));
        // Snapshot the release origin BEFORE the reducer runs: the release
        // reducer always idles the session, so post-reducer reads cannot tell
        // Move from resize/control-terminal origins.
        let release_move =
            self.sessions
                .get(&client_id)
                .and_then(|session| match session.session {
                    InteractionSession::Move(move_session) => Some(move_session),
                    _ => None,
                });
        let release_from_move = release_move.is_some();
        let release_from_resize = self
            .sessions
            .get(&client_id)
            .is_some_and(|session| matches!(session.session, InteractionSession::Resize(_)));
        let (was_control, control) =
            match self.sessions.get(&client_id).map(|session| session.session) {
                Some(InteractionSession::ControlPress(session)) => {
                    // The pointer is grabbed on the interaction capture window, so X can
                    // report no child (or a stale child)
                    // on release. Resolve the released region from root coordinates
                    // against the frame's current geometry and chrome.
                    let released_on = self.frame_pointer_region(client_id, pointer);
                    (true, session.fires_on(released_on))
                }
                _ => (false, None),
            };
        if matches!(control, Some(FrameControl::MaximizeRestore)) {
            // The controller would toggle and move the frame during this release, before any
            // overlay can capture it. Only end the press here, then run the animated toggle.
            self.reduce_and_execute(client_id, FrameEvent::Cancel)?;
            move_counters().record_toggle_max();
            self.toggle_maximize(client_id)?;
            return Ok(());
        }
        if was_control && control.is_none() {
            // Released off the pressed control: disarm the press so the reducer's release ends
            // it with no action. Enter and Leave never reach the reducer during a press.
            self.reduce_and_execute(client_id, FrameEvent::Leave)?;
        }
        let mode_before = self.clients.get(&client_id).map(|s| s.placement.mode);
        // A keyboard or pager switch leaves the held frame on its source desktop. Transfer it
        // only after the physical release, while the move controller still identifies it.
        if let Some(state) = self.clients.get(&client_id)
            && !state.sticky
            && let Some(target) = flamewm_window_core::desktop_edge::release_workspace(
                state.workspace,
                self.current_workspace,
                release_move.is_some_and(|m| m.anchor.is_activated()),
            )
        {
            self.move_to_workspace(client_id, target)?;
            self.focus(client_id)?;
        }
        // A layout zone wins over the free move: end the drag without moving the frame to the
        // pointer first, then apply only the layout.
        if release_from_move {
            let fallback = self
                .clients
                .get(&client_id)
                .map_or(self.work_area(), |s| s.outer);
            // The motion path gives a neighbouring desktop edge priority over the zones: a release
            // there never snaps (the window stays free, or crosses on the dwell).
            let (target, zone_work) = if self.desktop_edge_neighbour(pointer).is_some() {
                (SnapTarget::None, fallback)
            } else {
                self.snap_zone_at(event.root_x, event.root_y, fallback)
            };
            let action = release_action_for_move(release_move, mode_before, target);
            if action != ReleaseAction::None {
                self.reduce_and_execute(client_id, FrameEvent::Cancel)?;
                self.edge_drag = None;
                move_counters().record_snap_target(snap_target_bits(target));
                match action {
                    ReleaseAction::None => {}
                    ReleaseAction::Maximize => {
                        if self.clients.get(&client_id).is_some_and(|state| {
                            state.is_floating() && self.work_area_for_rect(state.outer) == zone_work
                        }) {
                            return self.toggle_maximize(client_id);
                        }
                        self.reduce_and_execute(
                            client_id,
                            FrameEvent::Maximize {
                                work_area: to_root_rect(zone_work),
                            },
                        )?;
                        self.mark_windows();
                        self.publish_window_state(client_id)?;
                    }
                    ReleaseAction::Snap(target) => {
                        let work_area = to_root_rect(zone_work);
                        self.reduce_and_execute(client_id, FrameEvent::Snap { target, work_area })?;
                        self.mark_windows();
                        self.publish_window_state(client_id)?;
                    }
                }
                return Ok(());
            }
        }
        let _ = self.reduce_and_execute(
            client_id,
            FrameEvent::Release {
                pointer,
                time_ms: event.time,
            },
        );
        self.edge_drag = None;
        if release_from_move {
            self.snap_preview.hide(self.conn);
        }
        let mode_after = self.clients.get(&client_id).map(|s| s.placement.mode);
        let drag_active = release_move.is_some_and(|m| m.anchor.is_activated());
        if release_from_move && !drag_active && mode_before != mode_after {
            // Title double-click toggled maximize in the reducer: publish state.
            move_counters().record_toggle_max();
            self.mark_windows();
            self.publish_window_state(client_id)?;
            return Ok(());
        }
        if let Some(control) = control {
            match control {
                FrameControl::Close => self.request_close(client_id)?,
                FrameControl::MaximizeRestore => {
                    move_counters().record_toggle_max();
                    self.mark_windows();
                    self.publish_window_state(client_id)?;
                }
                FrameControl::Minimize => self.minimize(client_id)?,
            }
            return Ok(());
        }
        if was_control {
            return Ok(());
        }
        // Move-release policy: only a Move session may evaluate/commit a
        // release action. Resize/control-terminal releases never reach this
        // path.
        if !release_from_move {
            if release_from_resize {
                // CONTRACT-REGRESSION: resize release never evaluates snap.
                // OBSERVABLE: bounded counter appears in the move summary.
                move_counters().record_resize_snap_blocked();
            }
            return Ok(());
        }
        Ok(())
    }

    pub(super) fn handle_motion(&mut self, event: MotionNotifyEvent) -> Result<(), ReplyError> {
        self.probe_motion_entry(&event);
        // Root points during active session; route through controller reduce().
        // One registry walk serves source, trace region and hover: a high-refresh
        // pointer stream otherwise repeats the same hash lookups three times.
        // The deepest registered input child owns the region: during a grab the
        // pointer's child is reported on the grab window, while an idle motion is
        // delivered to the child itself with no child under it.
        let (source, target) = match self.registry.lookup_by_xid(event.child) {
            Some(hit) => (event.child, Some(hit)),
            None => (event.event, self.registry.lookup_by_xid(event.event)),
        };
        let client_id = self.session_client().or_else(|| {
            if let Some(hit) = target {
                Some(hit.client)
            } else if self.clients.contains_key(&source) {
                Some(source)
            } else {
                self.frame_to_client
                    .get(&source)
                    .copied()
                    .or_else(|| self.registry.lookup_by_xid(source).map(|hit| hit.client))
            }
        });
        let Some(client_id) = client_id else {
            return Ok(());
        };
        let pointer = RootPoint::new(i32::from(event.root_x), i32::from(event.root_y));
        let move_session =
            self.sessions
                .get(&client_id)
                .and_then(|session| match session.session {
                    InteractionSession::Move(move_session) => Some(move_session),
                    _ => None,
                });
        let move_active = move_session.is_some();
        let active = self.is_session_active(client_id);
        if active {
            let frame_event = FrameEvent::Motion { pointer };
            let pre = self.session_of(client_id);
            // One snap target per motion, shared by the trace and the preview.
            let motion_snap = move_active.then(|| {
                let _guard = flamewm_profiler::start("wm.move.snap_target");
                let fallback = self
                    .clients
                    .get(&client_id)
                    .map_or_else(|| self.work_area(), |s| s.outer);
                self.snap_zone_at(event.root_x, event.root_y, fallback)
            });
            // Same pointer and snap target as the last applied move: nothing new to
            // apply. Edge dwell is time-based, so it still runs; release never gets here.
            let repeat = match (&motion_snap, self.sessions.get_mut(&client_id)) {
                (Some((target, _)), Some(session)) => {
                    motion_repeats(&mut session.last_motion, (pointer, *target))
                }
                _ => false,
            };
            if repeat {
                self.evaluate_edge_drag(client_id, pointer, std::time::Instant::now())?;
                return Ok(());
            }
            emit_pointer_trace(
                flamewm_debug::WM_FRAME_EVENT_DISPATCH,
                "motion",
                client_id,
                source,
                Some(pointer_hit_region(target)),
                frame_event,
                pre,
                None,
                None,
                self.clients
                    .get(&client_id)
                    .map(|state| state.placement.mode),
                None,
                motion_snap
                    .as_ref()
                    .map(|(target, _)| target as &dyn std::fmt::Debug),
                motion_snap.map(|(target, _)| target != SnapTarget::None),
            );
            // Layout wins over the free move: inside a snap zone the frame stays where the
            // drag started and only the zone preview shows; release applies the layout.
            // KWin gives desktop switching unconditional priority while a window moves, so an outer
            // edge with a neighbouring desktop beats the snap zone there. Zones at edges without a
            // neighbour (for example the top row) still hold.
            if let Some((target, work)) = motion_snap
                && zone_preview_holds(
                    activated_move(move_session).is_some(),
                    target,
                    crate::live_settings::snap_preview_enabled(),
                )
                && self.desktop_edge_neighbour(pointer).is_none()
            {
                self.update_snap_preview(target, work, client_id);
                self.edge_drag = None;
                return Ok(());
            }
            {
                let _guard = if move_active {
                    Some(flamewm_profiler::start("wm.move.total"))
                } else {
                    None
                };
                let _ = self.reduce_and_execute(client_id, frame_event);
            }
            // A titlebar press can still become a click. Show the grabbing
            // cursor only after the move threshold activates the session.
            if move_session.is_some_and(|session| !session.anchor.is_activated())
                && self.sessions.get(&client_id).is_some_and(|session| {
                    matches!(session.session, InteractionSession::Move(m) if m.anchor.is_activated())
                })
                && let (Some(renderer), Some(capture)) =
                    (self.renderer.as_ref(), self.registry.capture())
            {
                let _ = renderer
                    .borrow_mut()
                    .define_cursor(u64::from(capture), flamewm_render_core::CursorKind::Grabbing);
            }
            // Snap preview requires an already activated move and the
            // post-reducer placement to be Floating. Resize and control
            // motion never reach the preview path.
            let preview_allowed = activated_move(move_session).is_some()
                && self
                    .clients
                    .get(&client_id)
                    .is_some_and(|state| state.placement.mode == PlacementMode::Floating);
            if preview_allowed {
                // XP outline mode owns the drag feedback: a snap-zone update would hide it.
                if let Some((target, work)) = motion_snap
                    && crate::live_settings::show_content_while_dragging()
                {
                    self.update_snap_preview(target, work, client_id);
                }
            } else if move_active {
                self.snap_preview.hide(self.conn);
            }
            self.evaluate_edge_drag(client_id, pointer, std::time::Instant::now())?;
            return Ok(());
        }
        // Idle hover: track control hover, repaint chrome on change.
        // Never reconfigure input children here: Enter/Motion crossover
        // between adjacent children would otherwise reconfigure on every
        // crossing and sustain ConfigureNotify churn. (WM_NORMAL_HINTS
        // updates still relayout via handle_property; that path is rare.)
        let hover = self.idle_hover(client_id, event.event_x, event.event_y, target);
        let changed = if let Some(state) = self.clients.get_mut(&client_id) {
            let changed = state.hover_control != hover;
            state.hover_control = hover;
            changed
        } else {
            false
        };
        if changed {
            self.paint_chrome(client_id)?;
        }
        Ok(())
    }

    /// Outer screen edge under the pointer that has a neighbouring desktop. A row with one
    /// workspace has no destination, so it never arms the dwell.
    fn desktop_edge_neighbour(&self, pointer: RootPoint) -> Option<DragEdge> {
        if self.workspace_count <= 1 {
            return None;
        }
        drag_edge_neighbour(
            pointer,
            self.desktop_edge_outputs(),
            self.current_workspace,
            self.workspace_count,
        )
    }

    /// One edge area per monitor, the root rect alone before any monitor is known.
    pub(super) fn desktop_edge_outputs(&self) -> impl Iterator<Item = Area> + Clone + '_ {
        let fallback = self
            .output_work_areas
            .is_empty()
            .then_some(self.screen_rect);
        self.output_work_areas
            .iter()
            .map(|output| output.geometry)
            .chain(fallback)
            .map(root_area)
    }

    /// Shared edge policy for live motion and the one-shot dwell deadline.
    /// The pointer must still be at the edge of an activated titlebar move.
    pub(super) fn evaluate_edge_drag(
        &mut self,
        client_id: Window,
        pointer: RootPoint,
        now: std::time::Instant,
    ) -> Result<(), ReplyError> {
        let moving = self.sessions.get(&client_id).is_some_and(
            |state| matches!(state.session, InteractionSession::Move(m) if m.anchor.is_activated()),
        );
        let edge = if moving {
            self.desktop_edge_neighbour(pointer)
        } else {
            None
        };
        if let Some(side) = edge {
            let (pending, ready) =
                drag_edge_ready_at(self.edge_drag, client_id, side, pointer, now);
            self.edge_drag = pending;
            if ready
                && self
                    .mouse_workspace_cooldowns
                    .remaining(side.axis(), now)
                    .is_zero()
                && let Some(target) =
                    drag_edge_target(self.current_workspace, self.workspace_count, side)
            {
                let frame_height = self
                    .clients
                    .get(&client_id)
                    .map_or(1, |state| state.placement.current.h);
                // The arrival lands on the monitor the pointer is on, the one the side was found on.
                let monitor = self
                    .output_for_rect(Rect::new(pointer.x, pointer.y, 1, 1))
                    .map_or(self.screen_rect, |output| output.geometry);
                let destination = drag_edge_destination(pointer, monitor, side, frame_height);
                let previous = self.current_workspace;
                self.switch_workspace_dragging(client_id, target, destination, side)?;
                if self.current_workspace != previous {
                    // Start cooldown after the real native transfer has completed.
                    self.mouse_workspace_cooldowns
                        .record(side.axis(), std::time::Instant::now());
                }
                self.edge_drag = None;
            }
        } else {
            self.edge_drag = None;
        }
        Ok(())
    }

    /// The reactor calls this at a pending edge deadline, even when the user
    /// holds the pointer completely stationary. Verify its current root
    /// position; never switch solely on an obsolete earlier event.
    /// `cached` is the sample the first tick of this loop turn took; `drained_events` counts the
    /// events read since then. A sample is reused only on the same pending edge and only when
    /// nothing was drained, so the server would have reported any pointer change.
    pub(super) fn tick_edge_drag(
        &mut self,
        cached: Option<EdgeSample>,
        drained_events: usize,
    ) -> Result<Option<EdgeSample>, ReplyError> {
        let Some(pending) = self.edge_drag else {
            return Ok(None);
        };
        let now = std::time::Instant::now();
        if now.saturating_duration_since(pending.since)
            < std::time::Duration::from_millis(u64::from(DRAG_EDGE_DWELL_MS))
            || !self
                .mouse_workspace_cooldowns
                .remaining(pending.side.axis(), now)
                .is_zero()
        {
            return Ok(None);
        }
        let edge_active = cached.is_some_and(|sample| sample.pending_since == pending.since);
        let sample = match cached {
            Some(sample) if !edge_tick_needs_query(drained_events, edge_active) => sample,
            _ => {
                let reply = self.conn.query_pointer(self.screen().root)?.reply()?;
                EdgeSample {
                    pending_since: pending.since,
                    // A pointer on another X screen does not have root coordinates in
                    // this WM's screen. Cancel the dwell rather than interpreting them
                    // as a side-edge crossing on our root.
                    same_screen: reply.same_screen,
                    // A queued ButtonRelease may not have reached this loop yet. A stale
                    // Move session alone is not proof that the mouse button is still down.
                    // Never transfer a window after the physical drag has ended.
                    button1: reply.mask.contains(KeyButMask::BUTTON1),
                    pointer: RootPoint::new(i32::from(reply.root_x), i32::from(reply.root_y)),
                }
            }
        };
        if !sample.same_screen || !sample.button1 {
            self.edge_drag = None;
            return Ok(Some(sample));
        }
        self.evaluate_edge_drag(pending.client, sample.pointer, now)?;
        Ok(Some(sample))
    }

    pub(super) fn session_client(&self) -> Option<Window> {
        self.sessions.iter().find_map(|(client, session)| {
            if session.session.is_idle() {
                None
            } else {
                Some(*client)
            }
        })
    }

    /// Frame region under a root pointer for `client`'s current geometry and chrome.
    pub(super) fn frame_pointer_region(&self, client: Window, pointer: RootPoint) -> FrameRegion {
        let Some(state) = self.clients.get(&client) else {
            return FrameRegion::Client;
        };
        let outer = RootRect::from_legacy(state.outer);
        let border = self.effective_frame_border(client);
        let titlebar_h = self.extents_for(client).titlebar_h;
        crate::frame::input::frame_region_at(outer, border, titlebar_h, pointer)
    }

    pub(super) fn idle_hover(
        &self,
        client_id: Window,
        x: i16,
        y: i16,
        target: Option<FrameEventTarget>,
    ) -> Option<FrameControl> {
        let region = pointer_hit_region(target);
        match region {
            FrameRegion::Control(control) => Some(control),
            // Resize strips report y relative to themselves, so the titlebar-band fallback would
            // mistake the bottom edge for the titlebar and light a control at the same x.
            FrameRegion::Resize(_) => None,
            _ => {
                let state = self.clients.get(&client_id)?;
                crate::frame::input::frame_control_fallback(
                    state.outer.width,
                    u16::try_from(self.extents_for(client_id).titlebar_h).unwrap_or(0),
                    x,
                    y,
                    state.hover_control,
                )
            }
        }
    }
}

/// Region from the one registry hit reused by trace and hover. A hit on an input child is
/// authoritative; all other sources are client-area motion.
fn pointer_hit_region(hit: Option<FrameEventTarget>) -> FrameRegion {
    hit.map_or(FrameRegion::Client, |target| target.region)
}

/// An activated move inside a snap zone shows that zone's preview instead of following the
/// pointer. Leaving the zone (`SnapTarget::None`) hands the drag back to the free move.
fn zone_preview_holds(activated: bool, target: SnapTarget, preview_enabled: bool) -> bool {
    activated && preview_enabled && target != SnapTarget::None
}

/// Records `key` as the last applied move; true when it repeats the previous one.
fn motion_repeats(
    last: &mut Option<(RootPoint, SnapTarget)>,
    key: (RootPoint, SnapTarget),
) -> bool {
    last.replace(key) == Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_move_applies_once_per_distinct_pointer_and_target() {
        let mut last = None;
        let p = RootPoint::new(10, 20);
        let q = RootPoint::new(11, 20);
        // 10 identical motions apply once; then a moved pointer applies once more.
        let applied = (0..10)
            .filter(|_| !motion_repeats(&mut last, (p, SnapTarget::None)))
            .count();
        assert_eq!(applied, 1);
        assert!(!motion_repeats(&mut last, (q, SnapTarget::None)));
        assert!(motion_repeats(&mut last, (q, SnapTarget::None)));
        // Same pointer but a new snap target applies again.
        assert!(!motion_repeats(&mut last, (q, SnapTarget::LeftHalf)));
    }

    #[test]
    fn zone_preview_only_for_activated_move_in_a_zone() {
        assert!(zone_preview_holds(true, SnapTarget::LeftHalf, true));
        assert!(!zone_preview_holds(true, SnapTarget::None, true));
        assert!(!zone_preview_holds(false, SnapTarget::LeftHalf, true));
        assert!(!zone_preview_holds(true, SnapTarget::LeftHalf, false));
    }

    #[test]
    fn release_ends_session_only_for_the_button_that_began_it() {
        // Right-drag resize: the right release ends it, a left release does not.
        assert!(release_routes_to_session(true, 3, 3));
        assert!(!release_routes_to_session(true, 3, 1));
        // Left-button move: a right-click release must not end it.
        assert!(!release_routes_to_session(true, 1, 3));
        // No session: only the primary button routes.
        assert!(release_routes_to_session(false, 3, 1));
        assert!(!release_routes_to_session(false, 3, 3));
    }

    #[test]
    fn meta_move_waits_for_a_running_session() {
        assert!(meta_move_may_start(false));
        assert!(!meta_move_may_start(true));
    }

    #[test]
    fn one_pointer_hit_drives_both_trace_region_and_hover() {
        let hit = FrameEventTarget {
            client: 7,
            region: FrameRegion::Resize(ResizeEdges::right()),
        };
        assert_eq!(
            pointer_hit_region(Some(hit)),
            FrameRegion::Resize(ResizeEdges::right())
        );
        assert_eq!(pointer_hit_region(None), FrameRegion::Client);
    }
}

#[cfg(test)]
mod edge_tick_tests {
    use super::edge_tick_needs_query;

    #[test]
    fn quiet_turn_on_same_edge_reuses_sample() {
        assert!(!edge_tick_needs_query(0, true));
    }

    #[test]
    fn drained_event_forces_query() {
        assert!(edge_tick_needs_query(1, true));
        assert!(edge_tick_needs_query(7, true));
    }

    #[test]
    fn no_held_sample_always_queries() {
        assert!(edge_tick_needs_query(0, false));
        assert!(edge_tick_needs_query(3, false));
    }
}

#[cfg(test)]
mod release_routing_tests {
    use super::release_routes_to_session;

    #[test]
    fn without_session_only_primary_release_is_routed() {
        assert!(release_routes_to_session(false, 1, 1));
        assert!(!release_routes_to_session(false, 1, 3));
        assert!(!release_routes_to_session(false, 3, 3));
    }

    #[test]
    fn right_drag_resize_ends_on_right_release() {
        assert!(release_routes_to_session(true, 3, 3));
    }

    #[test]
    fn right_drag_resize_ignores_left_release() {
        assert!(!release_routes_to_session(true, 3, 1));
    }

    #[test]
    fn right_click_during_left_move_does_not_end_it() {
        assert!(!release_routes_to_session(true, 1, 3));
        assert!(release_routes_to_session(true, 1, 1));
    }
}
