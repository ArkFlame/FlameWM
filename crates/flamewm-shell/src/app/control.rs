//! Control-request dispatch: applying control results, context-menu system requests, transient-state teardown.

use super::*;
use flamewm_shell_core::popup_session::PopupKind;

impl ShellLoop {
    /// Re-projects the open task menu so the overflow highlight follows `overflow_row`.
    pub(crate) fn project_overflow_menu(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        // Borrow the cached snapshot (or one stack default) instead of cloning the
        // whole settings map for a read-only projection.
        let fallback;
        let settings = if let Some(settings) = self.settings_cache.as_ref() {
            settings
        } else {
            fallback = flamewm_api::settings::SettingsSnapshot::new(0);
            &fallback
        };
        let highlight = self.overflow_row;
        runtime.with_document(self.surfaces.task_menu, |document| {
            projection::project_context_menu(
                document,
                self.shell.snapshot(),
                settings,
                self.context_menu.as_ref(),
                self.start_model.favorites(),
                highlight,
            )
        })
    }

    /// Mirrors an open task-overflow menu on its trigger `#task-overflow` (`aria-expanded`).
    /// Only the panel of the menu's output is updated; other panels keep their value.
    fn set_overflow_expanded(
        &self,
        runtime: &mut SurfaceRuntime,
        expanded: bool,
    ) -> Result<(), UiBackendError> {
        let Some(menu) = self.context_menu.as_ref() else {
            return Ok(());
        };
        if !matches!(
            menu.kind,
            flamewm_shell::ContextMenuKind::TaskOverflow { .. }
        ) {
            return Ok(());
        }
        let Some(panel) = menu
            .output
            .as_ref()
            .and_then(|output| self.surfaces.panel_for_output(output))
        else {
            return Ok(());
        };
        let value = if expanded { "true" } else { "false" };
        runtime.with_document(panel, |document| {
            flamewm_ui_x11::UiDocumentAccess::attribute(
                document,
                "task-overflow",
                "aria-expanded",
                value,
            )
        })
    }

    /// Shared transient close transaction and semantic state update.
    pub(crate) fn close_transients(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        self.set_overflow_expanded(runtime, false)?;
        // The Launcher teardown below must run only when this transaction really
        // ends a Launcher session, not when it closes another popup.
        let closes_launcher = self.surfaces.is_launcher_open()
            || self
                .popup_session
                .active()
                .is_some_and(|lease| lease.kind == PopupKind::Launcher);
        self.surfaces
            .close_transients(runtime)
            .map_err(UiBackendError::Renderer)?;
        self.surfaces
            .close_launcher(runtime)
            .map_err(UiBackendError::Renderer)?;
        self.surfaces
            .close_clipboard(runtime)
            .map_err(UiBackendError::Renderer)?;
        if let Some(lease) = self.popup_session.active().cloned() {
            if !is_quick_popup_kind(&lease.kind) {
                let transition = self.popup_session.close(lease.sequence);
                self.popup_session.commit(&transition);
            }
        }
        if closes_launcher {
            self.end_launcher_session();
        }
        self.clear_transient_state();
        self.active_start_launch = None;
        Ok(())
    }

    /// The surface layer closes an open context menu whenever it opens Start or a status popup,
    /// but `context_menu` is app state and outlives that close. Drop it with the menu, or its
    /// hidden rows keep taking the arrow and Enter keys that belong to the newly opened popup.
    pub(crate) fn forget_closed_context_menu(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if self.context_menu.is_none() {
            return Ok(());
        }
        // `set_overflow_expanded` reads `context_menu`, so it must run before the state is cleared.
        self.set_overflow_expanded(runtime, false)?;
        self.context_menu = None;
        self.overflow_row = None;
        Ok(())
    }

    pub(super) fn clear_transient_state(&mut self) {
        clear_transient_state_fields(
            &mut self.start_open,
            &mut self.start_query,
            &mut self.context_menu,
        );
        // This path ends the Start session without `end_start_session`.
        self.painted_start_category = None;
        // A press-armed Start app drag dies with its Start session: an Esc or focus loss
        // before release would otherwise leave `dragging` set and swallow later motion.
        self.start_drag = None;
        self.reset_closed_start_markers();
        // Same as `end_start_session`: a dismissed Start must not keep its noted hover, or a
        // reopen on the same row would be swallowed as a redundant projection.
        self.start_view.cancel_hover();
    }

    /// Single owner of the Start session end. Every Start close path routes
    /// here so the search query never survives into the next open. Other
    /// popups are left alone.
    pub(crate) fn end_start_session(&mut self) {
        end_start_session_fields(&mut self.start_open, &mut self.start_query);
        // A question left on the confirm strip never survives into the next Start session.
        self.start_model.set_session_confirm(None);
        // Clear at the session boundary (beside the fresh-open clear in
        // `open_start_surface`) so a reopen repaints the category fill.
        self.painted_start_category = None;
        self.start_drag = None;
        self.reset_closed_start_markers();
        // Invalidate the noted hover so a reopen on the same row is projected, not swallowed.
        self.start_view.cancel_hover();
        self.reset_start_view();
    }

