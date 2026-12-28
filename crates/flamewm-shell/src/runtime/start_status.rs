use super::*;
use crate::popup_controller::{self, PopupSpec};
use crate::popup_role::PopupRole;
use flamewm_ui_core::popover::PopoverAlign;

pub(super) fn should_close_transients_for_context_menu(kind: &ContextMenuKind) -> bool {
    !matches!(kind, ContextMenuKind::StartApp(_))
}

impl ShellSurfaces {
    pub fn toggle_start(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        if self.transient == Some(Transient::StartGroup) {
            if start_toggle_animates(self.start_motion) {
                // Animated close: `hide` keeps the grab/focus bookkeeping and plays the motion.
                // The task menu and media are not open here (`transient` names only Start), so
                // unmapping them would only repeat a present on unrelated surfaces.
                runtime.hide(self.start).map_err(ui_error)?;
                if self.start_flyout_shown {
                    runtime.hide(self.start_flyout).map_err(ui_error)?;
                }
                self.start_flyout_shown = false;
                self.start_rect = None;
                self.transient = None;
                self.transient_output = None;
                return Ok(());
            }
            return self.close_transients(runtime);
        }
        // A closing Start overlay is reversed by `show`, so it must not be cut short here.
        if start_toggle_animates(self.start_motion) {
            // Opening Start replaces these at once: `hide` would slide them out and keep their
            // pointer grab while Start opens, so they close through `hide_now`.
            // Attempt every popup so one failed unmap does not skip the rest.
            let mut first_error = None;
            for surface in [self.task_menu, self.media, self.usage] {
                if let Err(error) = runtime.hide_now(surface) {
                    first_error.get_or_insert_with(|| ui_error(error));
                }
            }
            // A popup whose unmap failed may still be mapped. Keep its marker so a retry or the
            // next close reaches it, and do not open Start over it.
            if let Some(error) = first_error {
                return Err(error);
            }
            // Those popups are unmapped now. Clear their marker so a Start open that is refused
            // below does not leave `transient` naming a hidden surface.
            if matches!(
                self.transient,
                Some(Transient::Media | Transient::Usage | Transient::ContextMenu)
            ) {
                self.transient = None;
                self.transient_output = None;
            }
        } else {
            self.close_transients(runtime)?;
        }
        self.open_start_group_measured(runtime)
    }

    /// Single measured unified Start show via the shared popup
    /// transaction (`runtime::start_surface`). Never mapped at 0,0:
    /// missing layout/anchor refuses via `PopupError`.
    pub(super) fn open_start_group_measured(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), String> {
        let output = self.selected().placement.output.id.clone();
        self.open_start_group_on(runtime, &output)
    }

    pub(super) fn open_start_group_on(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: &flamewm_api::OutputId,
    ) -> Result<(), String> {
        // Scale first: it re-reads the native device scale, and the placement below must be
        // derived from that fresh value, not the one cached at shell start.
        let surfaces = [self.start, self.start_flyout];
        self.apply_output_scale_refreshing(runtime, output, "start", &surfaces)?;
        let panel = self
            .for_output(output)
            .ok_or_else(|| self.output_unavailable("start", output))?;
        // Reopen must paint every pixel: the closed frame may still sit in the retained backbuffer
        // (no size change on unmap), and the document is clean, so `show` would map the stale frame.
        runtime.mark_full(self.start).map_err(ui_error)?;
        let rect = start_surface::open(
            runtime,
            panel.panel,
            self.start,
            panel.placement.work_area,
            panel.placement.panel.edge,
        )?;
        self.start_rect = Some(rect);
        self.transient = Some(Transient::StartGroup);
        self.transient_output = Some(output.clone());
        Ok(())
    }

    pub fn open_start_group_for_output(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: &flamewm_api::OutputId,
    ) -> Result<(), String> {
        if self.transient == Some(Transient::StartGroup)
            && self.transient_output.as_ref() == Some(output)
        {
            return self.resize_start_group_for_output(runtime, output);
        }
        if self.transient.is_some() {
            self.close_transients(runtime)?;
        }
        self.open_start_group_on(runtime, output)
    }

    pub(super) fn resize_start_group_for_output(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: &flamewm_api::OutputId,
    ) -> Result<(), String> {
        let surfaces = [self.start, self.start_flyout];
        self.apply_output_scale_refreshing(runtime, output, "start", &surfaces)?;
        let panel = self
            .for_output(output)
            .ok_or_else(|| self.output_unavailable("start", output))?;
        let rect = start_surface::refit(
            runtime,
            panel.panel,
            self.start,
            panel.placement.work_area,
            panel.placement.panel.edge,
            POPUP_GAP,
        )
        .map_err(|error| error.to_string())?;
        self.start_rect = Some(rect);
        self.map_raise(runtime, self.start, rect)
    }

