use super::overflow_keys::{
    menu_row_actions, overflow_activation_index, overflow_menu_closes_on, overflow_menu_step,
};
use super::*;
use flamewm_integrations_linux::network_manager::MAX_WIFI_SECRET_BYTES;

impl ShellLoop {
    /// Applies root presses seen by the quick-popup observer. A press outside every
    /// quick popup dismisses the open quick popup and latches its group, so the
    /// opener release of the same click is consumed instead of reopening it.
    pub(crate) fn drain_raw_press_observations(&mut self, runtime: &mut SurfaceRuntime) {
        for observation in runtime.take_raw_press_observations() {
            let Some(kind) = self.quick_kind_open else {
                break;
            };
            if !raw_press_is_outside_quick_popups(observation.child_window_title.as_deref()) {
                continue;
            }
            self.popup_machine.handle(
                PopupEvent::Dismissed {
                    group: Some(quick_popup_group(kind)),
                },
                Instant::now(),
            );
            self.close_quick_control_nonfatal();
        }
    }

    pub(crate) fn route_event(
        &mut self,
        event: SurfaceEvent,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // File drags over a hover-only taskbar: never a click, never the dock.
        if self.route_file_drag_hover(&event, Instant::now()) {
            return Ok(());
        }
        if Some(event.surface) == self.dock_surface {
            return self.route_dock_event(runtime, &event);
        }
        if Some(event.surface) == self.dock_stage.reveal {
            self.route_dock_reveal(runtime, &event);
            return Ok(());
        }
        if Some(event.surface) == self.dock_menu {
            return self.route_dock_menu_event(runtime, &event);
        }
        if Some(event.surface) == self.dock_preview {
            return self.route_dock_preview_event(runtime, &event);
        }
        if self.dock_preview_entry.is_some()
            && crate::notification_center::is_escape_key(
                &event.action.action,
                event.action.text.as_deref(),
            )
        {
            self.dismiss_dock_preview(runtime);
            return Ok(());
        }
        let output = match resolve_interaction_origin(self.surfaces.input_output(event.surface)) {
            InteractionOrigin::Ignore => return Ok(()),
            InteractionOrigin::Output(output) => output,
        };
        let action = event.action.action.as_str();
        // never activate on Secondary.
        let button = PointerButton::from_raw_x(event.action.button);
        // Hover over a task or tray item node is owned by the render layer's `:hover`
        // style: the backend repaints the old and new node only when the hovered node
        // changes, and this handler changes nothing on either side. Resolve it here,
        // before the snapshot/selection/drain prelude, so the per-motion repeat over
        // the same node costs no snapshot handle, output scans or press drain. A press
        // observation cannot precede the press event that queued it, and that event
        // still drains it below, so skipping the drain on hover drops no dismissal.
        if event.action.phase == ActionPhase::Hover
            && !matches!(button, PointerButton::WheelUp | PointerButton::WheelDown)
            && self.task_drag.is_none()
            && (slot_of(action, "task.slot.").is_some()
                || action.starts_with(flamewm_shell::tray_host::SLOT_ACTION_PREFIX))
        {
            if let Some(slot) = slot_of(action, "task.slot.") {
                let inside = event.action.inside;
                self.route_task_tip_hover(runtime, event.surface, slot, inside, Instant::now());
            }
            if !self.surfaces.is_media_open() && self.media_focus.is_some() {
                self.media_focus = None;
            }
            return Ok(());
        }
        // Pointer motion dominates this route. One snapshot borrow serves the connectivity check
        // and the interaction context; its last use precedes the `&mut` shell call below, so no
        // refcount bump is needed.
        let snapshot = self.shell.snapshot();
        if !interaction_origin_is_connected(
            &output,
            snapshot
                .displays
                .outputs
                .iter()
                .map(|candidate| (&candidate.id, candidate.connected)),
        ) || !self.surfaces.select_panel_output(&output)
        {
            return Ok(());
        }
        let interaction = InteractionContext {
            source_surface: event.surface,
            output: output.clone(),
            display_generation: snapshot.displays.generation,
            panels_revision: snapshot.panels.revision,
        };
        self.shell.select_panel_output(output.clone());
        // Presses are queued during the same reactor step, ahead of this release.
        self.drain_raw_press_observations(runtime);
        if event.action.phase == ActionPhase::Press {
            self.dismiss_taskbar_tip(runtime);
            if let Some(slot) = slot_of(action, "task.slot.") {
                self.capture_task_target_for_output(slot, &output);
            } else {
                self.task_press_target = None;
            }
        } else if !release_keeps_task_press(
            event.action.phase,
            event.action.inside,
            action,
            self.task_drag.is_some(),
        ) {
            self.task_press_target = None;
        }
        // Wheel ticks arrive as the hit node's action name plus the wheel button (any phase);
        // the separate "scroll" event for the same tick matches neither branch below.
        if matches!(button, PointerButton::WheelUp | PointerButton::WheelDown)
            && self.start_open
            && slot_of(action, "start.app.").is_some()
        {
            // Start application list: 3 rows per tick, clamped by the list itself.
            let delta = if button == PointerButton::WheelUp {
                -crate::projection::START_WHEEL_ROWS
            } else {
                crate::projection::START_WHEEL_ROWS
            };
            self.wheel_start_list(runtime, delta)?;
            return Ok(());
        }
        if matches!(button, PointerButton::WheelUp | PointerButton::WheelDown) {
            if let Some(slot) = slot_of(action, "task.slot.") {
                // Per-app volume: one notch over a task button steps that app's playback stream.
                let up = button == PointerButton::WheelUp;
                let cap = self.audio_settings.max_percent();
                let snapshot = self.shell.snapshot();
                let request = self
                    .shell
                    .task_target_for_slot_on_output(slot, &output)
                    .and_then(|target| {
                        flamewm_shell::taskbar::tasks::app_volume::app_volume_request(
                            &snapshot.system,
                            target.app_id.0.as_str(),
                            cap,
                            up,
                        )
                    });
                if let Some(request) = request {
                    self.submit(request);
                }
                return Ok(());
            }
            // One step per wheel tick: the node-targeted event is delivered once per X tick.
            // The request is enqueued on the control dispatcher; the OSD follows the snapshot.
            if action == TRAY_VOLUME_ACTION {
                let cap = self.audio_settings.max_percent();
                let up = button == PointerButton::WheelUp;
                let snapshot = self.shell.snapshot();
                if let Some(request) = flamewm_shell::taskbar::status::audio::wheel_volume_request(
                    &snapshot.system,
                    cap,
                    up,
                ) {
                    // A muted default sink is unmuted once before the wheel write (slider rule).
                    if let Some(unmute) = flamewm_shell::quick_controls::host::default_sink_unmute(
                        &snapshot.system,
                        &mut self.wheel_unmute_sent,
                    ) {
                        self.submit(unmute);
                    }
                    self.submit(request);
                }
            }
            return Ok(());
        }
        if self.route_start_app_drag(&event, runtime)? {
            return Ok(());
        }
        let release_inside = event.action.phase == ActionPhase::Release && event.action.inside;
        if release_inside && matches!(button, PointerButton::Secondary) {
            if action == flamewm_shell::notification_center::OPEN_ACTION {
                // The bell host leaves secondary release for the shared menu router.
                return self.route_secondary(&event, runtime, &interaction);
            }
            return self.route_secondary(&event, runtime, &interaction);
        }
        if self.route_task_drag(&event, runtime, &output) {
            return Ok(());
        }
        // Middle release on a task slot opens a new instance; it must not reach the
        // non-primary drop below, which would discard it.
        if release_inside && button == PointerButton::Middle {
            if let Some(slot) = slot_of(action, "task.slot.") {
                return self.middle_click_task_slot(runtime, slot);
            }
        }
        // ESC-V3: keyboard events carry button 0; gating them as
        // non-primary pointer releases drops every real Escape press
        // before the keyboard arms below. Exempt them here.
        let is_keyboard = action == "keyboard.input";
        if non_primary_release_is_dropped(
            action,
            event.action.phase == ActionPhase::Release,
            button,
        ) {
            return Ok(());
        }
        if action == "keyboard.input" && event.action.phase == ActionPhase::Release {
            let input = event.action.text.as_deref().unwrap_or_default();
            if self.surfaces.is_polkit_open() {
                return self.route_polkit_text(runtime, input);
            }
            if self.surfaces.is_bluetooth_open() {
                return self.route_bluetooth_text(runtime, input);
            }
            // Clipboard history search: printable text and Backspace. Escape and Return fall through.
            if self.route_clipboard_text(runtime, input)? {
                return Ok(());
            }
            // Start with a query: the Start branch below clears it; the generic close must not run first.
            // In All Programs with no query, Escape returns to Categories instead of closing.
            let in_all_programs = self.start_open
                && self.start_model.view == flamewm_shell_core::start_menu::StartView::AllPrograms;
            // An open confirm strip takes Escape first: it drops the question and keeps Start open.
            if input == "\u{1b}" && self.start_model.session_confirm().is_some() {
                self.cancel_start_session_confirm(runtime)?;
                return Ok(());
            }
            // Escape returns from the flyout to the rail first; a second Escape closes Start.
            if input == "\u{1b}"
                && self.start_open
                && self.surfaces.is_start_group_open()
                && self.surfaces.is_start_flyout_shown()
                && self.start_query.is_empty()
                && !in_all_programs
                && self
                    .shell
                    .snapshot()
                    .system
                    .network
                    .pending_secret
                    .is_none()
            {
                self.close_start_flyout(runtime)?;
                return Ok(());
            }
            if input == "\u{1b}"
                && !escape_clears_start_query(self.start_open, &self.start_query)
                && !in_all_programs
            {
                if let Some(request) = self.network_secret_request(false) {
                    self.submit(request);
                }
                self.clear_network_secret(runtime)?;
                self.start_query.clear();
                self.start_scroll = 0;
                self.close_quick_control_nonfatal();
                return self.close_transients(runtime);
            }
            if self
                .shell
                .snapshot()
                .system
                .network
                .pending_secret
                .is_some()
            {
                match input {
                    "\u{8}" => {
                        self.network_secret.pop();
                    }
                    "\n" => {
                        if let Some(request) = self.network_secret_request(true) {
                            self.submit(request);
                            self.clear_network_secret(runtime)?;
                        }
                    }
                    // A pasted newline or Tab must not reach the secret submitted to the helper; drop
                    // control characters and keep the rest, like the polkit password field.
                    value if !value.is_empty() => {
                        // The byte cap in `push_within_limit` keeps a huge paste or a held key
                        // from growing the buffer, and the per-event mask rebuild, without limit.
                        // Every char is at least one byte, so taking `MAX_WIFI_SECRET_BYTES` chars
                        // keeps everything the cap could accept while bounding this copy too.
                        let mut clean: String = value
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(MAX_WIFI_SECRET_BYTES)
                            .collect();
                        self.network_secret.push_within_limit(&clean);
                        flamewm_api::system::wipe_secret_string(&mut clean);
                    }
                    _ => {}
                }
                self.project_network_secret(runtime)?;
                return Ok(());
            }
        }
        // While the password card is open, start-menu key presses (Enter launches the first app,
        // Space fires a session row) must not act on what the user types into the card.
        if action == "__flamewm.ui.key" && self.surfaces.is_polkit_open() {
            return Ok(());
        }
        let typed = (is_keyboard && event.action.phase == ActionPhase::Release)
            .then_some(event.action.text.as_deref())
            .flatten();
        let key_press = action == "__flamewm.ui.key" && event.action.phase == ActionPhase::Press;
        // Only keyboard menu navigation or activation reads these rows. Pointer, wheel and hover
        // events (the bulk of the stream) must not allocate one action string per menu row.
        let menu_rows = if key_press || typed.is_some_and(|text| matches!(text, "\n" | "\r" | " "))
        {
            menu_row_actions(self.context_menu.as_ref(), self.shell.snapshot())
        } else {
            Vec::new()
        };
        let overflow_rows = menu_rows.len();
        if key_press {
            let payload = event.action.text.as_deref().unwrap_or_default();
            // The confirmation is a dialog, not a menu: Tab walks Cancel and Ok
            // instead of leaving (and closing) the popup.
            let confirming = matches!(
                self.context_menu.as_ref().map(|menu| &menu.kind),
                Some(crate::ContextMenuKind::StatusDisableConfirm { .. })
            );
            if confirming {
                if let Some(next) =
                    crate::focus_keys::tab_focus_after(payload, self.overflow_row, overflow_rows)
                {
                    self.overflow_row = Some(next);
                    return self.project_overflow_menu(runtime);
                }
            }
            if overflow_menu_closes_on(payload, overflow_rows) {
                return self.close_transients(runtime);
            }
            if let Some(next) = overflow_menu_step(payload, overflow_rows, self.overflow_row) {
                self.overflow_row = Some(next);
                return self.project_overflow_menu(runtime);
            }
        }
        if self.surfaces.is_bluetooth_open()
            && action == "__flamewm.ui.key"
            && event.action.phase == ActionPhase::Press
        {
            // Pairing card: Tab leaves the PIN field into the buttons and walks them.
            let payload = event.action.text.as_deref().unwrap_or_default();
            let focus = self.bluetooth_dialog.borrow().focus();
            if let Some(next) = crate::bluetooth_dialog::tab_focus_after_key(payload, focus) {
                self.bluetooth_dialog.borrow_mut().set_focus(Some(next));
                return self.sync_bluetooth(runtime);
            }
        }
        if !self.surfaces.is_media_open() {
            self.media_focus = None;
        }
        if self.surfaces.is_media_open() {
            // Media card focus: Tab walks the transport stops; Enter or Space on a focused stop
            // activates it and keeps focus there. Escape closes the card on the generic path.
            if action == "__flamewm.ui.key" && event.action.phase == ActionPhase::Press {
                let payload = event.action.text.as_deref().unwrap_or_default();
                if let Some(next) = super::media_keys::media_focus_after_tab(
                    payload,
                    self.media_focus,
                    super::media_keys::MEDIA_FOCUS_STOPS,
                ) {
                    self.media_focus = Some(next);
                    return self.project_media_focus(runtime);
                }
            }
            if let Some(media_action) = super::media_keys::media_activation(typed, self.media_focus)
            {
                if let Some(request) = self.context_system_request(media_action) {
                    self.submit(request);
                }
                return Ok(());
            }
        }
        if let Some(index) = overflow_activation_index(typed, overflow_rows, self.overflow_row) {
            self.activate_menu_row(runtime, &menu_rows[index])?;
            return self.apply_controls(runtime);
        }
        // The rail owns the one Start grab, but the flyout popup is part of the same group:
        // a press there arrives as an outside release on the rail and must not dismiss Start.
        if action == OUTSIDE_RELEASE_ACTION
            && self.surfaces.is_start_group_open()
            && self.surfaces.is_start_flyout_shown()
        {
            if let Ok(origin) = runtime.surface_device_rect(event.surface) {
                let scale = runtime.surface_ui_scale(event.surface).unwrap_or(1.0);
                let x = origin.x + event.action.x * scale;
                let y = origin.y + event.action.y * scale;
                let inside = |rx: f32, ry: f32, rw: f32, rh: f32| {
                    x >= rx && y >= ry && x < rx + rw && y < ry + rh
                };
                let start_inside = runtime
                    .surface_device_rect(self.surfaces.start)
                    .is_ok_and(|r| inside(r.x, r.y, r.width, r.height));
                let flyout_inside = runtime
                    .surface_device_rect(self.surfaces.start_flyout)
                    .is_ok_and(|r| inside(r.x, r.y, r.width, r.height));
                // The rail owns the pointer grab. A release over the separate
                // Power flyout can therefore arrive as an outside release on
                // the rail. Resolve the actual row before consuming it.
                if flyout_inside
                    && event.action.button == 1
                    && self.start_category == flamewm_shell::start::StartCategory::Power
                    && self.start_query.trim().is_empty()
                    && self.start_model.view
                        != flamewm_shell_core::start_menu::StartView::AllPrograms
                {
                    let flyout = runtime.surface_device_rect(self.surfaces.start_flyout)?;
                    let scale = runtime
                        .surface_ui_scale(self.surfaces.start_flyout)?
                        .max(0.01);
                    let viewport = (flyout.width / scale, flyout.height / scale);
                    let point = ((x - flyout.x) / scale, (y - flyout.y) / scale);
                    // While the confirm strip is open the Power rows are hidden, so only its two
                    // buttons can be under the pointer.
                    let confirming = self.start_model.session_confirm().is_some();
                    let capabilities = self.shell.snapshot().session;
                    let action = runtime.with_document(self.surfaces.start_flyout, |document| {
                        let hit = |node: &str| {
                            document
                                .layout_box(node, viewport)
                                .is_some_and(|(x, y, w, h)| {
                                    point.0 >= x
                                        && point.0 < x + w
                                        && point.1 >= y
                                        && point.1 < y + h
                                })
                        };
                        if confirming {
                            return Ok([
                                ("start-confirm-ok", "session.confirm"),
                                ("start-confirm-cancel", "session.cancel"),
                            ]
                            .into_iter()
                            .find(|button| hit(button.0))
                            .map(|button| button.1));
                        }
                        Ok(crate::entry::app::SessionRow::ALL
                            .into_iter()
                            .find(|row| row.available(capabilities) && hit(row.node_id()))
                            .map(crate::entry::app::SessionRow::action_id))
                    })?;
                    if let Some(action) = action {
                        self.shell
                            .dispatch_with_context(action, interaction.clone());
                        self.apply_controls(runtime)?;
                    }
                    return Ok(());
                }
                if start_inside || flyout_inside {
                    return Ok(());
                }
            }
        }
        if crate::input_trace::enabled()
            && (self.context_menu.is_some()
                || action.starts_with("status.")
                || action == OUTSIDE_RELEASE_ACTION)
        {
            let scale = runtime.surface_ui_scale(event.surface).unwrap_or(1.0);
            let rect = runtime.surface_device_rect(event.surface).ok();
            crate::input_trace::trace!(
                "route action={} phase={:?} inside={} x={:.1} y={:.1} scale={scale} surface_dev={:?} output={:?} menu_open={}",
                action,
                event.action.phase,
                event.action.inside,
                event.action.x,
                event.action.y,
                rect.map(|r| (r.x, r.y, r.width, r.height)),
                self.surfaces.input_output(event.surface),
                self.context_menu.is_some(),
            );
        }
        let mut decision = outside_release_decision(
            action,
            event.action.phase == ActionPhase::Release,
            is_keyboard,
            event.action.inside,
            self.quick_audio_open,
        );
        // The flyout's pointer grab delivers the release of a press that began inside it. A row
        // that reflows the flyout (Power's confirm strip replaces the rows) moves the flyout under
        // the pointer, so that release arrives "outside". It is the same click: it must not close Start.
        if decision == OutsideReleaseDecision::Close
            && action != OUTSIDE_RELEASE_ACTION
            && event.surface == self.surfaces.start_flyout
            && self.surfaces.is_start_flyout_shown()
        {
            decision = OutsideReleaseDecision::Ignore;
        }
        if event.action.phase == ActionPhase::Release
            && event.action.inside
            && self
                .popup_machine
                .handle(PopupEvent::OpenerRelease { action }, Instant::now())
                == PopupOutcome::Consumed
        {
            return Ok(());
        }
        match decision {
            OutsideReleaseDecision::Ignore => {}
            // Toggle-closed and close share the same teardown; the early
            // return is what prevents the same-turn OpenPopover reopen.
            OutsideReleaseDecision::Close | OutsideReleaseDecision::ToggleTrayVolumeClosed => {
                let group = self.open_popup_group();
                let now = Instant::now();
                self.popup_machine
                    .handle(PopupEvent::Dismissed { group }, now);
                // A context menu closed by this release: its trigger's release in the same click must not reopen it.
                self.popup_machine.handle(
                    PopupEvent::MenuDismissed {
                        closed: self.context_menu.as_ref().map(|menu| &menu.kind),
                    },
                    now,
                );
                self.shell.dispatch("popover.close");
                // C04: geometry-invalidating or menu-opening paths also drop
                // any helper popup on the same turn (nonfatal, loop survives).
                self.close_quick_control_nonfatal();
                return self.apply_controls(runtime);
            }
        }

        if event.action.phase == ActionPhase::Release && event.action.inside {
            if action.starts_with("polkit.") && self.surfaces.is_polkit_open() {
                return self.route_polkit_action(runtime, action, event.action.text.as_deref());
            }
            if action.starts_with("bluetooth.") && self.surfaces.is_bluetooth_open() {
                return self.route_bluetooth_action(runtime, action);
            }
            if action == crate::assistant_popover::ACTION {
                self.shell.dispatch("popover.close");
                self.close_quick_control_nonfatal();
                if let Some(panel) = self.surfaces.panel_for_output(&output) {
                    if let Err(error) = crate::assistant_popover::launch(runtime, panel) {
                        flamewm_api::diag_eprintln!("flamewm-shell: {error}");
                    }
                }
                return self.apply_controls(runtime);
            }
            if let Some(request) = self.context_system_request(action) {
                self.submit(request);
                if action == "network.secret.submit" || action == "network.secret.cancel" {
                    self.clear_network_secret(runtime)?;
                }
                return Ok(());
            }
            let handled = self.activate_menu_row(runtime, action)?;
            crate::input_trace::trace!(
                "row action={} handled={} menu_open={}",
                action,
                handled,
                self.context_menu.is_some()
            );
            if handled {
                return self.apply_controls(runtime);
            }
        }

        if action == "start.search"
            && event.action.phase == ActionPhase::Release
            && event.action.inside
        {
            // C07: start open via the search affordance owns the same
            // start total as the ToggleStart path. F10: read current
            // context generation; refuse on inconsistency.
            self.note_popup_generation("start");
            if self.refuse_popup_on_inconsistent_geometry().is_some() {
                return Ok(());
            }
            self.forget_closed_context_menu(runtime)?;
            self.start_open = true;
            self.start_selection.reset();
            self.start_scroll = 0;
            let started = Instant::now();
            let _total = shell_stage!("shell.start.open.total");
            self.project_start_for_present(runtime)?;
            let _measure = shell_stage!("shell.start.open.measure");
            let _place = shell_stage!("shell.start.open.place");
            let _prepare = shell_stage!("shell.start.open.prepare");
            let opened = self
                .surfaces
                .open_start_group_for_output(runtime, &interaction.output);
            let _present = shell_stage!("shell.start.open.present");
            shell_slow_note("start", started);
            match opened {
                Ok(()) => {}
                Err(error) if is_popup_refusal(&error) => {}
                Err(error) => return Err(UiBackendError::Renderer(error)),
            }
            self.sync_start_flyout(runtime)?;
            return Ok(());
        }

        // Launcher owns text, navigation and row activation while open. Escape is
        // handled above by the generic keyboard path (close_transients).
        if action == "keyboard.input"
            && event.action.phase == ActionPhase::Release
            && event.action.inside
            && self
                .route_launcher_text(runtime, event.action.text.as_deref().unwrap_or_default())?
        {
            return Ok(());
        }
        if action == "__flamewm.ui.key" && event.action.phase == ActionPhase::Press {
            let payload = event.action.text.as_deref().unwrap_or_default();
            if self.route_clipboard_key(runtime, payload)?
                || self.route_launcher_key(runtime, payload)?
            {
                return Ok(());
            }
        }
        if action == "__flamewm.ui.key"
            && event.action.phase == ActionPhase::Press
            && self.start_open
        {
            let payload = event.action.text.as_deref().unwrap_or_default();
            if let Some((modifiers, key)) = flamewm_shell::launcher::parse_typed_key(payload) {
                // KDE rail: Right opens the selected category and moves into its flyout. Left
                // leaves the flyout for the rail first; on the rail it closes the flyout.
                if key == "Right" {
                    if !self.start_in_flyout_selection() {
                        self.enter_start_flyout(runtime)?;
                    }
                    return Ok(());
                }
                if key == "Left" {
                    if self.start_in_flyout_selection() {
                        self.leave_start_flyout_selection(runtime)?;
                    } else {
                        self.close_start_flyout(runtime)?;
                    }
                    return Ok(());
                }
                if key == "Space" || key == "space" {
                    // Space activates only a highlighted session row (same dispatch as a
                    // pointer release on it); with none highlighted it keeps its old
                    // fall-through, so app rows and the query text path are unchanged.
                    if let Some(row) = self.start_session_keyboard_row() {
                        self.shell
                            .dispatch_with_context(row.action_id(), interaction.clone());
                        self.apply_controls(runtime)?;
                        return Ok(());
                    }
                }
                if key == "Return" || key == "KP_Enter" {
                    // An open confirm strip takes Enter as its confirm button, like the lock
                    // screen does while its password field is empty; typed text keeps Enter.
                    if self.start_model.session_confirm().is_some()
                        && self.start_query.trim().is_empty()
                    {
                        self.confirm_start_session(runtime)?;
                        return Ok(());
                    }
                    // A highlighted session row owns Enter ahead of the app slot: dispatch
                    // its action id exactly as a pointer release on the row does below.
                    if let Some(row) = self.start_session_keyboard_row() {
                        self.shell
                            .dispatch_with_context(row.action_id(), interaction.clone());
                        self.apply_controls(runtime)?;
                        return Ok(());
                    }
                    let on_rail = !self.start_in_flyout_selection()
                        && self.start_query.trim().is_empty()
                        && self.start_model.view
                            == flamewm_shell_core::start_menu::StartView::Categories;
                    if start_enter_opens_flyout(
                        self.start_category,
                        &self.start_query,
                        self.start_model.view,
                    ) || on_rail
                    {
                        // Enter on the rail is Right: open the category and move into it.
                        self.enter_start_flyout(runtime)?;
                    } else {
                        self.launch_start_slot(
                            runtime,
                            self.start_selection.highlighted().unwrap_or(0),
                        )?;
                    }
                    return Ok(());
                }
                if key == "Tab" || key == "ISO_Left_Tab" {
                    let backwards = key == "ISO_Left_Tab"
                        || flamewm_api::chord::chord_tokens(modifiers)
                            .any(|modifier| modifier == "Shift");
                    self.move_start_selection(runtime, if backwards { -1 } else { 1 })?;
                    return Ok(());
                }
                if let Some(delta) = flamewm_shell::launcher::navigation_delta(modifiers, key) {
                    self.move_start_selection(runtime, delta)?;
                    return Ok(());
                }
            }
        }
        if let Some(slot) = slot_of(action, "launcher.app.") {
            match event.action.phase {
                ActionPhase::Press => {
                    // Pair the coming release with the session this press actually saw.
                    self.launcher_press_generation = if event.action.inside {
                        self.active_launcher_lease_sequence()
                    } else {
                        None
                    };
                }
                ActionPhase::Release => {
                    // A release claims only when its press belonged to the session that is
                    // still open: a stale release queued by an earlier session compares
                    // against that session's generation, not the one open now.
                    let pressed = self.launcher_press_generation.take();
                    if event.action.inside
                        && pressed.is_some()
                        && pressed == self.active_launcher_lease_sequence()
                    {
                        self.click_launcher_row(runtime, slot)?;
                    }
                }
                ActionPhase::Hover if event.action.inside => {
                    self.route_launcher_hover(runtime, slot)?;
                }
                ActionPhase::Hover => self.route_launcher_leave(runtime)?,
                ActionPhase::Motion => {}
            }
            return Ok(());
        }

        // Clipboard history: a row pastes its entry on release inside; "Clear all" arms on the first
        // release and clears on the second. Presses are not acted on, so a press that starts outside and
        // ends inside does nothing.
        if let Some(slot) = slot_of(action, "clipboard.row.") {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                self.click_clipboard_row(runtime, slot)?;
            }
            return Ok(());
        }
        if action == "clipboard.clear" {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                self.click_clipboard_clear(runtime)?;
            }
            return Ok(());
        }

        if action == "keyboard.input"
            && event.action.phase == ActionPhase::Release
            && event.action.inside
            && self.start_open
        {
            let input = event.action.text.as_deref().unwrap_or_default();
            match input {
                "\u{8}" => {
                    // Backspace on an empty query leaves All Programs for Categories.
                    let back = crate::projection::view_after_back(
                        self.start_model.view,
                        self.start_query.is_empty(),
                    );
                    if let Some(view) = back {
                        self.start_model.view = view;
                    }
                    let before = self.start_search_rows();
                    self.start_query.pop();
                    self.start_selection.reset();
                    self.start_scroll = 0;
                    self.project_start_query(runtime, before)?;
                }
                "\u{1b}" => {
                    if let Some(view) = crate::projection::view_after_back(
                        self.start_model.view,
                        self.start_query.is_empty(),
                    ) {
                        self.start_model.view = view;
                        self.start_selection.reset();
                        self.start_scroll = 0;
                        self.project_start(runtime)?;
                    } else if self.start_query.is_empty() {
                        self.close_transients(runtime)?;
                    } else {
                        self.start_query.clear();
                        self.start_selection.reset();
                        self.start_scroll = 0;
                        self.project_start(runtime)?;
                    }
                }
                // Return launches on the typed-key path above; this text copy must not launch again.
                "\n" => {}
                // Space already activated a highlighted session row on the ui.key Press
                // path; its typed copy must not also land in the query.
                " " if self.start_session_keyboard_row().is_some() => {}
                value if !value.is_empty() => {
                    let before = self.start_search_rows();
                    if extend_start_query(&mut self.start_query, value) {
                        self.start_selection.reset();
                        self.start_scroll = 0;
                        self.project_start_query(runtime, before)?;
                    }
                }
                _ => {}
            }
            return Ok(());
        }

        if action == "desktop.show" {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                let (requests, saved) = flamewm_shell::taskbar::show_desktop::plan(
                    &self.shell.snapshot().windows,
                    &self.desktop_hidden,
                );
                self.desktop_hidden = saved;
                for request in requests {
                    self.submit(request);
                }
            }
            return Ok(());
        }

        if let Some(view_action) = flamewm_shell::start::view_for_action(action) {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                self.apply_start_view(runtime, view_action)?;
            }
            return Ok(());
        }

        if let Some(slot) = slot_of(action, "start.app.") {
            if event.action.inside {
                match event.action.phase {
                    ActionPhase::Release => self.launch_start_slot(runtime, slot)?,
                    ActionPhase::Hover => self.hover_start_slot(runtime, slot)?,
                    _ => {}
                }
            } else if event.action.phase == ActionPhase::Hover {
                self.start_view.cancel_hover();
                self.reset_start_selection(runtime)?;
            }
            return Ok(());
        }

        // Session rows are named buttons, not app slots: hover records the row's
        // identity in the start view state (the paint that consumes it is V23-25b).
        // Leave clears it through the same reset a category switch uses. Every other
        // phase falls through to the generic dispatch below, which owns the release.
        if event.action.phase == ActionPhase::Hover
            && self.hover_start_session_action(runtime, action, event.action.inside)?
        {
            return Ok(());
        }

        if action == "task.overflow" {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                if let Some(pointer) = self.surfaces.root_pointer_for_output(
                    runtime,
                    &output,
                    event.action.x,
                    event.action.y,
                ) {
                    self.shell.open_task_overflow_menu(Some(pointer));
                    self.close_quick_control_nonfatal();
                    return self.apply_controls(runtime);
                }
            }
            return Ok(());
        }

        if let Some(slot) = slot_of(action, "task.slot.") {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                self.click_task_slot(runtime, slot)?;
            }
            return Ok(());
        }

        if action.starts_with("workspace-") || action.starts_with("workspace.") {
            if event.action.phase == ActionPhase::Release && event.action.inside {
                // C07: workspace action owns one operation. The normal path
                // performs no control fetch; the fetch counter stays 0.
                let started = Instant::now();
                {
                    let _submit = shell_stage!("shell.workspace.action.submit");
                    match self.shell.control_request_for_action(action) {
                        Some(request) => self.submit(request),
                        None => self.note_ignored_workspace_click(action),
                    }
                }
                {
                    let _apply = shell_stage!("shell.workspace.action.signal.apply");
                    // C04: workspace change invalidates the helper anchor.
                    self.close_quick_control_nonfatal();
                }
                {
                    let _project = shell_stage!("shell.workspace.action.project");
                }
                shell_slow_note("workspace", started);
            }
            return Ok(());
        }

        let category_hover = event.action.phase == ActionPhase::Hover
            && event.action.inside
            && action.starts_with("start.category.");
        if category_hover {
            // Search mode owns the rail: the category rows are replaced, so a hover must not
            // switch category or open the flyout while a query is typed.
            if !self.start_query.trim().is_empty() {
                return Ok(());
            }
            // Moving from the app list onto the category rail leaves the list.
            self.reset_start_selection(runtime)?;
            // Same-view hovers are free; only a real target change updates
            // state and reprojects ONE unified document.
            let Some(target) = flamewm_shell::start::category_for_action(action) else {
                return Ok(());
            };
            // Same view, category and query hovers are free; a view switch re-enables the
            // first hover so returning from All Programs still opens the flyout. The note
            // alone cannot prove that: Left/Right change the category without touching it.
            let note_redundant =
                !self
                    .start_view
                    .note_start_view(self.start_model.view, target, &self.start_query);
            // The note only proves the hover repeated; the flyout must also really be showing
            // this category now. Keyboard moves, a rebuilt model or a hidden flyout otherwise
            // leave the column empty until the Start menu is closed and reopened.
            if note_redundant
                && self.start_category == target
                && self.start_model.view == flamewm_shell_core::start_menu::StartView::Categories
                && self.start_flyout_shows(target)
            {
                return Ok(());
            }
            self.start_scroll = 0;
            let transition = flamewm_profiler::ProfilePoint::new("shell.category_transition");
            let _s = transition.start();
            self.shell
                .dispatch_with_context(action, interaction.clone());
            self.apply_controls(runtime)?;
            // The category projection requested by the note above has landed: only now may
            // the same hover be treated as redundant. A failed projection returns early,
            // leaving the note stale so the next hover retries.
            self.start_view.mark_projected();
            return Ok(());
        }
        if event.action.phase == ActionPhase::Release && event.action.inside {
            self.shell
                .dispatch_with_context(action, interaction.clone());
            self.apply_controls(runtime)?;
        }
        Ok(())
    }

    /// Runs one open-menu row action the way a mouse release on that row does: launcher rows,
    /// the start favorite toggle, tray dbusmenu rows, then the row's typed control. `false` when
    /// no branch owns the action (the caller keeps its own fall-through).
    pub(super) fn activate_menu_row(
        &mut self,
        runtime: &mut SurfaceRuntime,
        action: &str,
    ) -> Result<bool, UiBackendError> {
        if let Some(program) = general_settings_launch(action) {
            let mut command = std::process::Command::new(program);
            if let Err(error) =
                flamewm_integrations_linux::realtime::spawn_user_program_reaped(&mut command)
            {
                flamewm_api::diag_eprintln!("flamewm-shell: spawn {program}: {error}");
            }
            self.shell.dispatch("popover.close");
            return Ok(true);
        }
        if action == START_MENU_PROPERTIES_ACTION {
            if let Some(flamewm_shell::ContextMenuKind::StartApp(app)) =
                self.context_menu.as_ref().map(|menu| menu.kind.clone())
            {
                // Resolve the entry's .desktop path through the shared catalog (refresh on miss).
                if let Err(error) = flamewm_applications::with_application_entry(&app, |entry| {
                    flamewm_applications::open_properties(entry.path())
                }) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: open properties {}: {error:?}",
                        app.as_str()
                    );
                }
            }
            self.shell.dispatch("context.menu.close");
            return Ok(true);
        }
        if action == START_MENU_FAVORITE_ACTION {
            if let Some(flamewm_shell::ContextMenuKind::StartApp(app)) =
                self.context_menu.as_ref().map(|menu| menu.kind.clone())
            {
                self.toggle_start_favorite(runtime, &app)?;
            }
            self.shell.dispatch("context.menu.close");
            return Ok(true);
        }
        if action.starts_with(flamewm_shell::tray_host::TRAY_MENU_ACTION_PREFIX) {
            // A submenu or `Back` row changes the level on screen. It sends no event and the popup
            // stays open, so the new level re-projects at the same anchor and output.
            let level = self.context_menu.as_ref().and_then(|menu| {
                flamewm_shell::tray_host::drill_tray_menu(&menu.kind, action)
                    .map(|kind| (kind, menu.anchor, menu.output.clone()))
            });
            if let Some((kind, anchor, output)) = level {
                self.shell.replace_tray_menu(kind, anchor, output);
                self.apply_controls(runtime)?;
                return Ok(true);
            }
            let target = self
                .context_menu
                .as_ref()
                .and_then(|menu| flamewm_shell::tray_host::menu_row_target(&menu.kind, action));
            if let (Some((key, menu_path, id)), Some(tray)) = (target, self.tray.as_ref()) {
                tray.borrow().send_menu_event(&key, &menu_path, id);
                self.shell.dispatch("context.menu.close");
                return Ok(true);
            }
            // A divider or disabled row takes the press and keeps the popup open.
            return Ok(true);
        }
        if matches!(
            action,
            "status.menu.battery-percent" | "status.menu.wifi" | "status.menu.airplane"
        ) {
            if matches!(
                self.context_menu.as_ref().map(|menu| &menu.kind),
                Some(crate::ContextMenuKind::StatusIndicator { .. })
            ) {
                if action == "status.menu.battery-percent" {
                    let enabled = self.settings_cache.as_ref().is_none_or(|settings| {
                        !matches!(
                            settings.values.get("taskbarShowBatteryPercentage"),
                            Some(flamewm_api::settings::SettingValue::Boolean(false))
                        )
                    });
                    self.settings_duplicate_reprojected.set(false);
                    self.submit(flamewm_control_core::ControlRequest::ApplySettings(
                        flamewm_api::settings::SettingsTransaction {
                            expected_revision: self.settings_revision,
                            changes: vec![flamewm_api::settings::SettingsChange {
                                key: "taskbarShowBatteryPercentage".to_owned(),
                                value: Some(flamewm_api::settings::SettingValue::Boolean(!enabled)),
                            }],
                            reset_section: None,
                        },
                    ));
                } else {
                    let request_action = if action == "status.menu.wifi" {
                        "network.wifi.toggle"
                    } else {
                        "network.airplane.toggle"
                    };
                    if let Some(request) = self.context_system_request(request_action) {
                        self.submit(request);
                    }
                }
            }
            self.shell.dispatch("context.menu.close");
            return Ok(true);
        }
        if action == crate::taskbar::status::DISABLE_MENU_ACTION {
            // Replace the open status menu in place; the confirmation keeps the
            // same anchor, output and interaction context.
            let confirming = self.context_menu.as_ref().filter(|menu| {
                matches!(&menu.kind, crate::ContextMenuKind::StatusIndicator { .. })
            });
            if let Some(state) = confirming {
                self.shell.open_status_disable_confirm(state);
            }
            return Ok(true);
        }
        if action == crate::taskbar::status::CONFIRM_CANCEL_ACTION {
            // Cancel changes nothing: no settings write is submitted.
            self.shell.dispatch("context.menu.close");
            return Ok(true);
        }
        if action == crate::taskbar::status::CONFIRM_OK_ACTION {
            let indicator = self
                .context_menu
                .as_ref()
                .and_then(|menu| match &menu.kind {
                    crate::ContextMenuKind::StatusDisableConfirm { indicator } => {
                        Some(indicator.clone())
                    }
                    _ => None,
                });
            if let Some(indicator) = indicator {
                if let Some(request) = crate::taskbar::context_menu::disable_request(
                    &indicator,
                    self.settings_revision,
                ) {
                    // A rejected write is answered with the unchanged snapshot; re-arm
                    // the one-shot duplicate reprojection so that echo reprojects it.
                    self.settings_duplicate_reprojected.set(false);
                    self.submit(request);
                }
            }
            self.shell.dispatch("context.menu.close");
            return Ok(true);
        }
        if self
            .shell
            .workspace_removal_is_stale(action, self.context_menu.as_ref())
        {
            flamewm_shell::control_actions::notify_stale_workspace_removal();
            self.shell.dispatch("context.menu.close");
            return Ok(true);
        }
        if let Some(request) = self
            .shell
            .context_menu_request_for_action(action, self.context_menu.as_ref())
        {
            self.submit(request);
            self.shell.dispatch("popover.close");
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn route_secondary(
        &mut self,
        event: &SurfaceEvent,
        runtime: &mut SurfaceRuntime,
        interaction: &InteractionContext,
    ) -> Result<(), UiBackendError> {
        let action = event.action.action.as_str();
        if action == flamewm_shell::notification_center::OPEN_ACTION {
            // Do not open the center on secondary click; offer its authoritative clear action.
            let Some(pointer) = self.surfaces.root_pointer_for_output(
                runtime,
                &interaction.output,
                event.action.x,
                event.action.y,
            ) else {
                return Ok(());
            };
            self.shell.open_status_context_at_scoped(
                "notifications".to_owned(),
                Some(pointer),
                interaction.clone(),
            );
            self.close_quick_control_nonfatal();
            return self.apply_controls(runtime);
        }
        if let Some(slot) = slot_of(action, "start.app.") {
            // Start application row: Secondary opens the favorite toggle menu.
            if !self.start_open {
                return Ok(());
            }
            // The event is local to the Start popup surface, not to the panel.
            let Ok(origin) = runtime.surface_device_rect(event.surface) else {
                return Ok(());
            };
            let ui_scale = runtime.surface_ui_scale(event.surface).unwrap_or(1.0);
            let pointer = flamewm_shell::runtime::surface_root_point(
                (origin.x, origin.y),
                (event.action.x, event.action.y),
                ui_scale,
            );
            if let Some(app) = self.start_app_for_slot(slot) {
                self.shell
                    .open_start_app_context_scoped(app, Some(pointer), interaction.clone());
                self.close_quick_control_nonfatal();
                return self.apply_controls(runtime);
            }
            return Ok(());
        }
        if let Some(slot) = slot_of(action, "launcher.app.") {
            // Launcher row: Secondary opens the same favorite/Properties menu as a Start row.
            // The press is consumed by the menu, so it can never pair with a later release.
            self.launcher_press_generation = None;
            if !self.surfaces.is_launcher_open() {
                return Ok(());
            }
            let Ok(origin) = runtime.surface_device_rect(event.surface) else {
                return Ok(());
            };
            let ui_scale = runtime.surface_ui_scale(event.surface).unwrap_or(1.0);
            let pointer = flamewm_shell::runtime::surface_root_point(
                (origin.x, origin.y),
                (event.action.x, event.action.y),
                ui_scale,
            );
            let index = self.launcher.window().start.saturating_add(slot);
            if let Some(app) = self
                .launcher
                .app_at(&self.start_model, index)
                .map(|application| application.id.clone())
            {
                self.shell
                    .open_start_app_context_scoped(app, Some(pointer), interaction.clone());
                // C04: a menu opening drops any helper popup on the same turn, as the Start row does.
                self.close_quick_control_nonfatal();
                return self.apply_controls(runtime);
            }
            return Ok(());
        }
        if action == "start.search" {
            return Ok(());
        }
        if let Some(indicator) = crate::taskbar::status::indicator_for_action(action) {
            // Status indicator: Secondary opens the one-row "Disable icon" menu
            // at the pointer, like every other panel right-click.
            let Some(pointer) = self.surfaces.root_pointer_for_output(
                runtime,
                &interaction.output,
                event.action.x,
                event.action.y,
            ) else {
                return Ok(());
            };
            self.shell.open_status_context_at_scoped(
                indicator.to_owned(),
                Some(pointer),
                interaction.clone(),
            );
            self.close_quick_control_nonfatal();
            return self.apply_controls(runtime);
        }
        if let Some(slot) = slot_of(action, "task.slot.") {
            let Some(pointer) = self.surfaces.root_pointer_for_output(
                runtime,
                &interaction.output,
                event.action.x,
                event.action.y,
            ) else {
                return Ok(());
            };
            let target = secondary_task_target(self.task_press_target.take(), slot, || {
                self.shell
                    .task_target_for_slot_on_output(slot, &interaction.output)
            });
            if let Some(target) = target {
                self.shell.open_task_context_for_target_scoped(
                    &target,
                    Some(pointer),
                    Some(interaction.clone()),
                );
            }
            self.close_quick_control_nonfatal();
            return self.apply_controls(runtime);
        }
        // Pager cells are one-based IDs, unlike the zero-based task slots
        // returned by `slot_of`. Preserve the cell ID for the topology lookup.
        if let Some(cell) = workspace_cell_for_secondary_action(action) {
            let Some(pointer) = self.surfaces.root_pointer_for_output(
                runtime,
                &interaction.output,
                event.action.x,
                event.action.y,
            ) else {
                return Ok(());
            };
            self.shell.open_workspace_context_at_cell_scoped(
                cell,
                Some(pointer),
                interaction.clone(),
            );
            self.close_quick_control_nonfatal();
            return self.apply_controls(runtime);
        }
        if action == TASKBAR_SURFACE_ACTION {
            let Some(pointer) = self.surfaces.root_pointer_for_output(
                runtime,
                &interaction.output,
                event.action.x,
                event.action.y,
            ) else {
                return Ok(());
            };
            self.shell
                .open_taskbar_context_at_scoped(Some(pointer), interaction.clone());
            self.close_quick_control_nonfatal();
            return self.apply_controls(runtime);
        }
        Ok(())
    }
}

