use super::*;

impl ShellSurfaces {
    pub fn create(runtime: &mut SurfaceRuntime, snapshot: &ShellSnapshot) -> Result<Self, String> {
        let first = snapshot.panels.panels.first().cloned().ok_or_else(|| {
            let outputs = snapshot
                .displays
                .outputs
                .iter()
                .map(|output| {
                    format!(
                        "{} connected={} mode={} geometry={:?}",
                        output.id.as_str(),
                        output.connected,
                        output.current_mode.0,
                        output.geometry,
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("GetPanels returned no panel (displays: [{outputs}])")
        })?;
        let contexts = panel_contexts_for_snapshot(snapshot, first.edge);
        let primary_placement = contexts
            .iter()
            .find(|context| context.panel.output == first.output)
            .cloned()
            .ok_or_else(|| "GetDisplays returned no connected panel output".to_owned())?;
        let metrics = ShellMetrics::default();
        let primary_panel = create_panel_surface(runtime, &primary_placement)?;
        let output = primary_placement.output.clone();
        let panel_snapshot = primary_placement.panel.clone();
        // Popup anchors are placed in logical pixels (`SurfaceConfig` is logical), so the native
        // panel and output rects are converted first.
        let (logical_panel, logical_output) = {
            let mut logical_panel = panel_snapshot.clone();
            logical_panel.geometry = panel_native_logical_rect(panel_snapshot.geometry);
            let mut logical_output = output.clone();
            logical_output.geometry = panel_native_logical_rect(output.geometry);
            (logical_panel, logical_output)
        };
        let start = create_surface(
            runtime,
            START_ARTIFACT,
            popup_config(
                "FlameWM start",
                SurfaceRole::PopupMenu,
                primary_placement.start_layout.popover,
            ),
        )?;
        let start_flyout = create_surface(
            runtime,
            START_FLYOUT_ARTIFACT,
            popup_config(
                "FlameWM start flyout",
                SurfaceRole::PopupMenu,
                primary_placement.start_layout.popover,
            ),
        )?;
        let task_menu = create_surface(
            runtime,
            TASK_MENU_ARTIFACT,
            popup_config(
                "FlameWM task menu",
                SurfaceRole::DropdownMenu,
                flamewm_api::Rect::new(output.geometry.x, output.geometry.y, 217, 180),
            ),
        )?;
        let media = create_surface(
            runtime,
            MEDIA_ARTIFACT,
            status_popup_config(
                crate::quick_controls::host::MEDIA_POPUP_TITLE,
                flamewm_shell_core::MEDIA_POPOVER_SIZE,
                panel_anchor(&logical_panel, &logical_output, metrics, 1),
            ),
        )?;
        let usage = create_surface(
            runtime,
            USAGE_ARTIFACT,
            status_popup_config(
                USAGE_POPUP_TITLE,
                flamewm_shell_core::USAGE_POPOVER_SIZE,
                panel_anchor(&logical_panel, &logical_output, metrics, 1),
            ),
        )?;
        let launcher = create_surface(
            runtime,
            LAUNCHER_ARTIFACT,
            popup_config(
                "FlameWM launcher",
                SurfaceRole::PopupMenu,
                flamewm_api::Rect::new(output.geometry.x, output.geometry.y, 600, 360),
            ),
        )?;
        let clipboard = create_surface(
            runtime,
            CLIPBOARD_ARTIFACT,
            popup_config(
                "FlameWM clipboard history",
                SurfaceRole::PopupMenu,
                flamewm_api::Rect::new(output.geometry.x, output.geometry.y, 600, 360),
            ),
        )?;
        let polkit = create_surface(
            runtime,
            POLKIT_ARTIFACT,
            popup_config(
                "FlameWM authentication",
                SurfaceRole::PopupMenu,
                flamewm_api::Rect::new(output.geometry.x, output.geometry.y, 420, 260),
            ),
        )?;
        let bluetooth = create_surface(
            runtime,
            BLUETOOTH_ARTIFACT,
            popup_config(
                "FlameWM Bluetooth pairing",
                SurfaceRole::PopupMenu,
                flamewm_api::Rect::new(output.geometry.x, output.geometry.y, 420, 260),
            ),
        )?;
        let mut panels = vec![PanelSurfaceRecord {
            panel: primary_panel,
            placement: primary_placement.clone(),
            backdrop: None,
        }];
        for context in contexts {
            if context.output.id == primary_placement.output.id {
                continue;
            }
            let panel = create_panel_surface(runtime, &context)?;
            panels.push(PanelSurfaceRecord {
                panel,
                placement: context,
                backdrop: None,
            });
        }
        Ok(Self {
            start,
            start_flyout,
            start_flyout_shown: false,
            start_rect: None,
            task_menu,
            media,
            usage,
            launcher,
            launcher_output: None,
            clipboard,
            clipboard_output: None,
            polkit,
            polkit_open: false,
            polkit_output: None,
            bluetooth,
            bluetooth_open: false,
            bluetooth_output: None,
            panels,
            selected_output: None,
            transient_output: None,
            transient: None,
            start_motion: false,
            popup_slide: None,
            native_verified: std::cell::Cell::new(None),
            sync_memo: None,
        })
    }

    /// Dismiss of every transient: a configured slide slides out through `hide`; otherwise
    /// each surface unmaps at once. Reopen paths use it too, so a closing overlay is reversed
    /// by the following `show`.
    pub fn close_transients(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        // Every transient closes through `hide`. With no slide, `hide` runs the full close cleanup
        // (grab release, unmap, backdrop clear, backbuffer release, live composition forget).
        // `close_surface` skipped that cleanup: the closed Start frame stayed in the backbuffer and
        // the live composition and showed as a ghost, and popups kept their blur backdrop.
        // Attempt every surface: one failed hide must not leave the others open.
        let mut first_error = None;
        for surface in [
            self.start,
            self.start_flyout,
            self.task_menu,
            self.media,
            self.usage,
        ] {
            if let Err(error) = runtime.hide(surface) {
                first_error.get_or_insert_with(|| ui_error(error));
            }
        }
        // A surface whose hide failed may still be mapped. Keep the markers so the next close
        // retries it, instead of forgetting it.
        if let Some(error) = first_error {
            return Err(error);
        }
        self.transient = None;
        self.transient_output = None;
        self.start_flyout_shown = false;
        self.start_rect = None;
        Ok(())
    }

    /// Unmaps the task menu at once, skipping any slide-out, before its content is replaced by the
    /// next menu. A menu that is still sliding out would otherwise show the new content mid-slide.
    pub fn unmap_task_menu_now(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), flamewm_ui_x11::UiBackendError> {
        runtime.hide_now(self.task_menu)
    }

    /// Close only the context-menu surface; the control owner decides whether an underlying
    /// popup should be restored afterward.
    pub fn close_context_menu(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        crate::input_trace::trace!("menu close transient={:?}", self.transient);
        runtime.hide(self.task_menu).map_err(ui_error)?;
        // A StartApp menu opens over a Start that stays mapped, and its open overwrote the
        // StartGroup marker. While Start is still open (`start_rect` is set only then), restore
        // that marker so the next Start toggle closes Start instead of reopening it.
        if self.transient == Some(Transient::ContextMenu) && self.start_rect.is_some() {
            self.transient = Some(Transient::StartGroup);
        } else {
            self.transient = None;
            self.transient_output = None;
        }
        Ok(())
    }

    /// Sets whether Start toggles animate out (a Start slide, fade, or lamp is configured).
    pub fn set_start_motion(&mut self, configured: bool) {
        self.start_motion = configured;
    }

    /// Sets the slide for task menu, media, and status popups on their next open. `None`
    /// keeps the immediate path. Start keeps its own slide from `set_start_motion`.
    pub fn set_popup_slide(&mut self, slide: Option<SlideConfig>) {
        self.popup_slide = slide;
    }

    pub(super) fn show_grabbed(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: SurfaceHandle,
        rect: flamewm_api::Rect,
        transient: Transient,
    ) -> Result<(), String> {
        self.map_raise_grab(runtime, surface, rect)?;
        self.transient = Some(transient);
        self.transient_output = Some(self.selected().placement.output.id.clone());
        Ok(())
    }

    pub(super) fn prepare_traced(
        &self,
        runtime: &mut SurfaceRuntime,
        surface: SurfaceHandle,
        rect: flamewm_api::Rect,
        trace: &GeometryTrace,
    ) -> Result<(), String> {
        if rect.width <= 0 || rect.height <= 0 {
            return Err(PopupRefusal::PendingLayout.to_string());
        }
        runtime
            .move_resize_traced(
                surface,
                rect.x,
                rect.y,
                checked_size(rect.width)?,
                checked_size(rect.height)?,
                Some(*trace),
            )
            .map_err(ui_error)
    }

    /// Present step for the grabbed tail: canonical `present_mapped` path
    /// (show = `geometry/move_resize` origin-tracked + map/raise/present).
    /// No separate raise or redraw chains: `show` owns the single ordered
    /// present cycle, then the single group grab.
    pub(super) fn map_raise_grab(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: SurfaceHandle,
        rect: flamewm_api::Rect,
    ) -> Result<(), String> {
        self.prepare_traced(runtime, surface, rect, &GeometryTrace::begin("shell-popup"))?;
        // Reopen after a `hide` close must repaint the whole surface (see `close_transients`).
        runtime.mark_full(surface).map_err(ui_error)?;
        runtime.show(surface).map_err(ui_error)?;
        if runtime.grab_pointer(surface).is_err() {
            // The caller sets its transient marker only on success; unmap the refused popup so the
            // mapped surface and the untouched state agree.
            let _ = runtime.hide_now(surface);
            return Err(PopupRefusal::PointerGrabRefused.to_string());
        }
        Ok(())
    }

    /// Present step without grab (Start root / remeasure tail): canonical
    /// present via `show` only.
    pub(super) fn map_raise(
        &self,
        runtime: &mut SurfaceRuntime,
        surface: SurfaceHandle,
        rect: flamewm_api::Rect,
    ) -> Result<(), String> {
        self.prepare_traced(runtime, surface, rect, &GeometryTrace::begin("shell-popup"))?;
        runtime.show(surface).map_err(ui_error)
    }
}
