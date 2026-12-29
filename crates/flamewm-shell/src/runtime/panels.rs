use super::*;

/// First retry of a failed panel sync comes 0.5 s after the failure; each further failure on the
/// same inputs doubles that, capped at 5 s. The cap never disarms: a panel that is still missing
/// keeps retrying every 5 s rather than waiting for the next snapshot change.
const PANEL_SYNC_RETRY_BASE: std::time::Duration = std::time::Duration::from_millis(500);
const PANEL_SYNC_RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(5);

#[must_use]
fn panel_sync_retry_delay(failures: u8) -> std::time::Duration {
    (PANEL_SYNC_RETRY_BASE * (1u32 << failures.min(4))).min(PANEL_SYNC_RETRY_CAP)
}

impl SyncMemo {
    fn new(snapshot: &ShellSnapshot, failures: u8, retry_at: Option<std::time::Instant>) -> Self {
        Self {
            outputs: snapshot.displays.outputs.clone(),
            panels: snapshot.panels.panels.clone(),
            device_scale_thousandths: native_device_scale_thousandths(),
            failures,
            retry_at,
        }
    }

    /// Whether `snapshot` carries the same output, panel and native scale facts as this memo.
    fn matches(&self, snapshot: &ShellSnapshot) -> bool {
        self.device_scale_thousandths == native_device_scale_thousandths()
            && self.panels == snapshot.panels.panels
            && self.outputs == snapshot.displays.outputs
    }
}

impl ShellSurfaces {
    /// Builds the gradient taskbar image on every panel from its own edge. Solid is a no-op here:
    /// settings projection hides the image. The image is a bounded 32-step alpha ramp.
    pub fn apply_taskbar_gradient(
        &self,
        runtime: &mut SurfaceRuntime,
        settings: &flamewm_api::settings::SettingsSnapshot,
    ) -> Result<(), String> {
        const STEPS: u32 = 32;
        let text = |key: &str| match settings.values.get(key) {
            Some(flamewm_api::settings::SettingValue::Text(value)) => Some(value.as_str()),
            _ => None,
        };
        if text("taskbar.fill") != Some("gradient") {
            return Ok(());
        }
        for record in &self.panels {
            let origin = match text("taskbar.gradientEdge") {
                Some("top") => flamewm_api::PanelEdge::Top,
                Some("bottom") => flamewm_api::PanelEdge::Bottom,
                Some("left") => flamewm_api::PanelEdge::Left,
                Some("right") => flamewm_api::PanelEdge::Right,
                _ => record.placement.panel.edge,
            };
            // Vertical edges fade down the bar's rows; side edges fade across its columns.
            let vertical = matches!(
                origin,
                flamewm_api::PanelEdge::Top | flamewm_api::PanelEdge::Bottom
            );
            let from_start = matches!(
                origin,
                flamewm_api::PanelEdge::Top | flamewm_api::PanelEdge::Left
            );
            let (width, height) = if vertical { (1, STEPS) } else { (STEPS, 1) };
            // The fill colour is the bar's own surface colour: read back from the taskbar background.
            let colour = crate::projection::taskbar_surface();
            let pixels = flamewm_shell_core::dock::gradient_ramp(
                [colour.r, colour.g, colour.b],
                colour.a,
                STEPS as usize,
                from_start,
            );
            let image = flamewm_ui_x11::RuntimeImage {
                source: format!(
                    "taskbar-gradient-{origin:?}-{:02x}{:02x}{:02x}{:02x}",
                    colour.r, colour.g, colour.b, colour.a
                ),
                width,
                height,
                pixels,
            };
            runtime
                .with_document(record.panel, |document| {
                    document.image_rgba8("taskbar-gradient", image)?;
                    document.visible("taskbar-gradient", true)
                })
                .map_err(|error| format!("taskbar gradient paint: {error:?}"))?;
        }
        Ok(())
    }

    /// Shows or hides every taskbar panel surface. Disabling the taskbar hides all of them;
    /// enabling restores only the panels the platform reports visible.
    pub fn apply_taskbar_enabled(
        &self,
        runtime: &mut SurfaceRuntime,
        enabled: bool,
    ) -> Result<(), String> {
        for record in &self.panels {
            let show = enabled && record.placement.panel.visible;
            let result = if show {
                runtime.show(record.panel)
            } else {
                runtime.hide(record.panel)
            };
            result.map_err(|error| format!("taskbar visibility: {error:?}"))?;
        }
        Ok(())
    }