    /// Session markers of a closed Start session. `open_start_surface` runs the
    /// fresh-open reset only while `start_open` is false, and `SelectStartCategory`
    /// sets `start_open` only after that open succeeds, so the rail path gets the
    /// same reset as the toggle path. Clearing the markers at the session boundary
    /// keeps a closed session's highlight from reaching the next projection.
    /// Context-menu restore never ends the session, so it keeps its state.
    /// `start_highlight` stays: it is painted-slot memory, never the selection
    /// source. Every fresh open resets `start_selection`
    /// before projecting (the toggle Open/Transfer arms and the post-open
    /// reset above, `SelectStartCategory`, and `open_start_surface`'s
    /// fresh-session block), so the selection pass derives `highlighted` as
    /// `None` regardless of the app now occupying the old index; the kept
    /// slot is consumed only as the delta's previous-to-clear and then
    /// overwritten with that `None`. Resetting it here would strand that
    /// clear instead. Session rows need no such slot memory: their identity
    /// is the stable row enum, repainted by node id.
    fn reset_closed_start_markers(&mut self) {
        self.start_session_highlight = None;
        self.start_session_painted = None;
        self.start_selection.reset();
        self.start_scroll = 0;
    }

    pub(super) fn select_control_target(
        &mut self,
        requested: Option<flamewm_api::OutputId>,
        interaction: Option<&flamewm_shell::runtime::InteractionContext>,
    ) -> Option<flamewm_shell_core::popup_session::PopupTarget> {
        self.select_target_on(requested, interaction, false)
    }

    /// `pointer_first` makes an unrequested action open on the pointer's output (Start). Other global
    /// actions keep the focused window's output.
    pub(super) fn select_target_on(
        &mut self,
        requested: Option<flamewm_api::OutputId>,
        interaction: Option<&flamewm_shell::runtime::InteractionContext>,
        pointer_first: bool,
    ) -> Option<flamewm_shell_core::popup_session::PopupTarget> {
        let snapshot = self.shell.snapshot();
        if let Some(context) = interaction {
            if !interaction_target_is_current(
                requested.as_ref(),
                &context.output,
                context.display_generation,
                context.panels_revision,
                snapshot.displays.generation,
                snapshot.panels.revision,
            ) || self.surfaces.input_output(context.source_surface).as_ref()
                != Some(&context.output)
            {
                crate::input_trace::trace!(
                    "fence drop requested_is_origin={} display_gen_same={} panels_rev_same={} source_on_origin={} ctx_rev={} cur_rev={}",
                    requested.as_ref() == Some(&context.output),
                    context.display_generation == snapshot.displays.generation,
                    context.panels_revision == snapshot.panels.revision,
                    self.surfaces.input_output(context.source_surface).as_ref()
                        == Some(&context.output),
                    context.panels_revision,
                    snapshot.panels.revision,
                );
                return None;
            }
        }
        let panels = self.surfaces.panel_outputs();
        let panel_outputs: Vec<_> = panels.iter().map(|(_, output)| output.clone()).collect();
        let connected_outputs: Vec<_> = snapshot
            .displays
            .outputs
            .iter()
            .filter(|output| output.connected)
            .map(|output| output.id.clone())
            .collect();
        let primary_outputs: Vec<_> = snapshot
            .displays
            .outputs
            .iter()
            .filter(|output| output.connected && output.primary)
            .map(|output| output.id.clone())
            .collect();
        let focused_output = snapshot
            .windows
            .iter()
            .find(|window| window.focused)
            .map(|window| window.output.clone());
        let pointer_output = self
            .pointer_position
            .and_then(|(x, y)| {
                flamewm_shell::runtime::output_at_root_point(
                    &snapshot.displays.outputs,
                    flamewm_api::Point { x, y },
                )
            })
            // Wayland has no pointer query here (the observer is off), so the WM's published
            // connector under the pointer stands in for it.
            .or_else(|| {
                let connector = snapshot
                    .system
                    .output_brightness
                    .pointer_connector
                    .as_deref()?;
                snapshot
                    .displays
                    .outputs
                    .iter()
                    .find(|output| output.connector == connector)
                    .map(|output| output.id.clone())
            });
        let output = if pointer_first {
            resolve_start_output(
                requested.as_ref(),
                &panel_outputs,
                &connected_outputs,
                focused_output.as_ref(),
                pointer_output.as_ref(),
                &primary_outputs,
            )
        } else {
            resolve_control_output(
                requested.as_ref(),
                &panel_outputs,
                &connected_outputs,
                focused_output.as_ref(),
                pointer_output.as_ref(),
                &primary_outputs,
            )
        };
        let output = output?;
        let display_generation = snapshot.displays.generation;
        let panels_revision = snapshot.panels.revision;
        self.shell.select_panel_output(output.clone());
        if !self.surfaces.select_panel_output(&output) {
            return None;
        }
        Some(flamewm_shell_core::popup_session::PopupTarget {
            output,
            topology_generation: display_generation,
            panels_revision,
        })
    }

