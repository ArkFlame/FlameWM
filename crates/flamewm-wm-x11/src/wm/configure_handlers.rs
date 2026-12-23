use super::*;

/// Override-redirect windows are popups before any type property is consulted (ICCCM/EWMH
/// classification order preserved). Pure so the short-circuit is testable without a display.
fn override_redirect_kind(override_redirect: bool) -> Option<WindowKind> {
    override_redirect.then_some(WindowKind::Popup)
}

#[derive(Debug, PartialEq, Eq)]
enum DockStackChange {
    Below(Window),
    Above,
}

/// Preserve the existing order unless fullscreen protection or leaving a blocked output
/// actually requires a restack. Root children are ordered bottom to top.
fn dock_stack_change(
    dock: Window,
    previous_blocker: Option<Window>,
    next_blocker: Option<Window>,
    stack: Option<&[Window]>,
    requested_stack: bool,
) -> Option<DockStackChange> {
    let below = |frame| {
        let stack = stack?;
        let dock_pos = stack.iter().position(|&window| window == dock)?;
        let frame_pos = stack.iter().position(|&window| window == frame)?;
        Some(dock_pos < frame_pos)
    };
    if let Some(frame) = next_blocker {
        return (requested_stack || below(frame) != Some(true))
            .then_some(DockStackChange::Below(frame));
    }
    if !requested_stack && previous_blocker.is_some_and(|frame| below(frame) == Some(true)) {
        return Some(DockStackChange::Above);
    }
    None
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn handle_configure_notify(
        &mut self,
        event: ConfigureNotifyEvent,
    ) -> Result<(), ReplyError> {
        // Observation-only: classify and compare through configure policy;
        // never commit geometry from a ConfigureNotify.
        if event.response_type & 0x80 != 0 {
            return Ok(());
        }
        if event.window == self.screen().root {
            configure_bump!(notify_root, notify_root_total);
            let width = u32::from(event.width).max(1);
            let height = u32::from(event.height).max(1);
            // Same root extent: no work area, window or EWMH metadata changes. Root configures
            // also arrive for restacks and from clients configuring the root.
            if self.screen_rect.width == width && self.screen_rect.height == height {
                return Ok(());
            }
            self.screen_rect.width = width;
            self.screen_rect.height = height;
            // An exclusive game may temporarily resize the root framebuffer. Keep normal
            // windows and taskbar reservations at the saved desktop layout; only the game
            // framebuffer follows the temporary screen extent. The normal reflow resumes after
            // fullscreen exits and the desktop mode tracker restores the root resolution.
            let fullscreen: Vec<Window> = self
                .clients
                .iter()
                .filter(|(_, state)| state.is_fullscreen())
                .map(|(&client, _)| client)
                .collect();
            if fullscreen.is_empty() {
                self.mark_work_area();
                self.reconcile_work_area()?;
                self.publish_workspace_metadata()?;
            } else {
                if self.output_work_areas.len() <= 1 {
                    for client in fullscreen {
                        if let Some(state) = self.clients.get_mut(&client) {
                            state.set_outer(self.screen_rect);
                        }
                        self.apply_frame_geometry(client)?;
                        self.publish_window_state(client)?;
                    }
                }
                self.display_topology_dirty.mark();
            }
            return Ok(());
        }
        // Classify the observed window before touching placement. Frame,
        // client, and InputOnly children all resolve to one managed client
        // via `client_for`, so disambiguate with the authoritative frame id
        // and the input-child registry first.
        let Some(client_id) = self.client_for(event.window) else {
            return Ok(());
        };
        let (frame_id, expected_frame, mode) = match self.clients.get(&client_id) {
            Some(state) => (state.frame, state.placement.current, state.placement.mode),
            None => return Ok(()),
        };
        let _guard = flamewm_profiler::start("wm.configure.notify.observe");
        let extents = self.extents_for(client_id);
        let class = configure::classify_notify(
            event.window,
            frame_id,
            client_id,
            self.registry.lookup_by_xid(event.window).is_some(),
            false,
            true,
        );
        match class {
            configure::NotifyClass::FrameObserved => {
                // Expected frame observation: outer rect in root coords.
                configure_bump!(notify_frame, notify_frame_total);
                let observed = RootRect::new(
                    i32::from(event.x),
                    i32::from(event.y),
                    i32::from(event.width).max(1),
                    i32::from(event.height).max(1),
                );
                match configure::observe_frame(expected_frame, observed) {
                    configure::Observation::Current => {
                        configure_bump!(notify_expected, notify_expected_total);
                    }
                    configure::Observation::Mismatch => {
                        configure_bump!(notify_mismatch, notify_mismatch_total);
                        flamewm_debug::emit(
                            flamewm_debug::WM_CONFIGURE_MISMATCH,
                            std::time::Duration::from_secs(1),
                            || {
                                format!(
                                    "client={client_id} source=frame expected=({},{},{},{}) observed=({},{},{},{}) mode={mode:?}",
                                    expected_frame.x,
                                    expected_frame.y,
                                    expected_frame.w,
                                    expected_frame.h,
                                    observed.x,
                                    observed.y,
                                    observed.w,
                                    observed.h,
                                )
                            },
                        );
                    }
                }
            }
            configure::NotifyClass::ClientObserved => {
                // Expected client observation: local (0,titlebar) + interior size.
                configure_bump!(notify_client, notify_client_total);
                let (ox, oy, expected_w, expected_h) =
                    configure::expected_client_geometry(expected_frame, extents);
                match configure::observe_client(
                    expected_frame,
                    extents,
                    (
                        i32::from(event.x),
                        i32::from(event.y),
                        i32::from(event.width),
                        i32::from(event.height),
                    ),
                ) {
                    configure::Observation::Current => {
                        configure_bump!(notify_expected, notify_expected_total);
                    }
                    configure::Observation::Mismatch => {
                        configure_bump!(notify_mismatch, notify_mismatch_total);
                        flamewm_debug::emit(
                            flamewm_debug::WM_CONFIGURE_MISMATCH,
                            std::time::Duration::from_secs(1),
                            || {
                                format!(
                                    "client={client_id} source=client expected=({ox},{oy},{expected_w},{expected_h}) observed=({},{},{},{}) mode={mode:?}",
                                    event.x, event.y, event.width, event.height,
                                )
                            },
                        );
                    }
                }
            }
            configure::NotifyClass::InputChildObserved => {
                // Registered InputOnly child: WM-owned detail, never placement.
                configure_bump!(notify_input_child, notify_input_child_total);
                configure_bump!(notify_expected, notify_expected_total);
            }
            configure::NotifyClass::SyntheticEchoDrop | configure::NotifyClass::StaleUnknown => {}
        }
        emit_configure_summary();
        Ok(())
    }

    pub(super) fn handle_configure_request(
        &mut self,
        event: ConfigureRequestEvent,
    ) -> Result<(), ReplyError> {
        let _guard = flamewm_profiler::start("wm.configure.request.total");
        let Some(client_id) = self.client_for(event.window) else {
            // A tracked popup is override-redirect by construction. For the rest, `classify`
            // short-circuits every override-redirect window to Popup before reading types, so
            // the type-property round trip is only needed for a non-override-redirect window.
            let kind = if self.popup_windows.contains(&event.window) {
                WindowKind::Popup
            } else {
                // Both reads are needed to classify a normal untracked window. Send them
                // before awaiting either reply: one round trip instead of two serial RTTs.
                let attrs = self.conn.get_window_attributes(event.window)?;
                let types = self.conn.get_property(
                    false,
                    event.window,
                    self.atoms.net_wm_window_type,
                    AtomEnum::ATOM,
                    0,
                    16,
                )?;
                let override_redirect = attrs.reply()?.override_redirect;
                if let Some(kind) = override_redirect_kind(override_redirect) {
                    kind
                } else {
                    let types: Vec<Atom> = types
                        .reply()?
                        .value32()
                        .map_or_else(Vec::new, Iterator::collect);
                    classify(&self.atoms, &types, false)
                }
            };
            let mut aux =
                desktop_stack_policy(ConfigureWindowAux::from_configure_request(&event), kind);
            if kind == WindowKind::Dock && self.has_visible_fullscreen() {
                // A panel can move to a fullscreen output without requesting a restack.
                // Decide using its requested geometry, before applying the configure. A dock
                // destroyed meanwhile keeps its requested configure unchanged.
                let geometry = self
                    .conn
                    .get_geometry(event.window)
                    .ok()
                    .and_then(|request| request.reply().ok());
                if let Some(geometry) = geometry {
                    let previous = Rect::new(
                        i32::from(geometry.x),
                        i32::from(geometry.y),
                        u32::from(geometry.width),
                        u32::from(geometry.height),
                    );
                    let next = Rect::new(
                        aux.x.unwrap_or(i32::from(geometry.x)),
                        aux.y.unwrap_or(i32::from(geometry.y)),
                        aux.width.unwrap_or(u32::from(geometry.width)),
                        aux.height.unwrap_or(u32::from(geometry.height)),
                    );
                    let stack = std::cell::OnceCell::new();
                    let next_blocker = self.dock_fullscreen_blocker_at(next, self.active, &stack);
                    let requested_stack = aux.stack_mode.is_some();
                    let previous_blocker = if next_blocker.is_none() && !requested_stack {
                        self.dock_fullscreen_blocker_at(previous, self.active, &stack)
                    } else {
                        None
                    };
                    let order = if next_blocker.is_some() || previous_blocker.is_some() {
                        self.root_stack(&stack)
                    } else {
                        None
                    };
                    match dock_stack_change(
                        event.window,
                        previous_blocker,
                        next_blocker,
                        order,
                        requested_stack,
                    ) {
                        Some(DockStackChange::Below(frame)) => {
                            aux.sibling = Some(frame);
                            aux.stack_mode = Some(StackMode::BELOW);
                        }
                        Some(DockStackChange::Above) => {
                            aux.sibling = None;
                            aux.stack_mode = Some(StackMode::ABOVE);
                        }
                        None => {}
                    }
                }
            }
            self.conn.configure_window(event.window, &aux)?;
            // An unframed dock (the taskbar) may restack itself over a reveal strip. Fullscreen
            // protection can also add a stack mode to a geometry-only request, so decide from the
            // sent configure: an untouched geometry-only request leaves the strips on top, and
            // re-raising them would be duplicate per-event X work.
            if aux.stack_mode.is_some() {
                return self.raise_reveal_strips();
            }
            return Ok(());
        };
        let Some(controller) = self.controller_for(client_id) else {
            return Ok(());
        };
        configure_bump!(request_received, request_received_total);
        // Stack/sibling intent is orthogonal to the geometry decision:
        // carried alongside via configure policy, never flips accept/refuse.
        let has_stack = event.value_mask.contains(ConfigWindow::STACK_MODE);
        let stack = has_stack.then(|| {
            let frame = self
                .clients
                .get(&client_id)
                .map_or(client_id, |state| state.frame);
            let sibling = if event.value_mask.contains(ConfigWindow::SIBLING) && event.sibling != 0
            {
                self.client_for(event.sibling)
                    .and_then(|id| self.clients.get(&id).map(|state| state.frame))
                    .or(Some(event.sibling))
            } else {
                None
            };
            (frame, event.stack_mode, sibling)
        });
        // Single geometry policy: exactly one owner decides accept/refuse.
        let (decision, _) = configure::carry_stack_intent(
            configure::decide_request(&controller.session, controller.placement.mode),
            has_stack,
        );
        // Active gesture owns geometry, and WM-owned modes stay authoritative against client
        // geometry: acknowledge current root geometry, never mutate the frame from the request.
        if decision != configure::RequestDecision::AcceptOnce {
            if decision == configure::RequestDecision::RefuseInteractive {
                configure_bump!(
                    request_refused_interactive,
                    request_refused_interactive_total
                );
            } else {
                configure_bump!(request_refused_mode, request_refused_mode_total);
            }
            self.send_configure_notify(client_id)?;
            emit_configure_summary();
            if let Some((frame, mode, sibling)) = stack {
                self.restack(frame, mode, sibling)?;
                self.lift_switcher_cards()?;
                // Restack is event-terminal here: the batch-boundary flush publishes the
                // authoritative post-restack tree once, so no immediate QueryTree is needed.
                self.request_client_list_publish();
            }
            return Ok(());
        }
        let extents = controller.extents;
        let prev_root = frame_to_client_root(controller.placement.current, extents);
        let (prev_origin, prev_size) = (prev_root.origin(), prev_root.size_u32());
        let mask = event.value_mask;
        // ICCCM 4.1.5: ConfigureRequest coordinates from a top-level client
        // are in root coordinates irrespective of reparenting (verbatim
        // client-root origin; no frame-offset subtraction).
        let req_origin = configure::request_origin(
            mask.contains(ConfigWindow::X),
            mask.contains(ConfigWindow::Y),
            i32::from(event.x),
            i32::from(event.y),
            prev_origin,
        );
        let req_size = if mask.contains(ConfigWindow::WIDTH) || mask.contains(ConfigWindow::HEIGHT)
        {
            Some((
                if mask.contains(ConfigWindow::WIDTH) {
                    u32::from(event.width).max(1)
                } else {
                    prev_size.0
                },
                if mask.contains(ConfigWindow::HEIGHT) {
                    u32::from(event.height).max(1)
                } else {
                    prev_size.1
                },
            ))
        } else {
            None
        };
        let req = GeometryRequest {
            reason: GeometryReason::ClientConfigure,
            start: PlacementSnapshot {
                mode: controller.placement.mode,
                rect: controller.placement.current,
            },
            pointer_delta: (0, 0),
            edges: crate::frame::model::ResizeEdges::none(),
            work_area: controller.work_area,
            outputs: controller.outputs.as_slice(),
            hints: controller.hints,
            frame_extents: extents,
        };
        let origin_requested = mask.contains(ConfigWindow::X) || mask.contains(ConfigWindow::Y);
        let plan = plan_client_configure_explicit(&req, req_origin, req_size, origin_requested);
        if !plan.noop {
            configure_bump!(request_accepted, request_accepted_total);
            let mode = controller.placement.mode;
            let outer = crate::client::root_to_rect(plan.frame);
            // A request that restates the current outer rect (a stack-only or same-size configure)
            // owes no frame/client configure; the state and session still track the request.
            let geometry_changed = self
                .clients
                .get(&client_id)
                .is_none_or(|state| state.outer != outer);
            if let Some(state) = self.clients.get_mut(&client_id) {
                state.placement.mode = mode;
                state.placement.current = plan.frame;
                if mode == PlacementMode::Floating {
                    state.placement.floating_restore = plan.frame;
                }
                state.outer = outer;
            }
            if let Some(session) = self.sessions.get_mut(&client_id) {
                session.placement.current = plan.frame;
            }
            if geometry_changed {
                self.apply_frame_geometry(client_id)?;
            }
        }
        self.send_configure_notify(client_id)?;
        emit_configure_summary();
        if let Some((frame, mode, sibling)) = stack {
            self.restack(frame, mode, sibling)?;
            self.lift_switcher_cards()?;
            // Same as the refused path: defer to the batch boundary so the restacked tree is
            // read once, after every restack in the batch, preserving EWMH stacking order.
            self.request_client_list_publish();
        }
        Ok(())
    }

    /// EWMH `_NET_MOVERESIZE_WINDOW`: `data[0]` gravity/flags (bits 8-11 select x, y, width,
    /// height), `data[1..=4]` values. Re-enters the `ConfigureRequest` owner so geometry policy
    /// stays single. Gravity is ignored (shortcut: static gravity only; revisit when a client needs it).
    pub(super) fn handle_moveresize_window(
        &mut self,
        client: Window,
        data: [u32; 5],
    ) -> Result<(), ReplyError> {
        let event = ConfigureRequestEvent {
            response_type: 23,
            stack_mode: StackMode::ABOVE,
            sequence: 0,
            parent: self.screen().root,
            window: client,
            sibling: 0,
            x: super::rects::clamp_i16(data[1] as i32),
            y: super::rects::clamp_i16(data[2] as i32),
            width: super::rects::clamp_u16(data[3]),
            height: super::rects::clamp_u16(data[4]),
            border_width: 0,
            value_mask: moveresize_value_mask(data[0]),
        };
        self.handle_configure_request(event)
    }

    pub(super) fn restack(
        &self,
        window: Window,
        mode: StackMode,
        sibling: Option<Window>,
    ) -> Result<(), ReplyError> {
        let mut aux = ConfigureWindowAux::new().stack_mode(mode);
        if let Some(sibling) = sibling {
            aux = aux.sibling(sibling);
        }
        self.conn.configure_window(window, &aux)?;
        Ok(())
    }
}