    /// Publishes the dock frame on every panel surface: floating reserves the bar's edge and
    /// rounds its corners; classic passes `None` so the surface returns to legacy behaviour.
    pub fn apply_dock_frame(
        &self,
        runtime: &mut SurfaceRuntime,
        frame: TaskbarFrame,
    ) -> Result<(), String> {
        for record in &self.panels {
            let placement = &record.placement;
            let mut panel = OutputPanel::new(
                placement.output.id.clone(),
                placement.output.geometry,
                placement.panel.edge,
                x_px_scale_percent(placement.output.shell_scale_percent),
            );
            panel.set_logical_size(placement.panel.logical_size);
            panel.frame = frame;
            let declared_edge = match placement.panel.edge {
                PanelEdge::Bottom => DockEdge::Bottom,
                PanelEdge::Top => DockEdge::Top,
                PanelEdge::Left => DockEdge::Left,
                PanelEdge::Right => DockEdge::Right,
            };
            let edge = frame.floating.then_some(declared_edge);
            // The strut always names the bar's edge. Without it a classic bar on a secondary output
            // (not flush with the layout edge) matches no root-edge inference and reserves nothing,
            // so maximize and tiling ran over it. The corner mask and band stay floating-only.
            let strut_edge = Some(declared_edge);
            let radius = if frame.floating {
                u32::try_from(panel.corner_radius()).unwrap_or(0)
            } else {
                0
            };
            // A binary XShape mask alone makes jagged corners: the painted taskbar
            // must also use the same physical radius through its scaled UI scene.
            let scale_percent = x_px_scale_percent(placement.output.shell_scale_percent);
            let logical_radius = radius as f32 / panel_ui_scale(scale_percent);
            runtime
                .with_document(record.panel, |document| {
                    document.corner_radius("taskbar", logical_radius)
                })
                .map_err(|error| format!("panel corner paint: {error:?}"))?;
            runtime
                .set_dock_frame(record.panel, strut_edge, radius, None)
                .map_err(|error| format!("panel dock frame: {error:?}"))?;
            // Floating: the window is the bar plus the margin strip, so shape it to the bar band and
            // route strip pointers to the entries. Classic: the whole window is the bar.
            let band = edge.map(|edge| (edge, u32::try_from(panel.thickness()).unwrap_or(0)));
            runtime
                .set_panel_band(record.panel, band)
                .map_err(|error| format!("panel band: {error:?}"))?;
        }
        Ok(())
    }

    pub(super) fn primary(&self) -> &PanelSurfaceRecord {
        // Invariant: `create` and `sync_panel_context` never leave `panels`
        // empty, and the primary record is kept at index 0.
        &self.panels[0]
    }

    pub(super) fn selected(&self) -> &PanelSurfaceRecord {
        self.selected_output
            .as_ref()
            .and_then(|output| {
                self.panels
                    .iter()
                    .find(|record| &record.placement.output.id == output)
            })
            .unwrap_or_else(|| self.primary())
    }

    pub(super) fn for_output(&self, output: &flamewm_api::OutputId) -> Option<&PanelSurfaceRecord> {
        self.panels
            .iter()
            .find(|record| &record.placement.output.id == output)
    }

    /// Error for a lookup of `output` that has no panel record. Logs the retained records' output
    /// ids and connected flags, the state that decides whether the lookup can succeed.
    pub(super) fn output_unavailable(&self, label: &str, output: &flamewm_api::OutputId) -> String {
        let message = format!(
            "{label} output {output} is unavailable (records: {})",
            connected_flags(self.panels.iter().map(|record| &record.placement.output)),
        );
        flamewm_api::diag_eprintln!("flamewm-shell: {message}");
        message
    }

    /// Set the output that owns the next popup transaction.
    pub fn select_panel_output(&mut self, output: &flamewm_api::OutputId) -> bool {
        if !self
            .panels
            .iter()
            .any(|record| &record.placement.output.id == output)
        {
            return false;
        }
        // Every routed event selects its origin; re-selecting the same output would
        // clone the id into the slot for nothing.
        if self.selected_output.as_ref() != Some(output) {
            self.selected_output = Some(output.clone());
        }
        true
    }