    pub(crate) fn apply_controls(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        let controls: Vec<_> = self.shell.drain_controls().collect();
        for control in controls {
            match control {
                ShellControl::ToggleStart {
                    output,
                    interaction,
                } => {
                    let was_open = self.surfaces.is_start_group_open();
                    let open_output = was_open
                        .then(|| self.surfaces.input_output(self.surfaces.start))
                        .flatten();
                    let Some(target) = self.select_target_on(output, interaction.as_ref(), true)
                    else {
                        continue;
                    };
                    let target_output = target.output.clone();
                    let action =
                        start_toggle_action(was_open, open_output.as_ref(), &target_output);
                    // C07: start open owns one total around the open path.
                    // F10: read current context generation; refuse when
                    // edge/geometry is inconsistent.
                    self.note_popup_generation("start");
                    if self.refuse_popup_on_inconsistent_geometry().is_some() {
                        continue;
                    }
                    let transition = if action == StartToggleAction::Close {
                        self.popup_session
                            .toggle(flamewm_shell_core::popup_session::PopupKind::Start, target)
                    } else {
                        if self.quick_kind_open.is_some() {
                            self.close_quick_control_nonfatal();
                        }
                        self.popup_session
                            .open(flamewm_shell_core::popup_session::PopupKind::Start, target)
                    };
                    let Ok(transition) = transition else { continue };
                    if action == StartToggleAction::Close {
                        let _close = shell_stage!("shell.start.open.close");
                        match self.surfaces.toggle_start(runtime) {
                            Ok(()) => {
                                self.popup_session.commit(&transition);
                                self.end_start_session();
                            }
                            Err(error) if is_popup_refusal(&error) => {}
                            Err(error) => return Err(UiBackendError::Renderer(error)),
                        }
                    } else {
                        self.close_launcher(runtime)?;
                        let started = Instant::now();
                        let _total = shell_stage!("shell.start.open.total");
                        if action == StartToggleAction::Open
                            || action == StartToggleAction::Transfer
                        {
                            // Reopening the menu clears any stale launch error.
                            self.start_error = None;
                            self.active_start_launch = None;
                            // Opening Start closes an open context menu (a StartApp menu layered
                            // over Start, for one) on the surface layer; drop its app state too.
                            self.forget_closed_context_menu(runtime)?;
                            // A real open re-applies the configured initial view here,
                            // before projection. `open_start_surface` deliberately does
                            // not reset it: an explicit rail category selection keeps the
                            // `Categories` view instead of being flipped back to the flat
                            // All Programs list.
                            self.reset_start_view();
                            // Reset before projection: open_start_surface only resets on a
                            // fresh session, and a Transfer arrives with start_open still set.
                            self.start_scroll = 0;
                            self.start_selection.reset();
                        } else {
                            self.surfaces
                                .close_transients(runtime)
                                .map_err(UiBackendError::Renderer)?;
                        }
                        if self.open_start_surface(runtime, &target_output, started)? {
                            self.start_open = true;
                            self.start_selection.reset();
                            self.start_scroll = 0;
                            self.popup_session.commit(&transition);
                        }
                    }
                }
                ShellControl::ToggleLauncher {
                    output,
                    interaction,
                } => {
                    self.toggle_launcher(runtime, output, interaction.as_ref())?;
                }
                ShellControl::ToggleClipboard {
                    output,
                    interaction,
                } => {
                    self.toggle_clipboard(runtime, output, interaction.as_ref())?;
                }
                ShellControl::CloseStart | ShellControl::ClosePopovers => {
                    self.close_transients(runtime)?;
                }
                ShellControl::DismissStartOutside => {
                    self.popup_machine.handle(
                        flamewm_shell::taskbar::popup_machine::PopupEvent::StartPressDismissed {
                            start_open: self.start_open,
                        },
                        Instant::now(),
                    );
                    self.close_transients(runtime)?;
                }
                ShellControl::SelectStartCategory {
                    category,
                    output,
                    interaction,
                } => {
                    let Some(target) = self.select_control_target(output, interaction.as_ref())
                    else {
                        continue;
                    };
                    // F10: read current context generation; refuse when
                    // edge/geometry is inconsistent.
                    self.note_popup_generation("start");
                    if self.refuse_popup_on_inconsistent_geometry().is_some() {
                        continue;
                    }
                    if self.quick_kind_open.is_some() {
                        self.close_quick_control_nonfatal();
                    }
                    let same_session = self.popup_session.active().is_some_and(|lease| {
                        lease.kind == flamewm_shell_core::popup_session::PopupKind::Start
                            && lease.output == target.output
                    });
                    if !same_session {
                        self.active_start_launch = None;
                        self.start_error = None;
                    }
                    let Ok(transition) = self.popup_session.open(
                        flamewm_shell_core::popup_session::PopupKind::Start,
                        target.clone(),
                    ) else {
                        continue;
                    };
                    self.start_category = category;
                    // A rail hover always leaves the flat list: the flyout shows the category.
                    self.start_model.view = flamewm_shell_core::start_menu::StartView::Categories;
                    self.start_selection.reset();
                    self.start_scroll = 0;
                    // C07: SelectStartCategory owns the start total.
                    let started = Instant::now();
                    let _total = shell_stage!("shell.start.open.total");
                    // `open_start_surface` runs the fresh-session reset only while `start_open` is
                    // still false, so the flag is set after a successful open, as the toggle path
                    // does. Setting it first skipped that reset (launcher rescan, stale launch
                    // error, painted category) and left `start_open` true when the popup refused.
                    if self.open_start_surface(runtime, &target.output, started)? {
                        self.start_open = true;
                        self.popup_session.commit(&transition);
                    }
                }
                ShellControl::OpenPopover {
                    name,
                    output,
                    interaction,
                } => {
                    if name == "usage"
                        && !crate::entry::settings_projection::usage::usage_enabled(
                            self.settings_cache.as_ref(),
                        )
                    {
                        continue;
                    }
                    let Some(target) = self.select_control_target(output, interaction.as_ref())
                    else {
                        continue;
                    };
                    // J07: media stays in-process; audio/network/bluetooth/clock/battery
                    // forward to the supervisor, then return immediately.
                    if matches!(
                        name.as_str(),
                        "volume"
                            | "audio"
                            | "network"
                            | "bluetooth"
                            | "clock"
                            | "battery"
                            | "weather"
                    ) {
                        // Network and Bluetooth are independent cards, so each tray
                        // route replaces the other through its own session kind.
                        self.open_quick_control(runtime, &name, target);
                        self.end_start_session();
                        continue;
                    }
                    self.close_quick_control_nonfatal();
                    // F10: read current context generation; refuse when
                    // edge/geometry is inconsistent.
                    self.note_popup_generation("media");
                    if self.refuse_popup_on_inconsistent_geometry().is_some() {
                        continue;
                    }
                    self.project_status_content(runtime, &name)?;
                    let kind = if name == "usage" {
                        flamewm_shell_core::popup_session::PopupKind::Usage
                    } else {
                        flamewm_shell_core::popup_session::PopupKind::Media
                    };
                    let Ok(transition) = self.popup_session.open(kind, target.clone()) else {
                        continue;
                    };
                    // The status popup installs the same glass backdrop as Start, whether or
                    // not Start was opened first.
                    if let Some(percents) = self
                        .settings_cache
                        .as_ref()
                        .map(crate::entry::settings_projection::surface_backdrop_percents)
                    {
                        let surface = if name == "usage" {
                            self.surfaces.usage
                        } else {
                            self.surfaces.media
                        };
                        if let Err(error) =
                            self.set_popup_backdrop_cached(runtime, surface, percents)
                        {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: {name} backdrop failed (nonfatal): {error:?}"
                            );
                        }
                    }
                    // Opening a status popup closes an open context menu on the surface layer too.
                    self.forget_closed_context_menu(runtime)?;
                    match self
                        .surfaces
                        .open_status_for_output(runtime, &name, &target.output)
                    {
                        Ok(()) => {
                            self.popup_session.commit(&transition);
                        }
                        Err(error) if is_popup_refusal(&error) => {}
                        Err(error) => return Err(UiBackendError::Renderer(error)),
                    }
                    self.end_start_session();
                }
                ShellControl::SystemAction {
                    action,
                    expected_revision,
                } => {
                    self.submit(ControlRequest::SystemAction {
                        action,
                        expected_revision,
                    });
                }
                ShellControl::OpenContextMenu(state) => {
                    // The popup machine decides: a repeat press on the open menu's trigger closes it.
                    let decision = self.popup_machine.handle(
                        flamewm_shell::taskbar::popup_machine::PopupEvent::MenuRequest {
                            open: self.context_menu.as_ref(),
                            requested: &state,
                        },
                        Instant::now(),
                    );
                    if decision == flamewm_shell::taskbar::popup_machine::PopupOutcome::CloseMenu {
                        self.close_transients(runtime)?;
                        continue;
                    }
                    let Some(output) = state.output.clone() else {
                        crate::input_trace::trace!(
                            "open drop no_output kind_status={}",
                            matches!(
                                state.kind,
                                flamewm_shell::ContextMenuKind::StatusIndicator { .. }
                                    | flamewm_shell::ContextMenuKind::StatusDisableConfirm { .. }
                            )
                        );
                        continue;
                    };
                    let Some(target) =
                        self.select_control_target(Some(output), state.interaction.as_ref())
                    else {
                        crate::input_trace::trace!("open drop select_control_target_none");
                        continue;
                    };
                    // C04: task/shell context menus invalidate the helper
                    // anchor. F10: refuse when edge/geometry is inconsistent.
                    if let Some(reason) = self.refuse_popup_on_inconsistent_geometry() {
                        crate::input_trace::trace!("open drop refused_geometry reason={reason}");
                        continue;
                    }
                    let started = Instant::now();
                    let _total = shell_stage!("shell.context.open.total");
                    self.close_quick_control_nonfatal();
                    let Ok(transition) = self.popup_session.open(
                        flamewm_shell_core::popup_session::PopupKind::TaskContext,
                        target,
                    ) else {
                        continue;
                    };
                    // A menu still sliding out of its previous content must not show the new one
                    // mid-slide: unmap it at once before the document changes.
                    self.surfaces.unmap_task_menu_now(runtime)?;
                    // Borrow the cached snapshot for this open only: the arm then
                    // mutates other shell fields without cloning the settings map.
                    let backdrop = {
                        let fallback;
                        let settings = if let Some(settings) = self.settings_cache.as_ref() {
                            settings
                        } else {
                            fallback = flamewm_api::settings::SettingsSnapshot::new(0);
                            &fallback
                        };
                        {
                            let _project = shell_stage!("shell.context.open.project");
                            runtime.with_document(self.surfaces.task_menu, |document| {
                                projection::project_context_menu(
                                    document,
                                    self.shell.snapshot(),
                                    settings,
                                    Some(&state),
                                    self.start_model.favorites(),
                                    None,
                                )
                            })?;
                        }
                        crate::entry::settings_projection::surface_backdrop_percents(settings)
                    };
                    self.context_menu = Some(state.clone());
                    // A destructive confirmation starts on Cancel, so Enter changes
                    // nothing; the other menus start with no row highlighted.
                    self.overflow_row = matches!(
                        &state.kind,
                        crate::ContextMenuKind::StatusDisableConfirm { .. }
                    )
                    .then_some(0);
                    self.set_overflow_expanded(runtime, true)?;
                    let _measure = shell_stage!("shell.context.open.measure");
                    let _place = shell_stage!("shell.context.open.place");
                    let _prepare = shell_stage!("shell.context.open.prepare");
                    let opened = self
                        .surfaces
                        .open_context_menu(runtime, &state, self.shell.snapshot(), backdrop)
                        .map_err(UiBackendError::Renderer);
                    let _present = shell_stage!("shell.context.open.present");
                    shell_slow_note("context", started);
                    if let Err(error) = opened {
                        self.overflow_row = None;
                        let restore_trigger = self.set_overflow_expanded(runtime, false);
                        self.context_menu = None;
                        restore_trigger?;
                        return Err(error);
                    }
                    self.popup_session.commit(&transition);
                }
                ShellControl::CloseContextMenu => {
                    let _close = shell_stage!("shell.context.open.close");
                    let restore_start = should_restore_start_after_context_menu(
                        self.start_open,
                        self.context_menu.as_ref(),
                    );
                    let start_context = if restore_start {
                        self.context_menu.as_ref()
                    } else {
                        None
                    };
                    let start_output = start_context.and_then(|menu| menu.output.clone());
                    let start_target = start_context
                        .and_then(|menu| menu.interaction.as_ref())
                        .map(
                            |interaction| flamewm_shell_core::popup_session::PopupTarget {
                                output: interaction.output.clone(),
                                topology_generation: interaction.display_generation,
                                panels_revision: interaction.panels_revision,
                            },
                        );
                    let active_lease = self.popup_session.active().cloned();
                    let close_transition = active_lease
                        .as_ref()
                        .map(|lease| self.popup_session.close(lease.sequence));
                    let start_transition = start_target.and_then(|target| {
                        self.popup_session
                            .open(flamewm_shell_core::popup_session::PopupKind::Start, target)
                            .ok()
                    });
                    self.set_overflow_expanded(runtime, false)?;
                    self.surfaces
                        .close_context_menu(runtime)
                        .map_err(UiBackendError::Renderer)?;
                    self.context_menu = None;
                    let start_reopened = if let Some(output) = start_output {
                        // Start never closed while its context menu was up, so restoring it
                        // keeps the view the user had, including a rail category selection.
                        // Only a real open re-applies the configured view.
                        match self.open_start_surface(runtime, &output, Instant::now()) {
                            Ok(opened) => opened,
                            Err(error) => {
                                self.start_open = false;
                                self.end_start_session();
                                if let Some(transition) = close_transition.as_ref() {
                                    self.popup_session.commit(transition);
                                }
                                return Err(error);
                            }
                        }
                    } else {
                        false
                    };
                    if restore_start && !start_reopened {
                        self.start_open = false;
                        self.end_start_session();
                    }
                    if let Some(transition) = if start_reopened {
                        start_transition.or(close_transition)
                    } else {
                        close_transition
                    } {
                        self.popup_session.commit(&transition);
                    }
                }
                ShellControl::SessionAction(action) => {
                    self.request_start_session_action(runtime, action)?;
                }
                ShellControl::StartSessionConfirm => self.confirm_start_session(runtime)?,
                ShellControl::StartSessionCancel => self.cancel_start_session_confirm(runtime)?,
                ShellControl::Launch(_)
                | ShellControl::ActivateWindow(_)
                | ShellControl::MinimizeWindow(_)
                | ShellControl::RestoreWindow(_) => {}
            }
        }
        Ok(())
    }

    pub(crate) fn context_system_request(&mut self, action: &str) -> Option<ControlRequest> {
        if action == "audio.tab.devices" {
            self.audio_tab = AudioTab::Devices;
            return None;
        }
        if action == "audio.tab.apps" {
            self.audio_tab = AudioTab::Applications;
            return None;
        }
        if action == "audio.raise.toggle" {
            self.audio_settings.raise_maximum = !self.audio_settings.raise_maximum;
            let raise = self.audio_settings.raise_maximum;
            let revision = self.settings_revision;
            // A rejected write is answered with the unchanged snapshot: re-arm the
            // one-shot duplicate reprojection so that echo reprojects this value.
            self.settings_duplicate_reprojected.set(false);
            self.submit(ControlRequest::ApplySettings(SettingsTransaction {
                expected_revision: revision,
                changes: vec![flamewm_api::settings::SettingsChange {
                    key: AudioSettings::SETTINGS_KEY.to_owned(),
                    value: Some(SettingValue::Boolean(raise)),
                }],
                reset_section: None,
            }));
            return None;
        }
        if action == "network.filter.clear" {
            self.network_query.filter.clear();
            return None;
        }
        let snapshot = self.shell.snapshot();
        if let Some(command) = action.strip_prefix("media.") {
            return media_system_request(&snapshot.system.media, snapshot.system.revision, command);
        }
        let audio_row = if matches!(action, "volume.mute" | "volume.down" | "volume.up") {
            flamewm_shell::taskbar::status::audio::default_endpoint_row(&snapshot.system.audio)
        } else if let Some((kind_slot, _)) = action
            .strip_prefix("audio.")
            .and_then(|value| value.rsplit_once('.'))
        {
            let (kind, slot) = kind_slot.rsplit_once('.')?;
            if kind != "slot" {
                return None;
            }
            let slot = slot.parse::<usize>().ok()?.checked_sub(1)?;
            // Resolve the slot through the same tab-filtered, ranked
            // `visible_rows` window the projection paints, against the
            // dispatch-time snapshot, and forward that row's stable id.
            // `popover_view` instead paged endpoints+streams together in
            // provider order, so a slot could name a different endpoint
            // than the one displayed (e.g. a microphone above the sink).
            // Offset 0 is correct on this shell-main path: `ShellLoop`
            // carries no audio scroll state and paints no audio surface
            // (only `start_scroll` exists beside `audio_tab`). The sole
            // audio popup is the quick-controls host document, whose
            // snapshot owns `audio_scroll_offset`; the host resolves its
            // own slots against that offset and forwards concrete row-id
            // system actions, so a scrolled slot never re-resolves here.
            // This branch mirrors the offset-0 `project_audio` window.
            flamewm_shell::taskbar::status::audio::visible_rows(
                &snapshot.system.audio,
                &snapshot.applications,
                self.audio_tab,
                0,
            )
            .into_iter()
            .nth(slot)
        } else {
            None
        };
        if let Some(row) = audio_row {
            let command = action.rsplit('.').next()?;
            let cap = self.audio_settings.max_percent();
            return match command {
                "up" => self.shell.audio_system_action_for_row(
                    &row.id,
                    Some(
                        self.audio_settings
                            .clamp_percent(row.volume_percent.saturating_add(5)),
                    ),
                    None,
                ),
                "down" => self.shell.audio_system_action_for_row(
                    &row.id,
                    Some(row.volume_percent.saturating_sub(5).min(cap)),
                    None,
                ),
                "mute" => self
                    .shell
                    .audio_system_action_for_row(&row.id, None, Some(!row.muted)),
                _ => None,
            };
        }
        if action == "network.wifi.toggle" {
            if !snapshot.system.network.wifi_hardware_enabled {
                return None;
            }
            return Some(ControlRequest::SystemAction {
                action: flamewm_api::system::SystemAction::SetWifiEnabled(
                    !snapshot
                        .system
                        .network
                        .wifi_pending
                        .unwrap_or(snapshot.system.network.wifi_enabled),
                ),
                expected_revision: snapshot.system.revision,
            });
        }
        if action == "network.airplane.toggle" {
            return Some(ControlRequest::SystemAction {
                action: flamewm_api::system::SystemAction::SetAirplaneMode(
                    !flamewm_shell::projection::airplane_active(&snapshot.system),
                ),
                expected_revision: snapshot.system.revision,
            });
        }
        if action == "bluetooth.power.toggle" {
            if !snapshot.system.bluetooth.available {
                return None;
            }
            return Some(ControlRequest::SystemAction {
                action: flamewm_api::system::SystemAction::SetBluetoothPowered {
                    powered: !snapshot.system.bluetooth.powered,
                },
                expected_revision: snapshot.system.revision,
            });
        }
        if action == "network.scan" {
            return self.shell.network_system_action_for_path("", true, false);
        }
        if action == "network.portal.open" {
            // Only the validated sign-in URL reaches the opener; nothing is queued to the backend.
            if let Some(url) =
                flamewm_shell::projection::captive_portal_url(&snapshot.system.network)
            {
                if let Err(error) = flamewm_applications::open_target(std::ffi::OsStr::new(url)) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: could not open the sign-in page: {}",
                        error.message
                    );
                }
            }
            return None;
        }
        if action == "network.disconnect" {
            self.network_secret.clear();
            return self.shell.network_system_action_for_path("", false, true);
        }
        if let Some(slot) = action
            .strip_prefix("network.connect.")
            .and_then(|value| value.parse::<usize>().ok())
            .and_then(|slot| slot.checked_sub(1))
        {
            let path = flamewm_shell::taskbar::status::network::popover_view(&snapshot.system)
                .and_then(|popover| popover.visible_rows.get(slot).map(|row| row.path.clone()))?;
            return self
                .shell
                .network_system_action_for_path(&path, false, false);
        }
        if action == "network.secret.cancel" {
            let request = self.network_secret_request(false);
            if request.is_none() {
                self.network_secret.clear();
            }
            return request;
        }
        if action == "network.secret.submit" {
            let request = self.network_secret_request(true);
            if request.is_none() {
                self.network_secret.clear();
            }
            return request;
        }
        None
    }
}