/// Value mask for `_NET_MOVERESIZE_WINDOW` flags: bits 8, 9, 10, 11 select x, y, width, height.
fn moveresize_value_mask(flags: u32) -> ConfigWindow {
    [
        (8, ConfigWindow::X),
        (9, ConfigWindow::Y),
        (10, ConfigWindow::WIDTH),
        (11, ConfigWindow::HEIGHT),
    ]
    .into_iter()
    .filter(|(bit, _)| flags & (1 << bit) != 0)
    .fold(ConfigWindow::default(), |mask, (_, flag)| mask | flag)
}

#[cfg(test)]
mod moveresize_tests {
    use super::*;

    #[test]
    fn moveresize_flags_select_geometry_axes() {
        assert_eq!(
            moveresize_value_mask(0x0F00),
            ConfigWindow::X | ConfigWindow::Y | ConfigWindow::WIDTH | ConfigWindow::HEIGHT
        );
        assert_eq!(
            moveresize_value_mask(0x0300),
            ConfigWindow::X | ConfigWindow::Y
        );
        assert_eq!(moveresize_value_mask(0x0000), ConfigWindow::default());
        assert_eq!(
            moveresize_value_mask(0x0007),
            ConfigWindow::default(),
            "gravity bits are not axes"
        );
    }