    /// Resolve panel input to its output. Events from the one shared transient
    /// keep the opener's output, so popup actions stay on the monitor that opened it.
    pub fn input_output(&self, surface: SurfaceHandle) -> Option<flamewm_api::OutputId> {
        self.panels
            .iter()
            .find(|record| record.panel == surface)
            .map(|record| record.placement.output.id.clone())
            .or_else(|| {
                (surface == self.launcher)
                    .then(|| self.launcher_output.clone())
                    .flatten()
            })
            .or_else(|| {
                (surface == self.clipboard)
                    .then(|| self.clipboard_output.clone())
                    .flatten()
            })
            .or_else(|| {
                // Card keys are dropped as Ignore without this, so typed input never reaches it.
                (surface == self.polkit)
                    .then(|| self.polkit_output.clone())
                    .flatten()
            })
            .or_else(|| {
                (surface == self.bluetooth)
                    .then(|| self.bluetooth_output.clone())
                    .flatten()
            })
            .or_else(|| {
                let owns_popup = match self.transient {
                    Some(Transient::StartGroup) => {
                        surface == self.start || surface == self.start_flyout
                    }
                    Some(Transient::ContextMenu) => surface == self.task_menu,
                    Some(Transient::Media) => surface == self.media,
                    Some(Transient::Usage) => surface == self.usage,
                    None => false,
                };
                owns_popup.then(|| self.transient_output.clone()).flatten()
            })
    }

    /// Selected panel surface for popup anchors and monitor-local presentation.
    #[must_use]
    pub fn selected_panel(&self) -> SurfaceHandle {
        self.selected().panel
    }

    /// Work area of the selected panel output (device px).
    #[must_use]
    pub fn selected_work_area(&self) -> flamewm_api::Rect {
        self.selected().placement.work_area
    }

    /// Resolve the native panel surface for an output without changing the
    /// current input selection.
    #[must_use]
    pub fn panel_for_output(&self, output: &flamewm_api::OutputId) -> Option<SurfaceHandle> {
        self.panels
            .iter()
            .find(|record| &record.placement.output.id == output)
            .map(|record| record.panel)
    }

    /// Native handle of the primary panel surface.
    #[must_use]
    pub fn panel(&self) -> SurfaceHandle {
        self.primary().panel
    }