    /// Last presented Start rail rect (device px), the flyout anchor.
    #[must_use]
    pub fn start_rect(&self) -> Option<flamewm_api::Rect> {
        self.start_rect
    }

    #[must_use]
    pub fn is_start_flyout_shown(&self) -> bool {
        self.start_flyout_shown
    }

    /// Presents the flyout column at `rect` (device px). It never takes the pointer grab:
    /// the rail owns the Start grab, and the shell classifies presses on the flyout as inside.
    pub fn show_start_flyout(
        &mut self,
        runtime: &mut SurfaceRuntime,
        rect: flamewm_api::Rect,
    ) -> Result<(), String> {
        // Same reopen rule as the Start rail: a flyout closed through `hide` can keep a same-size
        // backbuffer (the release only shrinks an oversized one), and a clean document would map
        // that stale frame.
        runtime.mark_full(self.start_flyout).map_err(ui_error)?;
        self.map_raise(runtime, self.start_flyout, rect)?;
        self.start_flyout_shown = true;
        Ok(())
    }

    /// Hides the flyout column; a no-op while it is already hidden.
    pub fn hide_start_flyout(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        if !self.start_flyout_shown {
            return Ok(());
        }
        // `hide` (not `close_surface`) so the closed flyout runs the same close cleanup as the Start
        // rail: backdrop clear and backbuffer shrink. The flyout never has a slide, so this unmaps
        // at once.
        runtime.hide(self.start_flyout).map_err(ui_error)?;
        self.start_flyout_shown = false;
        Ok(())
    }

    #[must_use]
    pub fn is_start_group_open(&self) -> bool {
        self.transient == Some(Transient::StartGroup)
    }

    #[must_use]
    pub fn is_usage_open(&self) -> bool {
        self.transient == Some(Transient::Usage)
    }

