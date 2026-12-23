use super::*;

/// Native configure cadence for live interactive resize (60 Hz, interval rounded
/// *up* so a 1 kHz motion stream cannot exceed 60/s). Outline mode configures
/// nothing during a drag; with content-while-dragging on, only one configure
/// batch per interval reaches X and the rest coalesce into the next motion or
/// the always-unthrottled release. Shared with the outline raster gate's slot.
pub(super) const RESIZE_CONFIGURE_INTERVAL: std::time::Duration =
    resize_raster::RESIZE_PACE_INTERVAL;

/// Pure pacing decision: due when no configure ran yet or the interval elapsed.
#[must_use]
pub(crate) fn resize_configure_due(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= RESIZE_CONFIGURE_INTERVAL)
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn execute_effects(
        &mut self,
        client: Window,
        commit: &interaction::PointerCommit,
    ) -> Result<(), ReplyError> {
        let effect_boundary = self.resize_probe.as_ref().and_then(|probe| {
            if !probe.effect_seen {
                Some("first")
            } else if commit.ungrab {
                Some("last")
            } else {
                None
            }
        });
        if effect_boundary == Some("first") {
            self.emit_effect_boundary(client, "first", commit);
            if let Some(probe) = self.resize_probe.as_mut() {
                probe.effect_seen = true;
            }
        }
        if let Some((window, cursor)) = commit.grab {
            let ok = self.interaction_capture(window, cursor).unwrap_or(false);
            flamewm_debug::emit(
                flamewm_debug::WM_FRAME_GRAB,
                std::time::Duration::from_millis(100),
                || format!("client={client} window={window} result={ok}"),
            );
            if !ok {
                if commit.abort_on_grab_fail {
                    // The failed grab never became ours, so the capture only cleaned up
                    // its window: cancel the session without releasing a pointer grab.
                    self.idle_session(client);
                }
                self.resize_probe = None;
                return Ok(());
            }
        }
        // Live resize emits a full configure batch per motion. Frame-pace native
        // work: one batch per interval; skipped batches leave the native frame at
        // the last configured rect and are superseded by the next motion or the
        // final release configure. Outline mode has no batch to suppress.
        let now = std::time::Instant::now();
        let live_resize = !commit.ungrab
            && crate::live_settings::show_content_while_dragging()
            && matches!(self.session_of(client), InteractionSession::Resize(_));
        let has_configure = commit.effects.iter().any(|effect| {
            matches!(
                *effect,
                FrameEffect::ConfigureFrameRoot { .. } | FrameEffect::ConfigureClientLocal { .. }
            )
        });
        let paced =
            live_resize && has_configure && !resize_configure_due(self.resize_configure_at, now);
        // `commit` counts native resize work, not dispatched MotionNotifies: one
        // admitted configure batch (frame geometry + client configure) is one commit.
        // Paced batches are coalesced into the next motion or the release, so this
        // stays within the 60/s slot shared with the outline raster gate.
        if has_configure
            && !paced
            && matches!(self.session_of(client), InteractionSession::Resize(_))
        {
            resize_counters().record_committed(1);
        }
        if commit.ungrab {
            // Terminal edge: the last paced geometry must be drawn before the release hide.
            let pending = self.outline_pending.take();
            self.outline_raster.clear();
            if let Some((_, geometry)) = pending {
                self.show_outline_raster(flamewm_api::Rect {
                    x: geometry.x,
                    y: geometry.y,
                    width: geometry.w,
                    height: geometry.h,
                });
            }
            self.resize_configure_at = None;
            self.resize_deferred = None;
        }
        if paced {
            resize_counters().record_configure_throttled(1);
            // Latest batch wins: configure rects are absolute, so the newest skipped batch supersedes older ones.
            // Reuse the previous throttled plan's allocation: a drag is steady state, so one Vec
            // serves every paced motion instead of allocating a fresh one per throttled event.
            let mut deferred = self
                .resize_deferred
                .take()
                .map_or_else(Vec::new, |(_, effects)| effects);
            deferred.clear();
            deferred.extend(commit.effects.iter().copied().filter(|effect| {
                matches!(
                    *effect,
                    FrameEffect::ConfigureFrameRoot { .. }
                        | FrameEffect::ConfigureClientLocal { .. }
                        | FrameEffect::NotifyClientRoot { .. }
                        | FrameEffect::LayoutInput
                        | FrameEffect::PaintChrome
                        | FrameEffect::ApplyShape
                )
            }));
            self.resize_deferred = Some((client, deferred));
        } else if live_resize {
            // A fresh unpaced live batch carries newer rects; drop the stale deferred one.
            self.resize_deferred = None;
        }
        // A throttled plan is already stored verbatim in `resize_deferred` for trailing
        // replay; every live-resize motion effect belongs to that set, so re-walking the
        // original plan here only repeats the same six-way match on every throttled event.
        let effects_to_run: &[FrameEffect] = if paced { &[] } else { &commit.effects };
        let result: Result<(), ReplyError> = (|| {
            for effect in effects_to_run {
                match *effect {
                    // PointerCommit owns the single native grab transaction.
                    FrameEffect::Grab { .. } => {}
                    FrameEffect::Ungrab => {
                        if commit.ungrab {
                            self.release_pointer();
                        }
                    }
                    FrameEffect::ConfigureFrameRoot { x, y, w, h } => {
                        let Some(frame) = self.clients.get(&client).map(|state| state.frame) else {
                            continue;
                        };
                        let border = u32::from(self.effective_frame_border(client));
                        // Same dedup `apply_frame_geometry` owns: a toggle (Alt+Enter included)
                        // whose frame rect+border are already on the window repeats only the
                        // ConfigureNotify churn, so skip the native configure. The commit and
                        // extents publish below still run. A resize probe keeps its entries.
                        let frame_payload = (x, y, w.max(1) as u32, h.max(1) as u32, border);
                        let probe_active = self
                            .resize_probe
                            .as_ref()
                            .is_some_and(|probe| probe.client == client);
                        let unchanged =
                            !probe_active && self.frame_payload_unchanged(client, frame_payload);
                        let result = if unchanged {
                            Ok(())
                        } else {
                            let result = self.conn.configure_window(
                                frame,
                                &ConfigureWindowAux::new()
                                    .x(x)
                                    .y(y)
                                    .border_width(border)
                                    .width(w.max(1) as u32)
                                    .height(h.max(1) as u32),
                            );
                            if result.is_ok() {
                                self.note_frame_payload(client, Some(frame_payload), None);
                            }
                            result.map(|_| ())
                        };
                        if !unchanged
                            && let Some(probe) = self.resize_probe.as_mut()
                            && probe.client == client
                        {
                            let outcome = match &result {
                                Ok(()) => String::from("ok"),
                                Err(error) => format!("error={error:?}"),
                            };
                            let detail =
                                format!("xid={frame} rect=({x},{y},{w},{h}) result={outcome}");
                            if probe.native_first.is_none() {
                                probe.native_first = Some(detail.clone());
                            }
                            probe.native_last = Some(detail);
                        }
                        if !unchanged {
                            emit_native_configure(
                                flamewm_debug::WM_FRAME_GEOMETRY_RESIZE_NATIVE,
                                client,
                                frame,
                                || format!("effect=ConfigureFrameRoot rect=({x},{y},{w},{h})"),
                                &result,
                            );
                        }
                        result?;
                        if live_resize {
                            self.resize_configure_at = Some(now);
                        }
                        self.commit_frame_rect(client, x, y, w, h);
                        self.set_frame_extents(client)?;
                    }
                    // Move is position-only: frame .x/.y + placement x/y commit;
                    // w/h and floating_restore size are preserved exactly.
                    FrameEffect::MoveFrameRoot { x, y } => {
                        let _guard = flamewm_profiler::start("wm.move.frame_position");
                        let Some(frame) = self.clients.get(&client).map(|state| state.frame) else {
                            continue;
                        };
                        let result = self
                            .conn
                            .configure_window(frame, &ConfigureWindowAux::new().x(x).y(y));
                        emit_native_configure(
                            flamewm_debug::WM_FRAME_GEOMETRY_MOVE_NATIVE,
                            client,
                            frame,
                            || format!("effect=MoveFrameRoot position=({x},{y})"),
                            &result,
                        );
                        result?;
                        self.commit_frame_position(client, x, y);
                        move_counters().record_committed(1);
                    }
                    FrameEffect::ConfigureClientLocal { x, y, w, h } => {
                        // Mirror of the frame dedup above: skip only an exact repeat of the
                        // client rect the shared cache last confirmed on the window.
                        let client_payload = (x, y, w.max(1), h.max(1));
                        if self.client_payload_unchanged(client, client_payload) {
                            continue;
                        }
                        let result = self.conn.configure_window(
                            client,
                            &ConfigureWindowAux::new()
                                .x(x)
                                .y(y)
                                .width(w.max(1))
                                .height(h.max(1)),
                        );
                        emit_native_configure(
                            flamewm_debug::WM_FRAME_GEOMETRY_RESIZE_NATIVE,
                            client,
                            client,
                            || format!("effect=ConfigureClientLocal rect=({x},{y},{w},{h})"),
                            &result,
                        );
                        result?;
                        self.note_frame_payload(client, None, Some(client_payload));
                    }
                    FrameEffect::LayoutInput => {
                        self.layout_input_children(client)?;
                    }
                    FrameEffect::PaintChrome => {
                        self.paint_chrome_paced(client, std::time::Instant::now())?;
                    }
                    FrameEffect::ApplyShape => {
                        let (frame, floating, outer) = match self.clients.get(&client) {
                            Some(state) => (state.frame, state.has_rounded_frame(), state.outer),
                            None => continue,
                        };
                        self.clear_frame_shape(frame, outer, floating)?;
                    }
                    FrameEffect::NotifyClientRoot { x, y, w, h } => {
                        let _guard = flamewm_profiler::start("wm.move.notify");
                        self.send_notify_event(
                            client,
                            clamp_i16(x),
                            clamp_i16(y),
                            clamp_u16(w.max(1)),
                            clamp_u16(h.max(1)),
                        )?;
                    }
                    FrameEffect::SnapPreview { target } => {
                        if target.is_none() {
                            self.snap_preview.hide(self.conn);
                        }
                    }
                    FrameEffect::DragOutline { rect } => {
                        if let Some(frame) = rect {
                            let geometry = flamewm_api::Rect {
                                x: frame.x,
                                y: frame.y,
                                width: frame.w,
                                height: frame.h,
                            };
                            match self.outline_raster.note(now, frame) {
                                resize_raster::RasterDecision::Now => {
                                    self.outline_pending = None;
                                    self.show_outline_raster(geometry);
                                }
                                resize_raster::RasterDecision::Wait(due) => {
                                    // Newest geometry wins; the reactor wakes at `due`.
                                    self.outline_pending = Some((due, frame));
                                }
                            }
                        } else {
                            self.outline_raster.clear();
                            self.outline_pending = None;
                            self.snap_preview.hide(self.conn);
                        }
                    }
                    FrameEffect::Noop => {}
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.abort_session_to_idle(client);
        }
        if effect_boundary == Some("last") {
            self.emit_effect_boundary(client, "last", commit);
        }
        if commit.ungrab {
            self.resize_probe = None;
        }
        result
    }

    fn emit_effect_boundary(
        &self,
        client: Window,
        boundary: &str,
        commit: &interaction::PointerCommit,
    ) {
        let session = self.session_of(client);
        if let Some(probe) = self.resize_probe.as_ref() {
            emit_resize_probe(
                "effect",
                boundary,
                probe,
                Some(probe.last_pointer),
                session,
                Some(commit),
            );
        }
    }

    fn client_and_session_mut(
        &mut self,
        client: Window,
    ) -> Option<(&mut ManagedClient, &mut ControllerState)> {
        Some((
            self.clients.get_mut(&client)?,
            self.sessions.get_mut(&client)?,
        ))
    }

    pub(super) fn commit_frame_position(&mut self, client: Window, x: i32, y: i32) {
        let Some((state, session)) = self.client_and_session_mut(client) else {
            return;
        };
        let current = state.placement.current;
        let next = RootRect::new(x, y, current.w.max(1), current.h.max(1));
        state.placement.current = next;
        if state.placement.mode == PlacementMode::Floating {
            let restore = state.placement.floating_restore;
            state.placement.floating_restore =
                RootRect::new(x, y, restore.w.max(1), restore.h.max(1));
        }
        state.outer = crate::client::root_to_rect(next);
        // The move just put the frame at (x, y): refresh the cached payload's origin so a
        // later identical ConfigureFrameRoot cannot skip back to the pre-move position.
        if let Some((frame_payload, _)) = state.frame_configured.as_mut() {
            frame_payload.0 = x;
            frame_payload.1 = y;
        }
        session.placement.current = next;
    }

    /// Whether the shared frame-configure cache last confirmed this exact frame payload
    /// (x, y, w, h, border) on the client's frame window.
    fn frame_payload_unchanged(&self, client: Window, payload: (i32, i32, u32, u32, u32)) -> bool {
        self.clients.get(&client).is_some_and(|state| {
            state
                .frame_configured
                .is_some_and(|(frame, _)| frame == payload)
        })
    }

    /// Whether the shared frame-configure cache last confirmed this exact client-local
    /// payload (x, y, w, h) on the client window.
    fn client_payload_unchanged(&self, client: Window, payload: (i32, i32, u32, u32)) -> bool {
        self.clients.get(&client).is_some_and(|state| {
            state
                .frame_configured
                .is_some_and(|(_, client_payload)| client_payload == payload)
        })
    }

    /// Records one confirmed configure half in the cache `apply_frame_geometry` owns, so
    /// the effects path and that path dedup against the same last-sent geometry. An
    /// unknown half keeps a zero sentinel that no real payload (w/h >= 1) can match.
    fn note_frame_payload(
        &mut self,
        client: Window,
        frame: Option<(i32, i32, u32, u32, u32)>,
        client_payload: Option<(i32, i32, u32, u32)>,
    ) {
        let Some(state) = self.clients.get_mut(&client) else {
            return;
        };
        let (frame_part, client_part) = state
            .frame_configured
            .unwrap_or(((0, 0, 0, 0, 0), (0, 0, 0, 0)));
        state.frame_configured = Some((
            frame.unwrap_or(frame_part),
            client_payload.unwrap_or(client_part),
        ));
    }

    pub(super) fn commit_frame_rect(&mut self, client: Window, x: i32, y: i32, w: i32, h: i32) {
        let Some((state, session)) = self.client_and_session_mut(client) else {
            return;
        };
        let frame = RootRect::new(x, y, w.max(1), h.max(1)).to_legacy();
        let mode = state.placement.mode;
        state.placement.current = crate::client::rect_to_root(frame);
        if mode == PlacementMode::Floating {
            state.placement.floating_restore = state.placement.current;
        }
        state.outer = frame;
        session.placement.current = state.placement.current;
    }

    pub(super) fn release_capture_unmap(&self) {
        if let Some(capture) = self.registry.capture() {
            let _ = self.conn.unmap_window(capture);
        }
    }

    pub(super) fn release_pointer(&self) {
        self.release_capture_unmap();
        let _ = self.conn.ungrab_pointer(CURRENT_TIME);
    }

    pub(super) fn interaction_capture(
        &mut self,
        grab_window: Window,
        cursor: flamewm_render_core::CursorKind,
    ) -> Result<bool, ReplyOrIdError> {
        let Some(grab_target) = self.live_pointer_grab_target(grab_window) else {
            self.release_capture_unmap();
            return Ok(false);
        };
        let capture = if let Some(existing) = self.registry.capture() {
            existing
        } else {
            let id = self.conn.generate_id()?;
            let root = self.screen().root;
            self.conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                id,
                root,
                clamp_i16(self.screen_rect.x),
                clamp_i16(self.screen_rect.y),
                clamp_u16(self.screen_rect.width),
                clamp_u16(self.screen_rect.height),
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new(),
            )?;
            self.registry.set_capture(id);
            id
        };
        if let Some(renderer) = self.renderer.as_ref() {
            let _ = renderer
                .borrow_mut()
                .define_cursor(u64::from(capture), cursor);
        }
        let _ = self.conn.map_window(capture);
        let result = self.conn.configure_window(
            capture,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        );
        emit_native_configure(
            flamewm_debug::WM_FRAME_GEOMETRY_MOVE_NATIVE,
            0,
            capture,
            || "effect=GrabCapture stack=above".to_owned(),
            &result,
        );
        let grab = self.conn.grab_pointer(
            false,
            grab_target,
            EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            0u32,
            0u32,
            CURRENT_TIME,
        );
        let reply = match grab
            .map_err(ReplyOrIdError::from)
            .and_then(|cookie| cookie.reply().map_err(ReplyOrIdError::from))
        {
            Ok(reply) => reply,
            Err(error) => {
                // A lost reply does not prove the grab was refused: release the pointer too.
                self.release_pointer();
                return Err(error);
            }
        };
        if reply.status == GrabStatus::SUCCESS {
            Ok(true)
        } else {
            self.release_capture_unmap();
            flamewm_debug::emit(
                flamewm_debug::WM_FRAME_GRAB_FAIL,
                std::time::Duration::from_secs(1),
                || "grab refused".to_owned(),
            );
            Ok(false)
        }
    }

    pub(super) fn abort_session_to_idle(&mut self, client: Window) {
        self.end_interaction_session(client, true);
    }

    /// Ends any interaction session for `client` and clears every gate it owns. The
    /// pointer grab is released only when `release_pointer` is set: callers that
    /// already own the native ungrab pass `false`.
    pub(crate) fn end_interaction_session(&mut self, client: Window, release_pointer: bool) {
        self.idle_session(client);
        if release_pointer {
            self.release_pointer();
        }
    }

    /// Cancels the interactive session and clears every gate it owns, but leaves the
    /// pointer grab alone: the caller owns that native transaction. A cancelled
    /// resize must not leave a stale gate for the next grab, including the deferred
    /// configure batch, which would otherwise replay into a later session.
    fn idle_session(&mut self, client: Window) {
        if let Some(session) = self.sessions.get_mut(&client) {
            session.session.cancel();
        }
        self.snap_preview.hide(self.conn);
        self.resize_configure_at = None;
        self.resize_deferred = None;
        self.outline_raster.clear();
        self.outline_pending = None;
    }

    /// One outline raster: record telemetry (free when debug is off), then present it.
    fn show_outline_raster(&mut self, geometry: flamewm_api::Rect) {
        resize_counters().record_show_outline_raster();
        let root = self.screen().root;
        self.snap_preview.show_outline(self.conn, root, geometry);
    }
    /// Presents the newest outline geometry held back by the gate once its deadline elapses.
    /// One raster per due tick; nothing is scheduled while the gate is idle.
    fn flush_outline_raster(&mut self, now: std::time::Instant) {
        if self.outline_pending.is_none_or(|(due, _)| now < due) {
            return;
        }
        let Some(geometry) = self.outline_raster.take_due(now) else {
            self.outline_pending = None;
            return;
        };
        self.outline_pending = None;
        self.show_outline_raster(flamewm_api::Rect {
            x: geometry.x,
            y: geometry.y,
            width: geometry.w,
            height: geometry.h,
        });
    }

    /// Replays the latest paced resize batch once its interval elapsed (trailing edge).
    /// Drops the stored batch when the resize session is gone, so release stays unthrottled.
    pub(super) fn flush_deferred_resize(
        &mut self,
        now: std::time::Instant,
    ) -> Result<(), ReplyError> {
        let Some(client) = self.resize_deferred.as_ref().map(|(client, _)| *client) else {
            self.flush_outline_raster(now);
            return Ok(());
        };
        if !matches!(self.session_of(client), InteractionSession::Resize(_)) {
            self.resize_deferred = None;
            self.flush_outline_raster(now);
            return Ok(());
        }
        if !resize_configure_due(self.resize_configure_at, now) {
            self.flush_outline_raster(now);
            return Ok(());
        }
        let Some((_, effects)) = self.resize_deferred.take() else {
            self.flush_outline_raster(now);
            return Ok(());
        };
        self.flush_outline_raster(now);
        self.execute_effects(client, &interaction::PointerCommit::plan(effects))
    }

    /// Caps the reactor wait at the next resize pacing tick or queued outline raster.
    /// Returns `wait` untouched when neither path has a deadline, so an idle loop never spins.
    pub(super) fn resize_deferred_wait(
        &self,
        wait: Option<std::time::Duration>,
    ) -> Option<std::time::Duration> {
        let mut wait = wait;
        let now = std::time::Instant::now();
        if self.resize_deferred.is_some() {
            let deadline = self
                .resize_configure_at
                .map_or(now, |last| last + RESIZE_CONFIGURE_INTERVAL);
            let remaining = deadline.saturating_duration_since(now);
            wait = Some(wait.map_or(remaining, |wait| wait.min(remaining)));
        }
        if self.outline_pending.is_some() {
            wait = self.outline_raster.cap_wait(now, wait);
        }
        wait
    }

    pub(super) fn reduce_and_execute(
        &mut self,
        client: Window,
        event: FrameEvent,
    ) -> Result<(), ReplyError> {
        // A running maximize flight has not committed its end state yet. A press, release or
        // toggle must read the landed placement: otherwise it toggles from the pre-flight state
        // and the flight's own landing toggles again, so a double click shows no change (#328).
        if !matches!(event, FrameEvent::Motion { .. }) {
            self.land_maximize_flight(client)?;
        }
        let Some(controller) = self.controller_for(client) else {
            return Ok(());
        };
        let placement = controller.placement.mode;
        let (source, region) = match event {
            FrameEvent::Press { source, .. } => (
                source,
                Some(
                    controller
                        .registry
                        .get(&source)
                        .copied()
                        .unwrap_or(FrameRegion::Client),
                ),
            ),
            _ => (0, None),
        };
        // Move accounting: pre-event session decides. Motion/Release out of a
        // Move session count as received; an all-Noop plan counts as coalesced
        // (zero-delta, no X commit). Committed counts land in MoveFrameRoot.
        let is_move_event = matches!(controller.session, InteractionSession::Move(_))
            && matches!(
                event,
                FrameEvent::Motion { .. } | FrameEvent::Release { .. }
            );
        if is_move_event {
            move_counters().record_received(1);
        }
        let pre_session = controller.session;
        let (next, commit) = {
            let _guard = if is_move_event {
                Some(flamewm_profiler::start("wm.move.plan_or_reduce"))
            } else {
                None
            };
            interaction::step_owned(controller, event)
        };
        let drag_away_from_tiled = matches!(pre_session, InteractionSession::Move(_))
            && matches!(
                placement,
                PlacementMode::Maximized | PlacementMode::Snapped(_)
            )
            && next.placement.mode == PlacementMode::Floating;
        let fullscreen_changed_during_drag = matches!(pre_session, InteractionSession::Move(_))
            && (placement == PlacementMode::Fullscreen)
                != (next.placement.mode == PlacementMode::Fullscreen);
        let pointer = match event {
            FrameEvent::Press { pointer, .. }
            | FrameEvent::Motion { pointer }
            | FrameEvent::Release { pointer, .. } => Some(pointer),
            _ => None,
        };
        if let (Some(probe), Some(pointer)) = (self.resize_probe.as_mut(), pointer) {
            probe.last_pointer = pointer;
        }
        let resize_boundary = self.resize_probe.as_ref().and(match event {
            FrameEvent::Press { .. } if matches!(region, Some(FrameRegion::Resize(_))) => {
                Some(("first", next.session))
            }
            FrameEvent::Release { .. } if matches!(pre_session, InteractionSession::Resize(_)) => {
                Some(("last", pre_session))
            }
            _ => None,
        });
        if let Some((boundary, session)) = resize_boundary
            && let Some(probe) = self.resize_probe.as_ref()
        {
            emit_resize_probe("reduce", boundary, probe, pointer, session, Some(&commit));
        }
        if matches!(event, FrameEvent::ToggleMax) {
            move_counters().record_toggle_max();
        }
        move_counters().record_placement_transition(placement, next.placement.mode);
        emit_pointer_trace(
            flamewm_debug::WM_FRAME_GEOMETRY_PLAN,
            "reduce",
            client,
            source,
            region,
            event,
            pre_session,
            Some(next.session),
            Some(&commit),
            Some(placement),
            Some(next.placement.mode),
            match event {
                FrameEvent::Snap { ref target, .. } => Some(target as &dyn std::fmt::Debug),
                _ => None,
            },
            None,
        );
        if is_move_event
            && commit
                .effects
                .iter()
                .all(|e| matches!(e, FrameEffect::Noop))
        {
            move_counters().record_coalesced(1);
        }
        // Zero-X-configure fast path: controller already returned Noop.
        self.store_controller(client, &next);
        let result = self.execute_effects(client, &commit);
        if result.is_ok() && drag_away_from_tiled {
            self.mark_windows();
            self.publish_window_state(client)?;
        }
        if result.is_ok() && fullscreen_changed_during_drag {
            self.sync_input_child_mapping(client)?;
            self.mark_windows();
            self.publish_window_state(client)?;
            if placement == PlacementMode::Fullscreen {
                self.note_client_gone_for_desktop_mode();
                if let Some(frame) = self.clients.get(&client).map(|state| state.frame) {
                    self.raise_docks_above_normal(client, frame)?;
                }
            } else if let Some(frame) = self.clients.get(&client).map(|state| state.frame) {
                // Cancellation restores fullscreen, including its stack layer.
                self.conn.configure_window(
                    frame,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                )?;
                if self.switcher.is_open() {
                    workspace_counters().query_tree.increment();
                    let tree = self.conn.query_tree(self.screen().root)?.reply()?;
                    self.raise_switcher_cards(&tree)?;
                }
            }
            self.reconcile_frame_redirects();
        }
        result
    }
}

#[cfg(test)]
mod resize_configure_pacing_tests {
    use super::*;

    #[test]
    fn first_live_configure_is_due() {
        assert!(resize_configure_due(None, std::time::Instant::now()));
    }

    #[test]
    fn configures_inside_frame_interval_are_suppressed() {
        let now = std::time::Instant::now();
        let last = now
            .checked_sub(std::time::Duration::from_millis(5))
            .unwrap();
        assert!(!resize_configure_due(Some(last), now));
        let later = now + std::time::Duration::from_millis(17);
        assert!(resize_configure_due(Some(last), later));
    }

    #[test]
    fn one_khz_stream_caps_native_commits_at_sixty_and_ends_on_final_geometry() {
        let start = std::time::Instant::now();
        let mut last_configure: Option<std::time::Instant> = None;
        let mut commits = 0u32;
        let mut pending_geometry: Option<u32> = None;
        for millis in 0..1_000u64 {
            let now = start + std::time::Duration::from_millis(millis);
            if resize_configure_due(last_configure, now) {
                last_configure = Some(now);
                commits += 1;
                pending_geometry = None;
            } else {
                // Paced motion: its batch is superseded by the newest held geometry.
                pending_geometry = Some(millis as u32);
            }
        }
        // Trailing edge: the newest held geometry is always committed on release.
        let final_geometry = pending_geometry.expect("the last motion is paced");
        commits += 1;
        assert_eq!(final_geometry, 999, "final geometry wins");
        assert!(
            commits <= 60,
            "1 kHz resize produced {commits} native commits, cap is 60"
        );
    }

    // The real replay path (flush_deferred_resize) needs a live Wm and native
    // connection; drive the pure pacing decision with an injected clock instead.
    #[test]
    fn one_second_of_1khz_resize_stays_budgeted_and_flushes_last_batch() {
        let start = std::time::Instant::now();
        let mut last_configure: Option<std::time::Instant> = None;
        let mut configure_batches = 0usize;
        let mut deferred_pending = false;

        for millis in 0..1_000u64 {
            let now = start + std::time::Duration::from_millis(millis);
            if resize_configure_due(last_configure, now) {
                last_configure = Some(now);
                configure_batches += 1;
                deferred_pending = false;
            } else {
                // Paced motion: latest batch wins and waits for a due tick.
                deferred_pending = true;
            }
        }
        assert!(
            configure_batches <= 70,
            "1 kHz resize sent {configure_batches} configure batches, budget is 70"
        );
        assert!(
            deferred_pending,
            "last motion at 999 ms was paced, so a trailing batch is stored"
        );

        let last_event = start + std::time::Duration::from_millis(999);
        let mut flush_at = start + std::time::Duration::from_millis(1_000);
        while !resize_configure_due(last_configure, flush_at) {
            flush_at += std::time::Duration::from_millis(1);
        }
        assert!(
            flush_at > last_event,
            "final deferred configure at {flush_at:?} must follow last event {last_event:?}"
        );
        configure_batches += 1; // trailing flush replays the stored configure
        assert!(
            configure_batches <= 70,
            "trailing flush pushed configure batches to {configure_batches}"
        );
    }
}