/// Output rect and UI scale for the OSD: the output under the pointer when the WM reports one, else
/// the shown panel's output, else the snapshot's primary, connected or first output. Falls back to
/// the work area at 100%.
pub(super) fn active_output_target(
    surfaces: &ShellSurfaces,
    snapshot: &ShellSnapshot,
) -> (flamewm_api::Rect, f32) {
    let osd_output =
        |output: &flamewm_api::display::OutputSnapshot| flamewm_shell::osd::OsdOutput {
            geometry: output.geometry,
            scale_percent: output.shell_scale_percent,
            primary: output.primary,
            connected: output.connected,
        };
    let pointer = snapshot
        .system
        .output_brightness
        .pointer_connector
        .as_deref()
        .and_then(|connector| {
            snapshot
                .displays
                .outputs
                .iter()
                .find(|output| output.connector == connector)
        })
        .map(osd_output);
    let panel = surfaces.placement().output.clone();
    let panel = flamewm_shell::osd::OsdOutput {
        geometry: panel.geometry,
        scale_percent: panel.shell_scale_percent,
        primary: panel.primary,
        connected: panel.connected,
    };
    // A disconnected candidate (unplugged monitor, stale snapshot) must not win: `target_output`
    // then picks the primary or first connected output instead of an output that is gone.
    let preferred = pointer
        .filter(|output| output.connected)
        .or(Some(panel).filter(|output| output.connected));
    let outputs = snapshot
        .displays
        .outputs
        .iter()
        .map(osd_output)
        .collect::<Vec<_>>();
    match flamewm_shell::osd::target_output(preferred, &outputs) {
        Some(target) => (target.geometry, f32::from(target.scale_percent) / 100.0),
        None => (surfaces.work_area(), 1.0),
    }
}