    pub fn resize_usage(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        if !self.is_usage_open() {
            return Ok(());
        }
        let output = self
            .transient_output
            .clone()
            .ok_or_else(|| "usage popup output is unavailable".to_owned())?;
        // Scale first: a device-scale change re-derives the placement read below.
        let surfaces = [self.usage];
        self.apply_output_scale_refreshing(runtime, &output, "usage popup", &surfaces)?;
        let panel = self
            .for_output(&output)
            .ok_or_else(|| self.output_unavailable("usage popup", &output))?;
        let edge = panel.placement.panel.edge;
        popup_controller::prepare_popup(
            runtime,
            panel.panel,
            self.usage,
            PopupSpec::from_role(PopupRole::Usage, PopoverAlign::End),
            panel.placement.work_area,
            status_surface::edge_for_panel_edge(edge),
            edge,
            POPUP_GAP,
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    }

    #[must_use]
    pub fn is_media_open(&self) -> bool {
        self.transient == Some(Transient::Media)
    }

    pub fn open_status(&mut self, runtime: &mut SurfaceRuntime, name: &str) -> Result<(), String> {
        // J07: media stays in-process; audio/network/clock delegate to the
        // helper via the supervisor (caller path in main.rs). Direct
        // in-process opens of helper-owned popups are refused here so the
        // parent never regrows native ownership.
        if matches!(name, "volume" | "audio" | "network" | "clock") {
            return Err(format!("quick-control {name} owned by helper process"));
        }
        // Live path: stable panel node ids, edge from the panel edge, Align
        // End; no fixed popup_rect. Single measured show via the shared
        // `status_surface` transaction (see open_status_anchored_id).
        self.open_status_anchored_id(runtime, name, status_surface::spec().source_node_id)
    }

    pub fn open_status_for_output(
        &mut self,
        runtime: &mut SurfaceRuntime,
        name: &str,
        output: &flamewm_api::OutputId,
    ) -> Result<(), String> {
        let (popup, transient, role) = match name {
            "media" => (self.media, Transient::Media, PopupRole::Media),
            "usage" => (self.usage, Transient::Usage, PopupRole::Usage),
            _ => return Err(format!("unsupported shell popup {name}")),
        };
        if self.for_output(output).is_none() {
            return Err(self.output_unavailable("popup", output));
        }
        self.close_transients(runtime)?;
        runtime
            .set_slide(popup, self.popup_slide)
            .map_err(ui_error)?;
        self.apply_output_scale_refreshing(runtime, output, "popup", &[popup])?;
        let panel = self
            .for_output(output)
            .ok_or_else(|| self.output_unavailable("popup", output))?;
        let (panel_handle, work_area, edge) = (
            panel.panel,
            panel.placement.work_area,
            panel.placement.panel.edge,
        );
        status_surface::open_role(runtime, panel_handle, popup, role, work_area, edge)?;
        self.transient = Some(transient);
        self.transient_output = Some(output.clone());
        Ok(())
    }

    /// Anchored open from a stable panel node id (`tray-media`,
    /// `tray-volume`, `tray-network`, `clock-button`).
    /// Single measured show via the shared `status_surface` transaction.
    /// Refuses `PendingLayout`/`PendingAnchor`; never maps at 0,0.
    pub fn open_status_anchored_id(
        &mut self,
        runtime: &mut SurfaceRuntime,
        name: &str,
        source_id: &str,
    ) -> Result<(), String> {
        let (surface, transient) = match name {
            "media" => (self.media, Transient::Media),
            _ => return Err(format!("unsupported shell popup {name}")),
        };
        // Contract: this entry resolves the source id from the role spec;
        // the id path keeps accepting the legacy caller-supplied id only
        // when it matches the role's canonical source node.
        let spec = status_surface::spec();
        if source_id != spec.source_node_id {
            return Err(format!("unsupported shell popup source {source_id}"));
        }
        self.close_transients(runtime)?;
        runtime
            .set_slide(surface, self.popup_slide)
            .map_err(ui_error)?;
        let output = self.selected().placement.output.id.clone();
        self.apply_output_scale_refreshing(runtime, &output, "popup", &[surface])?;
        status_surface::open(
            runtime,
            self.selected().panel,
            surface,
            self.selected().placement.work_area,
            self.selected().placement.panel.edge,
        )?;
        self.transient = Some(transient);
        self.transient_output = Some(self.selected().placement.output.id.clone());
        Ok(())
    }

    pub fn open_context_menu(
        &mut self,
        runtime: &mut SurfaceRuntime,
        state: &ContextMenuState,
        snapshot: &ShellSnapshot,
        backdrop: (u8, u8),
    ) -> Result<(), String> {
        let output = state
            .output
            .as_ref()
            .ok_or_else(|| "context menu has no source output".to_owned())?;
        if self.for_output(output).is_none() {
            return Err(self.output_unavailable("context menu", output));
        }
        self.select_panel_output(output);
        // The StartApp context menu is layered over the still-open Start menu.
        // Other context menus keep replacing existing transients as before.
        if should_close_transients_for_context_menu(&state.kind) {
            self.close_transients(runtime)?;
        }
        // Shrink the native surface to its visible content rows so no
        // spare (black) area remains for the shape mask to cover.
        let rows = crate::taskbar::context_menu::visible_row_count_for_kind(
            &snapshot.panels,
            &snapshot.windows,
            &snapshot.displays.outputs,
            snapshot.workspaces.as_ref(),
            &state.kind,
        );
        let surfaces = [self.task_menu];
        self.apply_output_scale_refreshing(runtime, output, "context menu", &surfaces)?;
        let panel = self
            .for_output(output)
            .ok_or_else(|| self.output_unavailable("context menu", output))?;
        // A device-scale refresh leaves the scale percent unchanged, so the size stays valid.
        let percent = x_px_scale_percent(panel.placement.output.shell_scale_percent);
        let logical = context_menu_size(rows);
        let size = flamewm_api::Size::new(
            flamewm_platform::panel::logical_to_physical(logical.width.max(0) as u16, percent),
            flamewm_platform::panel::logical_to_physical(logical.height.max(0) as u16, percent),
        );
        // A12-1: clamp inside the panel-aware work area so a menu opened near
        // the panel stops above the panel strip instead of under it.
        let rect = context_menu_rect_for_placement(&panel.placement, state.anchor, size);
        runtime
            .set_popup_backdrop(self.task_menu, Some(backdrop))
            .map_err(ui_error)?;
        self.show_grabbed(runtime, self.task_menu, rect, Transient::ContextMenu)
    }

    pub fn quick_anchor_for_output(
        &self,
        runtime: &SurfaceRuntime,
        output: &flamewm_api::OutputId,
        fallback: &flamewm_api::Rect,
        source_id: &str,
    ) -> Option<flamewm_api::Rect> {
        let panel = self.for_output(output)?;
        Some(
            crate::runtime::retained_source_rect(runtime, panel.panel, source_id)
                .unwrap_or(*fallback),
        )
    }
}