/// Enter opens the rail's flyout only when Start is not searching. A whitespace-only query is
/// not a search (`start_view` and `open_start_flyout` treat it as blank), so Enter takes the same
/// flyout path as an empty query. Falling through to `launch_start_slot` was a silent no-op here:
/// the All rail projects no app rows, so no app launches.
/// Precedent: `.vendor/vela-main/settings/qml/Main.qml` trims the search text before filtering.
pub(super) fn start_enter_opens_flyout(
    category: flamewm_shell::start::StartCategory,
    query: &str,
    view: flamewm_shell_core::start_menu::StartView,
) -> bool {
    category == flamewm_shell::start::StartCategory::All
        && query.trim().is_empty()
        && view == flamewm_shell_core::start_menu::StartView::Categories
}

/// Escape with a non-empty Start query clears the query and keeps Start open (Start branch below);
/// with an empty query it closes. Precedent: WAI-ARIA APG combobox (Escape clears the edit first).
pub(super) fn escape_clears_start_query(start_open: bool, query: &str) -> bool {
    start_open && !query.is_empty()
}

/// Appends typed text to the Start query: control characters are dropped and the query
/// stops at the shared bound (`LAUNCHER_QUERY_MAX_CHARS`, the same cap as the launcher),
/// so a pasted megabyte cannot grow the query that every keystroke re-filters and projects.
/// Returns false when nothing was appended, so the caller skips the re-filter.
pub(super) fn extend_start_query(query: &mut String, typed: &str) -> bool {
    let room = crate::launcher::LAUNCHER_QUERY_MAX_CHARS.saturating_sub(query.chars().count());
    let before = query.len();
    query.extend(typed.chars().filter(|c| !c.is_control()).take(room));
    query.len() != before
}