    #[test]
    fn override_redirect_short_circuits_type_classification() {
        assert_eq!(override_redirect_kind(true), Some(WindowKind::Popup));
        assert_eq!(override_redirect_kind(false), None);
    }

    #[test]
    fn geometry_on_an_unblocked_output_preserves_the_stack() {
        assert_eq!(
            dock_stack_change(20, None, None, Some(&[10, 20, 30]), false),
            None
        );
    }

    #[test]
    fn remaining_on_a_fullscreen_output_preserves_a_correct_stack() {
        assert_eq!(
            dock_stack_change(20, Some(30), Some(30), Some(&[10, 20, 30]), false),
            None
        );
        assert_eq!(
            dock_stack_change(20, Some(30), Some(30), Some(&[10, 30, 20]), false),
            Some(DockStackChange::Below(30))
        );
    }

    #[test]
    fn moving_between_fullscreen_and_unblocked_outputs_restores_only_when_needed() {
        let stack = [10, 20, 30];
        assert_eq!(
            dock_stack_change(20, None, Some(30), Some(&stack), false),
            None
        );
        assert_eq!(
            dock_stack_change(20, None, Some(10), Some(&stack), false),
            Some(DockStackChange::Below(10))
        );
        assert_eq!(
            dock_stack_change(20, Some(30), None, Some(&stack), false),
            Some(DockStackChange::Above)
        );
        assert_eq!(
            dock_stack_change(20, Some(30), None, Some(&[10, 30, 20]), false),
            None
        );
    }

    #[test]
    fn explicit_restacks_cannot_raise_a_dock_over_its_blocker() {
        assert_eq!(
            dock_stack_change(20, Some(30), Some(30), Some(&[10, 20, 30]), true),
            Some(DockStackChange::Below(30))
        );
        assert_eq!(dock_stack_change(20, Some(30), None, None, true), None);
        assert_eq!(
            dock_stack_change(20, None, Some(30), None, false),
            Some(DockStackChange::Below(30))
        );
    }
}