    /// Every native panel surface handle, primary first.
    pub fn panel_handles(&self) -> impl Iterator<Item = SurfaceHandle> + '_ {
        self.panels.iter().map(|record| record.panel)
    }

    /// Resolve the output that originated input on a shell surface.
    pub fn select_input_output(&self, surface: SurfaceHandle) -> Option<flamewm_api::OutputId> {
        self.input_output(surface)
    }

    /// Installs each panel's desktop-layer backdrop, or none when it is opaque. Separate mode
    /// installs the unblurred layer: the tint and blur live on each element capsule, so the gaps
    /// must not be blurred. An unchanged panel, source and material installs nothing.
    pub fn apply_panel_backdrop(
        &mut self,
        runtime: &mut SurfaceRuntime,
        source: Option<&DesktopSource>,
        opacity_percent: u8,
        blur_percent: u8,
        separate: bool,
    ) -> Result<(), String> {
        let install = separate || opacity_percent < 100;
        let (opacity, blur) = if separate {
            (100, 0)
        } else {
            (opacity_percent, blur_percent)
        };
        for record in &mut self.panels {
            let panel = record.panel;
            let device = runtime.surface_device_rect(panel).map_err(ui_error)?;
            let rect = (
                device.x as i32,
                device.y as i32,
                device.width as u32,
                device.height as u32,
            );
            let wanted = PanelBackdrop {
                rect,
                opacity,
                blur,
                source: source.filter(|_| install).cloned(),
            };
            if record.backdrop.as_ref() == Some(&wanted) {
                continue;
            }
            let words = wanted
                .source
                .as_ref()
                .filter(|_| rect.2 > 0 && rect.3 > 0)
                .and_then(|_| runtime.desktop_backdrop(rect, opacity, blur));
            crate::surface_backdrop::backdrop_trace(format_args!(
                "panel={panel:?} apply rect={rect:?} opacity={opacity} blur={blur} install={}",
                words.is_some(),
            ));
            match words {
                Some(words) => runtime
                    .set_surface_backdrop(panel, Some((&words, rect.2, rect.3)))
                    .map_err(ui_error)?,
                None => runtime
                    .set_surface_backdrop(panel, None)
                    .map_err(ui_error)?,
            }
            record.backdrop = Some(wanted);
        }
        Ok(())
    }

    /// Every panel record as (native handle, output id), primary first.
    #[must_use]
    pub fn panel_outputs(&self) -> Vec<(SurfaceHandle, flamewm_api::OutputId)> {
        self.panels
            .iter()
            .map(|record| (record.panel, record.placement.output.id.clone()))
            .collect()
    }

    pub fn placement_for_output(
        &self,
        output: &flamewm_api::OutputId,
    ) -> Option<&PanelPlacementContext> {
        self.for_output(output).map(|panel| &panel.placement)
    }

    /// Records that `snapshot` was refused by `sync_panel_context`, so drift checks stay quiet
    /// until its outputs, panels or native device scale change.
    pub fn remember_refused_sync(&mut self, snapshot: &ShellSnapshot) {
        self.sync_memo = Some(SyncMemo::new(snapshot, 0, None));
    }

    /// Records that `sync_panel_context` failed on `snapshot` and arms its retry. Consecutive
    /// failures on unchanged inputs back off through `panel_sync_retry_delay`; changed inputs
    /// start the count over, so a new output or panel gets its sync at once.
    pub fn remember_failed_sync(&mut self, snapshot: &ShellSnapshot, now: std::time::Instant) {
        let failures = self
            .sync_memo
            .as_ref()
            .filter(|memo| memo.matches(snapshot))
            .map_or(0, |memo| memo.failures);
        let retry_at = now + panel_sync_retry_delay(failures);
        self.sync_memo = Some(SyncMemo::new(
            snapshot,
            failures.saturating_add(1),
            Some(retry_at),
        ));
    }

    /// Whether a sync on `snapshot` is held back: a refusal while its inputs are unchanged, or a
    /// failure until its retry deadline.
    #[must_use]
    pub fn sync_held(&self, snapshot: &ShellSnapshot, now: std::time::Instant) -> bool {
        self.sync_memo
            .as_ref()
            .is_some_and(|memo| memo.matches(snapshot) && memo.retry_at.is_none_or(|at| now < at))
    }

    /// Drops the memo after a successful sync, so a later failure starts its backoff at the first delay.
    pub fn forget_sync_memo(&mut self) {
        self.sync_memo = None;
    }

    /// Armed failed-sync retry deadline for the reactor wake. A deadline already past is not
    /// returned: the tick that finds it due either retries or finds the panels placed, and a
    /// stale wake here would spin the loop.
    #[must_use]
    pub fn panel_sync_retry_at(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        self.sync_memo
            .as_ref()
            .and_then(|memo| memo.retry_at)
            .filter(|at| *at > now)
    }

    /// Recompute the panel placement records from a fresh snapshot. Updates
    /// every retained output's record in place, creates a native panel
    /// surface for a newly connected panel output, and destroys records
    /// whose output disconnected. The primary record stays at index 0 and
    /// tracks the snapshot's first panel. Returns `Ok(false)` when no panel
    /// resolves (state untouched). On an edge switch (stored Top, snapshot
    /// Bottom) the stored edge misses, so the snapshot's own edge is used.
    pub fn sync_panel_context(
        &mut self,
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
    ) -> Result<bool, String> {
        self.native_verified.set(None);
        // Same connectivity rule as `panel_context_for_panel`. When no panel resolves, return
        // before the X round trip below: a refused sync must not cost a property read per tick.
        let any_resolves = snapshot.panels.panels.iter().any(|panel| {
            snapshot
                .displays
                .outputs
                .iter()
                .any(|output| output.connected && output.id == panel.output)
        });
        if !any_resolves {
            return Ok(false);
        }
        // This runs only on the resync path, so one property round trip is fine here. The
        // contexts below read the device-scale cache; refresh it first so they derive from the
        // current scale, not the one cached when the previous sync ran.
        runtime.refresh_device_scale();
        // Each output's panel has its own authoritative edge and geometry.
        // Filtering against the previous primary edge silently discarded
        // panels after an output swap (or a mixed-edge arrangement).
        let contexts: Vec<_> = snapshot
            .panels
            .panels
            .iter()
            .filter_map(|panel| {
                let context = panel_context_for_panel(snapshot, panel);
                if context.is_none() {
                    // Dropping a disconnected output's panel is by design; log it so it is never silent.
                    crate::log_limit::emit(
                        "panel context dropped",
                        format_args!(
                            "flamewm-shell: panel on output {} has no connected output record; \
                             dropped from placement (outputs: {})",
                            panel.output,
                            connected_flags(snapshot.displays.outputs.iter()),
                        ),
                    );
                }
                context
            })
            .collect();
        let Some(first) = contexts.first() else {
            return Ok(false);
        };
        let primary_output = first.output.id.clone();
        let existing: Vec<_> = self
            .panels
            .iter()
            .map(|record| (record.placement.output.id.clone(), record.placement.clone()))
            .collect();
        let plan = panel_reconciliation_plan(&existing, &contexts);

        // Stage all new panel surfaces hidden. A failure leaves the live
        // records and their placements untouched; staged handles are retired.
        let mut staged = Vec::new();
        for id in &plan.create {
            let Some(context) = contexts.iter().find(|context| &context.output.id == id) else {
                continue;
            };
            let mut hidden = context.clone();
            hidden.panel.visible = false;
            let panel = match create_panel_surface(runtime, &hidden) {
                Ok(panel) => panel,
                Err(error) => {
                    cleanup_staged_panels(runtime, &mut staged);
                    return Err(error);
                }
            };
            staged.push(PanelSurfaceRecord {
                panel,
                placement: context.clone(),
                backdrop: None,
            });
            if context.panel.visible {
                if let Err(error) = runtime.show(panel) {
                    cleanup_staged_panels(runtime, &mut staged);
                    return Err(ui_error(error));
                }
            }
        }

        // Retire stale native surfaces before publishing new placement
        // records. If one destroy fails, discard staged additions and leave
        // every still-live record available for the next topology retry.
        for id in &plan.remove {
            if let Some(index) = self
                .panels
                .iter()
                .position(|record| &record.placement.output.id == id)
            {
                let panel = self.panels[index].panel;
                if let Err(error) = runtime.destroy(panel) {
                    cleanup_staged_panels(runtime, &mut staged);
                    return Err(ui_error(error));
                }
                self.panels.remove(index);
            }
        }

        for id in &plan.update {
            let Some(context) = contexts.iter().find(|context| &context.output.id == id) else {
                continue;
            };
            if let Some(record) = self
                .panels
                .iter_mut()
                .find(|record| &record.placement.output.id == id)
            {
                record.placement = context.clone();
            }
        }
        self.panels.extend(staged);
        let retained: Vec<_> = contexts
            .iter()
            .map(|context| context.output.id.clone())
            .collect();
        if self
            .selected_output
            .as_ref()
            .is_some_and(|id| !retained.contains(id))
        {
            self.selected_output = None;
        }
        if self
            .transient_output
            .as_ref()
            .is_some_and(|id| !retained.contains(id))
        {
            self.transient_output = None;
        }
        // Popups and cards keep their output id only while it is retained;
        // a removed output must neither stay open nor keep routing input.
        // Closing is idempotent, so the lease-driven close in the app layer
        // may already have run.
        let stale = |id: &Option<flamewm_api::OutputId>| {
            id.as_ref().is_some_and(|id| !retained.contains(id))
        };
        if stale(&self.launcher_output) {
            self.close_launcher(runtime)?;
        }
        if stale(&self.clipboard_output) {
            self.close_clipboard(runtime)?;
        }
        if stale(&self.polkit_output) {
            self.close_polkit(runtime)?;
        }
        if stale(&self.bluetooth_output) {
            self.close_bluetooth(runtime)?;
        }
        if let Some(index) = self
            .panels
            .iter()
            .position(|record| record.placement.output.id == primary_output)
        {
            let record = self.panels.remove(index);
            self.panels.insert(0, record);
        }
        Ok(true)
    }

    /// Parent-side anchor inputs for a helper open: retained anchor +
    /// work area + panel edge. The parent computes, the helper places.
    #[must_use]
    pub fn work_area(&self) -> flamewm_api::Rect {
        self.selected().placement.work_area
    }

    /// F10: current context generation. A pure read: it synchronizes
    /// nothing and proves no freshness by itself. Freshness is
    /// established by `panel_geometry_drifted` comparing this against
    /// an incoming snapshot and resyncing before the next open.
    #[must_use]
    pub fn placement_generation(&self) -> (u64, u64) {
        (
            self.selected().placement.display_generation,
            self.selected().placement.panels_revision,
        )
    }

    /// Whether an open popup anchored to `output` remains valid under the
    /// incoming snapshot, ignoring global revision counters and other outputs.
    #[must_use]
    pub fn popup_context_unchanged(
        &self,
        output: &flamewm_api::OutputId,
        snapshot: &ShellSnapshot,
    ) -> bool {
        let Some(current) = self
            .panels
            .iter()
            .find(|record| &record.placement.output.id == output)
            .map(|record| &record.placement)
        else {
            return false;
        };
        let Some(next) = snapshot
            .panels
            .panels
            .iter()
            .find(|panel| &panel.output == output)
            .and_then(|panel| panel_context_for_panel(snapshot, panel))
        else {
            return false;
        };
        popup_context_unchanged(current, &next)
    }

    /// Detect changes in every output by stable ID, not the primary panel's
    /// position alone. `RandR` can change CRTC coordinates without a reliable
    /// panels revision/generation bump. This gate runs before every popup.
    ///
    /// Scalar-first: the length and primary-id checks here are scalar, and
    /// `panel_context_is_current` compares id/geometry/mode/scale/rotation
    /// (and panel edge/size/visibility/geometry/window) before its full
    /// `OutputSnapshot`/`PanelSnapshot` equality fallback, so ordinary drift
    /// rejects without walking mode lists or identity strings. The walk is
    /// deliberately not generation-gated, preserving detection of `RandR`
    /// changes that arrive without a revision/generation bump.
    #[must_use]
    pub fn panel_topology_drifted(&self, snapshot: &ShellSnapshot) -> bool {
        if self.panels.len() != snapshot.panels.panels.len() {
            return true;
        }
        if snapshot.panels.panels.first().map(|panel| &panel.output)
            != Some(&self.primary().placement.output.id)
        {
            return true;
        }
        // A scale-only change (the compositor publishes `_FLAMEWM_DEVICE_SCALE` without a
        // snapshot change) must still resync. The scalar compare comes first; it reads the
        // cache only, so it costs no X round trip.
        let scale = native_device_scale_thousandths();
        self.panels.iter().any(|record| {
            record.placement.device_scale_thousandths != scale
                || !panel_context_is_current(&record.placement, snapshot)
        })
    }

    /// Whether a placement was derived from a native device scale other than the cached one. The
    /// cache is re-read on every root `_FLAMEWM_DEVICE_SCALE` change, so this is true from the
    /// change until the next panel resync rebuilds the placements.
    #[must_use]
    pub fn device_scale_changed(&self) -> bool {
        let scale = native_device_scale_thousandths();
        self.panels
            .iter()
            .any(|record| record.placement.device_scale_thousandths != scale)
    }

    /// F10: edge/geometry consistency gate for every panel record.
    /// Refusal strings are returned to callers, which refuse popup open on `Err`.
    pub fn check_edge_consistent(&self) -> Result<(), String> {
        for record in &self.panels {
            let panel = record.placement.panel.geometry;
            let edge = record.placement.panel.edge;
            // Compare native panel pixels with the output in native pixels.
            // OutputSnapshot.geometry is logical (wm-wayland presentation_scale::logical_output_size).
            let ui_scale = panel_ui_scale(x_px_scale_percent(
                record.placement.output.shell_scale_percent,
            ));
            let native_scale = flamewm_ui_x11::device_scale() as f32;
            let scale = |value: i32| (value as f32 * native_scale).round() as i32;
            let logical = record.placement.output.geometry;
            let output = flamewm_api::Rect::new(
                scale(logical.x),
                scale(logical.y),
                scale(logical.width),
                scale(logical.height),
            );
            let effective_percent = (ui_scale * 100.0).round() as u32;
            let max_inset = (FLOATING_MARGIN_MAX_LOGICAL * effective_percent as i32 + 99) / 100;
            let consistent = edge_geometry_consistent(edge, panel, output, max_inset);
            debug_assert!(
                consistent,
                "panel edge {edge:?} inconsistent: panel={panel:?} output={output:?}"
            );
            if !consistent {
                return Err(format!(
                    "panel edge {edge:?} inconsistent: panel={panel:?} output={output:?}"
                ));
            }
        }
        Ok(())
    }

    /// Reapplies each panel document UI scale from its synced output. The
    /// scale is otherwise set only at surface creation, so a live scale
    /// change left the retained bar laid out at the old scale. Setting a
    /// changed scale bumps the document revision, forcing a layout recompute
    /// on the next redraw.
    pub fn sync_panel_ui_scale(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        for record in &self.panels {
            runtime
                .apply_output_scale(
                    record.panel,
                    panel_ui_scale(x_px_scale_percent(
                        record.placement.output.shell_scale_percent,
                    )),
                )
                .map(|_| ())
                .map_err(|error| format!("panel ui scale: {error:?}"))?;
        }
        // The loop above re-read the native device scale, so rebuild any placement that
        // was derived from the old one before the move and frame passes read it.
        self.refresh_placements_for_device_scale();
        Ok(())
    }

    /// Rebuilds every placement derived from a native device scale other than the one the
    /// cache holds now. Placements keep their snapshot inputs, so only derived fields change.
    pub(super) fn refresh_placements_for_device_scale(&mut self) {
        let scale = native_device_scale_thousandths();
        for record in &mut self.panels {
            if record.placement.device_scale_thousandths == scale {
                continue;
            }
            let placement = &record.placement;
            let rebuilt = PanelPlacementContext::new(
                placement.output.clone(),
                placement.panel.clone(),
                placement.display_generation,
                placement.panels_revision,
            );
            record.placement = rebuilt;
        }
    }

    /// Applies `output`'s panel UI scale to `surfaces`, then rebuilds stale placements.
    /// `apply_output_scale` is the call that re-reads the native device scale, so a caller
    /// must read `placement` (work area, Start layout) only after this returns.
    pub(super) fn apply_output_scale_refreshing(
        &mut self,
        runtime: &mut SurfaceRuntime,
        output: &flamewm_api::OutputId,
        label: &str,
        surfaces: &[SurfaceHandle],
    ) -> Result<(), String> {
        let scale_percent = x_px_scale_percent(
            self.for_output(output)
                .ok_or_else(|| self.output_unavailable(label, output))?
                .placement
                .output
                .shell_scale_percent,
        );
        for &surface in surfaces {
            runtime
                .apply_output_scale(surface, panel_ui_scale(scale_percent))
                .map_err(ui_error)?;
        }
        self.refresh_placements_for_device_scale();
        Ok(())
    }

    /// The retained placement record can be current while the X11 surface is
    /// stale (for example if a previous `ConfigureWindow` failed). Compare the
    /// actual native rectangles for *every* output, not just snapshot revisions.
    /// `key` is the (display generation, panels revision) under which the
    /// result is cached: a clean result is not re-probed until it changes, and
    /// a drifted result is re-probed every tick until a re-sync repairs it.
    // shortcut: an external move of a panel surface is not observed here; only
    // RandR (display generation) and our own re-sync invalidate the cache.
    // revisit when ConfigureNotify for panel surfaces is routed into the shell.
    #[must_use]
    pub fn panel_native_geometry_drifted(&self, runtime: &SurfaceRuntime, key: (u64, u64)) -> bool {
        native_geometry_drifted(
            &self.native_verified,
            key,
            self.panels.iter().map(|record| {
                // Some native pixel edges cannot be expressed as an integer
                // desktop coordinate at fractional XWayland scale. Compare
                // against the same rounded rectangle the controller sends.
                let rect = panel_native_logical_rect(record.placement.panel.window);
                (
                    record.panel,
                    flamewm_api::Rect::new(
                        flamewm_ui_x11::to_x(rect.x),
                        flamewm_ui_x11::to_x(rect.y),
                        flamewm_ui_x11::to_x(rect.width),
                        flamewm_ui_x11::to_x(rect.height),
                    ),
                )
            }),
            |panel| {
                runtime.surface_device_rect(panel).ok().map(|rect| {
                    flamewm_api::Rect::new(
                        flamewm_ui_x11::to_x(rect.x as i32),
                        flamewm_ui_x11::to_x(rect.y as i32),
                        rect.width as i32,
                        rect.height as i32,
                    )
                })
            },
        )
    }

    /// F10: `move_resize` every panel native surface to its synced snapshot
    /// window rect (the bar plus any floating margin). Returns `true` when at least one
    /// `move_resize` was issued.
    pub fn move_panel_to_synced(&self, runtime: &mut SurfaceRuntime) -> Result<bool, String> {
        let mut moved = false;
        for record in &self.panels {
            // The native controller's scale may differ from the per-output UI
            // scale, especially in a plain X11 multi-monitor session.
            let native = record.placement.panel.window;
            let target = panel_native_logical_rect(native);
            let current = runtime
                .surface_device_rect(record.panel)
                .map_or(target, |rect| {
                    flamewm_api::Rect::new(
                        rect.x as i32,
                        rect.y as i32,
                        rect.width as i32,
                        rect.height as i32,
                    )
                });
            if current.x == target.x
                && current.y == target.y
                && current.width == flamewm_ui_x11::to_x(target.width)
                && current.height == flamewm_ui_x11::to_x(target.height)
            {
                continue;
            }
            let width = checked_size(target.width)?;
            let height = checked_size(target.height)?;
            runtime
                .move_resize(record.panel, target.x, target.y, width, height)
                .map_err(ui_error)?;
            moved = true;
        }
        Ok(moved)
    }

    #[must_use]
    pub fn placement(&self) -> &PanelPlacementContext {
        &self.selected().placement
    }

    #[must_use]
    pub fn panel_edge(&self) -> flamewm_api::PanelEdge {
        self.selected().placement.panel.edge
    }

    /// Resolve a surface-local pointer position (`ActionEvent` x/y from the
    /// panel surface) to root coordinates via the retained panel device
    /// rect. Falls back to the native panel window origin only when no retained
    /// layout exists (pre-map).
    #[must_use]
    pub fn root_pointer(&self, runtime: &SurfaceRuntime, x: f32, y: f32) -> flamewm_api::Point {
        root_pointer_for_panel(runtime, self.selected(), x, y)
    }

    pub fn root_pointer_for_output(
        &self,
        runtime: &SurfaceRuntime,
        output: &flamewm_api::OutputId,
        x: f32,
        y: f32,
    ) -> Option<flamewm_api::Point> {
        let panel = self.for_output(output)?;
        Some(root_pointer_for_panel(runtime, panel, x, y))
    }
}