fn should_restore_start_after_context_menu(
    start_open: bool,
    context_menu: Option<&flamewm_shell::ContextMenuState>,
) -> bool {
    start_open
        && context_menu
            .is_some_and(|menu| matches!(&menu.kind, flamewm_shell::ContextMenuKind::StartApp(_)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn favorite_context_menu_restores_only_an_open_start_menu() {
        let start_menu = flamewm_shell::ContextMenuState {
            kind: flamewm_shell::ContextMenuKind::StartApp(flamewm_api::DesktopAppId::new(
                "org.example.calc",
            )),
            revision: 0,
            output: None,
            interaction: None,
            anchor: None,
        };
        assert!(super::should_restore_start_after_context_menu(
            true,
            Some(&start_menu)
        ));
        assert!(!super::should_restore_start_after_context_menu(
            false,
            Some(&start_menu)
        ));
        assert!(!super::should_restore_start_after_context_menu(true, None));
        let other_menu = flamewm_shell::ContextMenuState {
            kind: flamewm_shell::ContextMenuKind::Workspace { index: 0 },
            ..start_menu
        };
        assert!(!super::should_restore_start_after_context_menu(
            true,
            Some(&other_menu)
        ));
    }

    #[test]
    fn control_output_prefers_keyboard_focus_and_rejects_invalid_explicit_targets() {
        use flamewm_api::OutputId;
        let a = OutputId::new("A");
        let b = OutputId::new("B");
        let panel_outputs = [a.clone(), b.clone()];
        let connected = panel_outputs.clone();
        let primary = [a.clone()];
        assert_eq!(
            super::resolve_control_output(
                None,
                &panel_outputs,
                &connected,
                Some(&b),
                Some(&a),
                &primary
            ),
            Some(b.clone()),
            "global keyboard action follows focused window before pointer history"
        );
        assert_eq!(
            super::resolve_control_output(
                Some(&OutputId::new("gone")),
                &panel_outputs,
                &connected,
                Some(&b),
                Some(&a),
                &primary
            ),
            None,
            "an explicit stale target must not fall back to another panel"
        );
        assert_eq!(
            super::resolve_control_output(
                None,
                &panel_outputs,
                &connected,
                None,
                Some(&b),
                &primary
            ),
            Some(b),
            "pointer is the fallback when no window is focused"
        );
    }

    #[test]
    fn start_output_follows_pointer_before_focus_and_falls_back_without_a_live_panel() {
        use flamewm_api::OutputId;
        let a = OutputId::new("A");
        let b = OutputId::new("B");
        let c = OutputId::new("C");
        let panel_outputs = [a.clone(), b.clone()];
        let connected = [a.clone(), b.clone(), c.clone()];
        let primary = [a.clone()];
        assert_eq!(
            super::resolve_start_output(
                None,
                &panel_outputs,
                &connected,
                Some(&a),
                Some(&b),
                &primary
            ),
            Some(b.clone()),
            "Start opens on the pointer's output even when another window is focused"
        );
        assert_eq!(
            super::resolve_start_output(
                None,
                &panel_outputs,
                &connected,
                Some(&a),
                Some(&c),
                &primary
            ),
            Some(a.clone()),
            "a pointer on an output without a panel falls back to the shared choice"
        );
        assert_eq!(
            super::resolve_start_output(
                Some(&OutputId::new("gone")),
                &panel_outputs,
                &connected,
                Some(&a),
                Some(&b),
                &primary
            ),
            None,
            "an explicit stale target must not fall back to another panel"
        );
    }

    #[test]
    fn interaction_context_rejects_output_and_snapshot_drift() {
        let a = flamewm_api::OutputId::new("A");
        let b = flamewm_api::OutputId::new("B");
        assert!(super::interaction_target_is_current(
            Some(&b),
            &b,
            7,
            11,
            7,
            11
        ));
        assert!(!super::interaction_target_is_current(
            Some(&a),
            &b,
            7,
            11,
            7,
            11
        ));
        assert!(!super::interaction_target_is_current(
            Some(&b),
            &b,
            6,
            11,
            7,
            11
        ));
        assert!(!super::interaction_target_is_current(
            Some(&b),
            &b,
            7,
            10,
            7,
            11
        ));
    }

    #[test]
    fn media_node_actions_route_to_active_player_with_revision() {
        let media = flamewm_api::system::MediaSnapshot {
            active_bus_name: "org.mpris.MediaPlayer2.test".to_owned(),
            ..Default::default()
        };
        let bus = "org.mpris.MediaPlayer2.test";
        let cases = [
            (
                "previous",
                flamewm_api::system::SystemAction::Previous {
                    bus_name: bus.to_owned(),
                },
            ),
            (
                "playpause",
                flamewm_api::system::SystemAction::PlayPause {
                    bus_name: bus.to_owned(),
                },
            ),
            (
                "next",
                flamewm_api::system::SystemAction::Next {
                    bus_name: bus.to_owned(),
                },
            ),
        ];
        for (command, expected) in cases {
            match super::media_system_request(&media, 42, command) {
                Some(super::ControlRequest::SystemAction {
                    action,
                    expected_revision,
                }) => {
                    assert_eq!(format!("{action:?}"), format!("{expected:?}"), "{command}");
                    assert_eq!(expected_revision, 42, "{command}");
                }
                _ => panic!("media.{command} must produce a SystemAction request"),
            }
        }
    }

    #[test]
    fn media_node_actions_without_player_or_unknown_command_are_dropped() {
        let no_player = flamewm_api::system::MediaSnapshot::default();
        for command in ["previous", "playpause", "next"] {
            assert!(
                super::media_system_request(&no_player, 1, command).is_none(),
                "media.{command} without an active player must be dropped"
            );
        }
        let media = flamewm_api::system::MediaSnapshot {
            active_bus_name: "org.mpris.MediaPlayer2.test".to_owned(),
            ..Default::default()
        };
        assert!(super::media_system_request(&media, 1, "stop").is_none());
    }

    #[test]
    fn escape_close_clears_start_and_transient_state() {
        let mut start_open = true;
        let mut start_query = "fire".to_owned();
        let mut context_menu = Some(flamewm_shell::ContextMenuState {
            kind: flamewm_shell::ContextMenuKind::Workspace { index: 0 },
            revision: 1,
            output: None,
            interaction: None,
            anchor: None,
        });

        super::clear_transient_state_fields(&mut start_open, &mut start_query, &mut context_menu);

        assert!(!start_open);
        assert!(start_query.is_empty(), "close clears the search query");
        assert!(context_menu.is_none());
    }

    #[test]
    fn rail_category_sets_start_open_only_after_the_surface_opens() {
        let source = super::super::tests::production_source();
        let arm = source
            .split_once("ShellControl::SelectStartCategory {")
            .and_then(|(_, rest)| rest.split_once("ShellControl::OpenPopover {"))
            .map(|(body, _)| body)
            .expect("SelectStartCategory branch must exist");
        let open = arm
            .find("self.open_start_surface(")
            .expect("SelectStartCategory must open the surface");
        let flag = arm
            .find("self.start_open = true;")
            .expect("SelectStartCategory must set start_open on success");
        assert!(
            flag > open,
            "start_open must not be set before open_start_surface: its fresh-session reset runs \
             only while the flag is still false"
        );
    }
}