fn root_pointer_for_panel(
    runtime: &SurfaceRuntime,
    panel: &PanelSurfaceRecord,
    x: f32,
    y: f32,
) -> flamewm_api::Point {
    // The native window can include the floating margin outside the painted bar.
    let window = panel.placement.panel.window;
    let surface_origin = runtime
        .surface_device_rect(panel.panel)
        .ok()
        .map(|rect| flamewm_api::Point::new(rect.x as i32, rect.y as i32));
    let origin = panel_desktop_origin(surface_origin, window, native_device_scale_thousandths());
    root_pointer_from_panel(
        origin,
        x,
        y,
        x_px_scale_percent(panel.placement.output.shell_scale_percent),
        flamewm_ui_x11::device_scale() as f32,
    )
}

/// Desktop-layout origin of a panel. The retained surface origin and the placement window are both
/// native X pixels, so both take the same device-scale conversion. `window` is the fallback when
/// the surface has no device rect.
pub(super) fn panel_desktop_origin(
    surface_origin: Option<flamewm_api::Point>,
    window: flamewm_api::Rect,
    device_scale_thousandths: u32,
) -> flamewm_api::Point {
    let native = surface_origin.unwrap_or(flamewm_api::Point::new(window.x, window.y));
    let logical = panel_logical_rect_at(
        flamewm_api::Rect::new(native.x, native.y, 0, 0),
        device_scale_thousandths,
    );
    flamewm_api::Point::new(logical.x, logical.y)
}

/// Convert UI-local pointer coordinates to desktop-layout coordinates. The
/// surface origin is already in desktop-layout coordinates.
pub(super) fn root_pointer_from_panel(
    origin: flamewm_api::Point,
    x: f32,
    y: f32,
    scale_percent: u16,
    native_scale: f32,
) -> flamewm_api::Point {
    let scale = panel_ui_scale(scale_percent) / native_scale.max(1.0);
    flamewm_api::Point::new(
        origin.x.saturating_add((x * scale).round() as i32),
        origin.y.saturating_add((y * scale).round() as i32),
    )
}

/// `id(connected=…)` pairs for diagnostics, so an output miss shows which outputs were known and
/// whether each was connected.
fn connected_flags<'a>(
    outputs: impl Iterator<Item = &'a flamewm_api::display::OutputSnapshot>,
) -> String {
    outputs
        .map(|output| format!("{}(connected={})", output.id, output.connected))
        .collect::<Vec<_>>()
        .join(", ")
}
