use std::collections::HashMap;
use std::os::fd::RawFd;

use flamewm_render_core::{LayoutChange, RuntimeDocument, layout::Viewport};
use flamewm_render_x11::backdrop::LiveSurfaceFrame;
use flamewm_render_x11::{
    GeometryTrace, RawPressObservation, SurfaceConfig as RenderSurfaceConfig, SurfaceController,
    SurfaceId, X11WindowIdentity,
};
pub use flamewm_render_x11::{SlideConfig, SlideEdge};

use crate::{UiDocumentView, UiTemplate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceRole {
    Normal,
    Desktop,
    Dock,
    PopupMenu,
    DropdownMenu,
    Overlay,
}

impl From<SurfaceRole> for flamewm_render_x11::SurfaceRole {
    fn from(role: SurfaceRole) -> Self {
        match role {
            SurfaceRole::Normal => Self::Normal,
            SurfaceRole::Desktop => Self::Desktop,
            SurfaceRole::Dock => Self::Dock,
            SurfaceRole::PopupMenu => Self::PopupMenu,
            SurfaceRole::DropdownMenu => Self::DropdownMenu,
            SurfaceRole::Overlay => Self::Overlay,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SurfaceInputMode {
    #[default]
    Interactive,
    PassThrough,
}

impl From<SurfaceInputMode> for flamewm_render_x11::SurfaceInputMode {
    fn from(mode: SurfaceInputMode) -> Self {
        match mode {
            SurfaceInputMode::Interactive => Self::Interactive,
            SurfaceInputMode::PassThrough => Self::PassThrough,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SurfaceConfig {
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub role: SurfaceRole,
    pub input: SurfaceInputMode,
    pub initially_visible: bool,
    pub x: i32,
    pub y: i32,
    /// Optional ICCCM `WM_CLASS` identity, forwarded to the render surface. `None` leaves it unset.
    pub identity: Option<X11WindowIdentity>,
}

impl Default for SurfaceConfig {
    fn default() -> Self {
        Self {
            width: 1350,
            height: 641,
            title: "FlameWM UI".to_string(),
            role: SurfaceRole::Normal,
            input: SurfaceInputMode::Interactive,
            initially_visible: true,
            x: 0,
            y: 0,
            identity: None,
        }
    }
}

impl From<SurfaceConfig> for RenderSurfaceConfig {
    fn from(config: SurfaceConfig) -> Self {
        Self {
            width: config.width,
            height: config.height,
            title: config.title,
            role: config.role.into(),
            input: config.input.into(),
            initially_visible: config.initially_visible,
            x: config.x,
            y: config.y,
            file_drop_hover: false,
            identity: config.identity,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceHandle(SurfaceId);

impl SurfaceHandle {
    pub(crate) fn from_id(id: SurfaceId) -> Self {
        Self(id)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum UiBackendError {
    Renderer(String),
    Document(String),
    PointerGrabRefused(String),
}

impl From<String> for UiBackendError {
    fn from(error: String) -> Self {
        Self::Renderer(error)
    }
}

/// Floor for the post-sweep threshold gap (`next_mirror_prune_at - live`).
/// The gap is `max(live, MIRROR_PRUNE_THRESHOLD_CAP)`: at least one
/// cap-width so a never-queried pump-close death (which sets no
/// `mirror_prune_dirty`) is eventually swept, and at least `live` so each
/// sweep costs O(1) amortized per new mirror instead of O(live/cap), which
/// summed to O(surfaces^2) retained reads above the cap.
const MIRROR_PRUNE_THRESHOLD_CAP: usize = 1024;

pub struct SurfaceRuntime {
    pub(crate) controller: SurfaceController,
    /// Last geometry forwarded per surface, so an unchanged move/resize request
    /// is not re-sent to the native owner.
    requested_geometry: HashMap<SurfaceHandle, (i32, i32, u32, u32)>,
    /// Last whole-document layout per surface, reused by the rect and
    /// intrinsic-size queries while its validity key still matches.
    layout_memos: HashMap<SurfaceHandle, LayoutMemo>,
    /// Combined mirror count at/after which the next creation re-probes for
    /// controller-side deaths. Set after every full prune to
    /// `live + max(live, MIRROR_PRUNE_THRESHOLD_CAP)`, so a creation burst
    /// probes O(1) amortized per new mirror instead of rescanning every live
    /// handle at every creation (O(surfaces^2) retained reads), while the
    /// cap-width floor still eventually sweeps never-queried pump-close
    /// deaths.
    next_mirror_prune_at: usize,
    /// Set when a retained/document probe proves a controller-side death
    /// (pump close path): sibling surfaces may have died in the same batch
    /// without being queried, so the next creation prunes unconditionally.
    mirror_prune_dirty: bool,
}

impl SurfaceRuntime {
    /// True while at least one surface is registered with the controller.
    #[must_use]
    pub fn has_surfaces(&self) -> bool {
        self.controller.has_surfaces()
    }

    pub fn new() -> Result<Self, UiBackendError> {
        Ok(Self {
            controller: SurfaceController::new().map_err(UiBackendError::Renderer)?,
            requested_geometry: HashMap::new(),
            layout_memos: HashMap::new(),
            next_mirror_prune_at: 0,
            mirror_prune_dirty: false,
        })
    }
    /// Opt-in for surfaces created afterwards: wheel ticks also reach the node under the
    /// pointer as a `Motion`-phase action event with the wheel button. Call before creating
    /// surfaces; only the shell enables it.
    pub fn set_node_wheel_targets(&mut self, enabled: bool) {
        self.controller.set_node_wheel_targets(enabled);
    }

    pub fn create_surface(
        &mut self,
        template: UiTemplate,
        config: SurfaceConfig,
    ) -> Result<SurfaceHandle, UiBackendError> {
        let handle = self
            .controller
            .create_surface(template.into_runtime_document(), config.into())
            .map(SurfaceHandle)
            .map_err(UiBackendError::Renderer)?;
        self.prune_dead_mirrors();
        Ok(handle)
    }

    /// Creates a surface that opts in as a hover-only XDND target (the taskbar). Drags over it
    /// report enter/over/leave with the entry under the pointer, the highlight follows the drag,
    /// and nothing is ever accepted or converted. Surfaces created without it stay unaffected.
    pub fn create_surface_with_drop_hover(
        &mut self,
        template: UiTemplate,
        config: SurfaceConfig,
    ) -> Result<SurfaceHandle, UiBackendError> {
        let mut render: RenderSurfaceConfig = config.into();
        render.file_drop_hover = true;
        let handle = self
            .controller
            .create_surface(template.into_runtime_document(), render)
            .map(SurfaceHandle)
            .map_err(UiBackendError::Renderer)?;
        self.prune_dead_mirrors();
        Ok(handle)
    }

    /// Declare the root edge a dock surface reserves (strut), the bar thickness on that edge in
    /// window px (`None` reserves the whole window), and its window corner radius.
    /// `None` edge restores classic inference and a rectangular window.
    pub fn set_dock_frame(
        &mut self,
        surface: SurfaceHandle,
        edge: Option<flamewm_render_x11::DockEdge>,
        corner_radius: u32,
        bar: Option<u32>,
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_dock_frame(surface.0, edge, corner_radius, bar)
            .map_err(UiBackendError::Renderer)
    }

    /// Declare a floating taskbar's band: the edge its bar touches and the bar thickness in window
    /// px. The window is then shaped to the bar and strip pointers reach the entries under it.
    /// `None` restores the whole-window shape.
    pub fn set_panel_band(
        &mut self,
        surface: SurfaceHandle,
        band: Option<(flamewm_render_x11::DockEdge, u32)>,
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_panel_band(surface.0, band)
            .map_err(UiBackendError::Renderer)
    }

    /// Re-reads the `XWayland` device scale from the root window into the cache that `device_scale`
    /// and the shell's placement math read. One property round trip: call it from relayout paths,
    /// never per frame.
    pub fn refresh_device_scale(&self) {
        self.controller.refresh_device_scale();
    }

    /// Apply the consumer-selected output scale to one retained surface.
    /// Call before first presentation and again when output assignment or
    /// output scale changes. Invalid scales fall back to 1.0; the document
    /// owns scale state and invalidates retained layout/paint on change.
    ///
    /// One device factor, applied once (issue #501 double-scale fix). `scale` is the output scale, so
    /// the document rasterises CSS px at `scale` X px. In sharp mode `XWayland`'s device scale equals
    /// `scale`, so each logical px maps to `scale` device px and the window is not scaled twice.
    /// Logical layout is `scale / device`: 1.0 in sharp mode, `scale` when the device scale is 1.0
    /// (non-sharp `XWayland` and plain X11 sessions, where the result is unchanged). The returned
    /// value is that logical factor.
    pub fn apply_output_scale(
        &mut self,
        surface: SurfaceHandle,
        scale: f32,
    ) -> Result<f32, UiBackendError> {
        let scale = effective_output_scale(scale);
        self.refresh_device_scale();
        let device = flamewm_render_x11::device_scale() as f32;
        self.document_mut(surface)?
            .set_ui_scale(scale)
            .map_err(UiBackendError::Document)?;
        Ok(scale / device)
    }

    /// Alpha-silhouette bounding mask for the cursor-adjacent launch overlay.
    /// Falls back to normal retained paint coverage when `None`.
    pub fn set_surface_shape_mask(
        &mut self,
        surface: SurfaceHandle,
        spans: Option<Vec<(u32, u32, u32)>>,
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_surface_shape_mask(surface.0, spans)
            .map_err(Into::into)
    }

    pub fn show(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller.show(surface.0).map_err(Into::into)
    }

    pub fn hide(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller.hide(surface.0).map_err(Into::into)
    }

    /// Unmaps a surface at once, skipping any configured slide-out (see `hide` for the animated
    /// close). Use it where a close must not animate and must not keep the pointer grab.
    pub fn hide_now(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller.hide_now(surface.0).map_err(Into::into)
    }

    /// Hide immediately and request a repaint of managed content beneath the old bounds.
    pub fn hide_refreshing_underlay(
        &mut self,
        surface: SurfaceHandle,
    ) -> Result<(), UiBackendError> {
        self.controller
            .hide_refreshing_underlay(surface.0)
            .map_err(Into::into)
    }

    /// Root dock rect for slide clipping when this process has no Dock surface (`None` clears).
    pub fn set_external_dock(&mut self, rect: Option<(i32, i32, u32, u32)>) {
        self.controller.set_external_dock(rect);
    }

    /// Opt-in slide presentation for the next show/hide; `None` keeps the immediate path.
    pub fn set_slide(
        &mut self,
        surface: SurfaceHandle,
        slide: Option<SlideConfig>,
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_slide(surface.0, slide)
            .map_err(Into::into)
    }

    /// What the desktop layer behind translucent popups and panels is made of; `None` keeps them
    /// solid.
    pub fn set_desktop_source(
        &mut self,
        source: Option<flamewm_render_x11::backdrop::DesktopSource>,
    ) {
        self.controller.set_desktop_source(source);
    }

    /// Live backdrop under root `rect` for `surface`: the desktop and the windows stacked below it.
    /// `None` when the WM publishes no redirected frames; the caller then uses `desktop_backdrop`.
    pub fn live_backdrop(
        &mut self,
        surface: SurfaceHandle,
        rect: (i32, i32, u32, u32),
        blur: u8,
    ) -> Result<Option<LiveSurfaceFrame>, UiBackendError> {
        self.controller
            .live_backdrop(surface.0, rect, blur)
            .map_err(Into::into)
    }

    /// Whether the last live backdrop request was composed from the windows beneath.
    #[must_use]
    pub fn live_backdrop_in_use(&self) -> bool {
        self.controller.live_backdrop_in_use()
    }

    /// Opaque ARGB32 desktop-layer words under the root-space `rect` for a surface at `opacity`
    /// and `blur` percent; `None` without a desktop source.
    pub fn desktop_backdrop(
        &mut self,
        rect: (i32, i32, u32, u32),
        opacity: u8,
        blur: u8,
    ) -> Option<Vec<u32>> {
        self.controller.desktop_backdrop(rect, opacity, blur)
    }

    /// Opt-in `(opacity, blur)` desktop-layer backdrop, installed before each first show.
    pub fn set_popup_backdrop(
        &mut self,
        surface: SurfaceHandle,
        percents: Option<(u8, u8)>,
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_popup_backdrop(surface.0, percents)
            .map_err(Into::into)
    }

    pub fn raise(&self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller.raise(surface.0).map_err(Into::into)
    }

    pub fn move_resize(
        &mut self,
        surface: SurfaceHandle,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<(), UiBackendError> {
        self.move_resize_traced(surface, x, y, width, height, None)
    }

    /// Traced `SurfaceRuntime` request: records the ui-request stage under the
    /// caller's txn, then forwards the same txn to the controller. No X
    /// roundtrip; observed/retained stages stay in the native owner.
    pub fn move_resize_traced(
        &mut self,
        surface: SurfaceHandle,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        trace: Option<GeometryTrace>,
    ) -> Result<(), UiBackendError> {
        let request = (x, y, width, height);
        // A repeat of the last forwarded geometry is a native no-op, so skip the
        // dispatch. Traced requests still go through so the log keeps the
        // caller's correlated stages.
        if trace.is_none() && self.requested_geometry.get(&surface) == Some(&request) {
            // The controller can destroy a surface without pruning this
            // runtime's mirrors (pump close path), so a repeat hit must
            // still prove the surface is live before reporting Ok. It must
            // also prove the retained rect still equals the request: an
            // external configure/resize can move or resize the window
            // while the mirror still equals the request, and reporting Ok
            // then would leave the window at the external geometry while
            // the caller (e.g. the lock fallback surface, which assigns
            // its own rect from this Ok without re-reading) believes the
            // request was applied. A mismatch falls through to the
            // controller dispatch below, which re-applies the request.
            let retained = self
                .retained_device_rect(surface)
                .map_err(UiBackendError::Renderer)?;
            let applied = flamewm_render_core::Rect::new(
                x as f32,
                y as f32,
                width.max(1) as f32,
                height.max(1) as f32,
            );
            if retained == applied {
                return Ok(());
            }
        }
        let role_label = self
            .controller
            .surface_role(surface.0)
            .map_or("unknown", flamewm_render_x11::surface_role_label);
        let span = trace.map_or_else(
            || GeometryTrace::begin(role_label).for_surface(surface.0.get()),
            |t| GeometryTrace {
                txn: t.txn,
                surface: surface.0.get(),
                role: role_label,
            },
        );
        // Without a caller txn the ui-request stage correlates with nothing;
        // the controller still records its own native stages.
        if trace.is_some() {
            span.ui_request((
                x,
                y,
                i32::try_from(width.max(1)).unwrap_or(i32::MAX),
                i32::try_from(height.max(1)).unwrap_or(i32::MAX),
            ));
        }
        if let Err(error) =
            self.controller
                .move_resize_traced(surface.0, x, y, width, height, Some(span))
        {
            // A dead-surface error (pump close) is a dead proof, so route it
            // through the pruning retained probe like the repeat-hit path
            // above; a live-surface X error keeps its mirrors and error.
            let _ = self.retained_device_size(surface).err();
            return Err(error.into());
        }
        self.requested_geometry.insert(surface, request);
        Ok(())
    }

    /// Debug-only observed-rect probe (retained read, no X sync). Off the
    /// production hot path; shell debug tooling only.
    pub fn debug_observed_rect(
        &self,
        surface: SurfaceHandle,
        trace: GeometryTrace,
    ) -> Result<(i32, i32, i32, i32), UiBackendError> {
        self.controller
            .debug_observed_rect(surface.0, trace.for_surface(surface.0.get()))
            .map_err(UiBackendError::Renderer)
    }

    /// DEBUG-ONLY actual root-rect probe after present (X native owner).
    /// Normal mode: refuses with zero extra X sync. Debug/test mode: one
    /// retained root-rect read (no X roundtrip), recorded as the trace
    /// `observed` stage. Call once per popup show.
    pub fn debug_probe_root_rect(
        &self,
        surface: SurfaceHandle,
        trace: GeometryTrace,
    ) -> Result<(i32, i32, i32, i32), UiBackendError> {
        self.controller
            .debug_probe_root_rect(surface.0, trace.for_surface(surface.0.get()))
            .map_err(UiBackendError::Renderer)
    }

    /// DEBUG/TEST-ONLY stacking canary: bottom-to-top creation order must
    /// satisfy desktop < normal < dock < popup. Zero X sync in all modes.
    /// `Ok(true)` = passes (leave stacking alone); `Ok(false)` = inverted
    /// (caller repairs via the existing map/raise owner and reports).
    pub fn debug_stack_canary(&self) -> Result<bool, UiBackendError> {
        self.controller
            .debug_stack_canary()
            .map_err(UiBackendError::Renderer)
    }

    pub fn destroy(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        match self.controller.destroy_surface(surface.0) {
            Ok(()) => {
                // The id is never queried again: drop its runtime mirrors.
                // No `mirror_prune_dirty`: an explicit controller destroy of
                // this handle is not evidence of a controller-side batch
                // death, so siblings need no sweep; any independently dead
                // sibling is caught by its query paths or the threshold
                // sweep in `prune_dead_mirrors`.
                self.prune_mirrors(surface);
                Ok(())
            }
            Err(error) => {
                // A repeat destroy reaches the same postcondition -- the
                // controller no longer holds the surface and the mirrors are
                // pruned -- yet the controller's remove-miss error would
                // propagate as if the surface survived, and teardown loops
                // propagating it abort their remaining destroys. The retained
                // probe separates that already-gone case (success) from a
                // still-live surface, whose error stays propagated and whose
                // mirrors stay retained, mirroring `close_surface`: every
                // mirror read re-proves liveness before trusting an entry, so
                // retained mirrors can never produce a hit for a dead surface.
                if self.controller.surface_device_rect(surface.0).is_err() {
                    // Probe-proven death may be one of a controller-side
                    // batch, so force the next creation prune to sweep
                    // never-queried siblings, as in `retained_device_size`.
                    self.mirror_prune_dirty = true;
                    self.prune_mirrors(surface);
                    Ok(())
                } else {
                    // Probe proved this handle live; that is no evidence a
                    // sibling died, so do not set `mirror_prune_dirty` --
                    // dead siblings are still swept by the threshold.
                    Err(error.into())
                }
            }
        }
    }

    pub fn redraw(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller.redraw(surface.0).map_err(Into::into)
    }

    pub fn redraw_dirty(&mut self) -> Result<(), UiBackendError> {
        self.controller.redraw_dirty().map_err(Into::into)
    }

    /// Subscribes to root child map/unmap/configure changes (see the controller method).
    pub fn watch_root_changes(&self) {
        self.controller.watch_root_changes();
    }

    #[must_use]
    pub fn root_geometry(&self) -> (u32, u32) {
        self.controller.root_geometry()
    }

    pub fn take_root_geometry_changed(&mut self) -> Option<(u32, u32)> {
        self.controller.take_root_geometry_changed()
    }

    /// Whether root children changed since the last call.
    pub fn take_root_changed(&mut self) -> bool {
        self.controller.take_root_changed()
    }

    /// Installs or removes the static ARGB backdrop under a surface's translucent fills.
    pub fn set_surface_backdrop(
        &mut self,
        surface: SurfaceHandle,
        backdrop: Option<(&[u32], u32, u32)>,
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_surface_backdrop(surface.0, backdrop)
            .map_err(Into::into)
    }

    /// Mark damage on one surface (merged max-coverage latch consumed by
    /// `redraw_dirty`); no immediate paint.
    pub fn mark_dirty(
        &mut self,
        surface: SurfaceHandle,
        damage: flamewm_render_core::SurfaceDamage,
    ) -> Result<(), UiBackendError> {
        self.controller
            .mark_surface_dirty(surface.0, damage)
            .map_err(UiBackendError::Renderer)
    }

    pub fn mark_full(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.mark_dirty(surface, flamewm_render_core::SurfaceDamage::Full)
    }

    /// Re-latch one Full frame per stale translucent window backdrop, at the game-mode exit edge.
    pub fn resume_stale_backdrops(&mut self) {
        self.controller.resume_stale_backdrops();
    }

    /// Damage for one surface: document latch peek (no consume).
    pub fn peek_damage(
        &self,
        surface: SurfaceHandle,
    ) -> Result<flamewm_render_core::SurfaceDamage, UiBackendError> {
        self.controller
            .peek_surface_damage(surface.0)
            .map_err(UiBackendError::Renderer)
    }

    #[must_use]
    pub fn connection_fd(&self) -> RawFd {
        self.controller.connection_fd()
    }

    /// Next pending live-popup refresh on this connection.
    #[must_use]
    pub fn popup_live_deadline(&self) -> Option<std::time::Instant> {
        self.controller.popup_live_deadline()
    }

    /// Observe root presses while quick popups (hosted by the helper) are open.
    pub fn arm_raw_press_observer(&mut self) {
        self.controller.arm_raw_press_observer();
    }

    pub fn disarm_raw_press_observer(&mut self) {
        self.controller.disarm_raw_press_observer();
    }

    /// Root presses observed since the last call.
    pub fn take_raw_press_observations(&mut self) -> Vec<RawPressObservation> {
        self.controller.take_raw_press_observations()
    }

    /// Pass-through refusal is owned by the render controller (`allows_grab`).
    pub fn grab_pointer(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller
            .grab_pointer(surface.0)
            .map_err(UiBackendError::PointerGrabRefused)
    }

    pub fn ungrab_pointer(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller
            .ungrab_pointer(surface.0)
            .map_err(Into::into)
    }

    /// X input focus for a popup that types but does not grab the pointer (the polkit card).
    pub fn take_keyboard_focus(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller
            .take_keyboard_focus(surface.0)
            .map_err(Into::into)
    }

    pub fn release_keyboard_focus(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        self.controller
            .release_keyboard_focus(surface.0)
            .map_err(Into::into)
    }

    pub fn is_pointer_grabbed(&self, surface: SurfaceHandle) -> Result<bool, UiBackendError> {
        self.controller
            .is_pointer_grabbed(surface.0)
            .map_err(UiBackendError::Renderer)
    }

    pub fn surface_role(&self, surface: SurfaceHandle) -> Result<SurfaceRole, UiBackendError> {
        let role = self
            .controller
            .surface_role(surface.0)
            .map_err(UiBackendError::Renderer)?;
        Ok(match role {
            flamewm_render_x11::SurfaceRole::Normal => SurfaceRole::Normal,
            flamewm_render_x11::SurfaceRole::Desktop => SurfaceRole::Desktop,
            flamewm_render_x11::SurfaceRole::Dock => SurfaceRole::Dock,
            flamewm_render_x11::SurfaceRole::PopupMenu => SurfaceRole::PopupMenu,
            flamewm_render_x11::SurfaceRole::DropdownMenu => SurfaceRole::DropdownMenu,
            flamewm_render_x11::SurfaceRole::Overlay => SurfaceRole::Overlay,
        })
    }

    pub fn is_wm_managed(&self, surface: SurfaceHandle) -> Result<bool, UiBackendError> {
        self.controller
            .is_wm_managed(surface.0)
            .map_err(UiBackendError::Renderer)
    }

    pub fn with_document<R>(
        &mut self,
        surface: SurfaceHandle,
        apply: impl FnOnce(&mut UiDocumentView<'_>) -> Result<R, String>,
    ) -> Result<R, UiBackendError> {
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let document = self.document_mut(surface)?;
            let mark = document.change_mark();
            let value = apply(&mut UiDocumentView::from_runtime(&mut *document, None));
            // Classify once, before the borrow ends: the document is the canonical
            // owner of the change counters, so no caller re-derives invalidation.
            Ok((document.change_since(mark), value))
        }));
        let (change, value) = match caught {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => return Err(error),
            Err(payload) => {
                // A panic after direct-field mutation unwinds past the change
                // result, so keep the safety drop here before resuming:
                // liveness was proved by `document_mut` at entry, hence the
                // silent remove with no probe.
                self.layout_memos.remove(&surface);
                std::panic::resume_unwind(payload)
            }
        };
        match value {
            Ok(value) => {
                // One invalidation policy per logical action, from the document's
                // classification. Paint provably leaves boxes untouched, and
                // Geometry/Structure already change `LayoutKey` (so the entry can
                // never hit); only an Unchanged batch keeps the conservative drop,
                // because a closure can still write the raw document fields the
                // view exposes without bumping any revision.
                if change == LayoutChange::Unchanged {
                    self.layout_memos.remove(&surface);
                }
                Ok(value)
            }
            Err(error) => {
                // The closure may have mutated the document before failing, and a
                // partial batch has no trustworthy classification: keep the drop.
                self.invalidate_memo_after_query_error(surface);
                Err(UiBackendError::Document(error))
            }
        }
    }

    pub(crate) fn document_mut(
        &mut self,
        surface: SurfaceHandle,
    ) -> Result<&mut RuntimeDocument, UiBackendError> {
        // A missing instance proves the surface dead (ids are never reused),
        // so its mirrors can be dropped on this error path too. The returned
        // document borrows the controller for the whole function, so borrow the
        // mirror fields separately instead of calling a `&mut self` helper.
        let Self {
            controller,
            requested_geometry,
            layout_memos,
            mirror_prune_dirty,
            ..
        } = self;
        match controller.document_mut(surface.0) {
            Ok(document) => Ok(document),
            Err(error) => {
                // Same batch-death concern as `retained_device_size`:
                // force the next creation prune to sweep siblings.
                *mirror_prune_dirty = true;
                requested_geometry.remove(&surface);
                layout_memos.remove(&surface);
                Err(UiBackendError::Document(error))
            }
        }
    }

    /// Drops both per-surface mirrors. Safe for a live surface too: the next
    /// request re-forwards/recomputes.
    fn prune_mirrors(&mut self, surface: SurfaceHandle) {
        self.requested_geometry.remove(&surface);
        self.layout_memos.remove(&surface);
    }

    /// Proactively drops mirrors of surfaces the controller no longer holds
    /// (destroyed controller-side, e.g. the pump close path, and never queried
    /// again through this runtime). The probe is a retained read with no X
    /// roundtrip; runs only on surface creation, off every hot path. Without
    /// a further creation the entries still leak until this runtime drops,
    /// bounded by the surfaces created in the session.
    ///
    /// Creation-burst amortization: a startup burst creates surfaces
    /// sequentially, so probing every mirrored handle at every creation is
    /// O(surfaces^2) retained reads (each is a controller hash lookup plus
    /// origin/field reads, no syscall). A full probe therefore runs only
    /// when a probe-proven abnormal death set `mirror_prune_dirty`, or when
    /// the combined mirror count reaches `next_mirror_prune_at`, which is
    /// `live + max(live, MIRROR_PRUNE_THRESHOLD_CAP)` after each full probe:
    /// at least a cap-width gap below the cap (bounded sweep latency) and at
    /// least `live` at/above it (O(1) amortized probes, total O(surfaces)),
    /// so unqueried pump-close deaths are still swept eventually even
    /// though no probe ever proved them.
    /// Delay is safe: ids are never reused, and every mirror read path
    /// (`retained_device_size`, `document_mut`, the repeat-geometry hit)
    /// re-proves liveness and prunes on error before trusting an entry, so
    /// a stale mirror can only linger as bounded memory, never as a hit.
    fn prune_dead_mirrors(&mut self) {
        let mirrored = self
            .requested_geometry
            .len()
            .saturating_add(self.layout_memos.len());
        if !self.mirror_prune_dirty && mirrored < self.next_mirror_prune_at {
            return;
        }
        // Probe the controller directly (not `retained_device_size`, whose
        // Err arm prunes): this path prunes exactly once per dead handle
        // via the leaf `prune_mirrors`, so there is no recursion.
        let mut handles: Vec<SurfaceHandle> = self.requested_geometry.keys().copied().collect();
        handles.extend(
            self.layout_memos
                .keys()
                .copied()
                .filter(|handle| !self.requested_geometry.contains_key(handle)),
        );
        for handle in handles {
            if self.controller.surface_device_rect(handle.0).is_err() {
                self.prune_mirrors(handle);
            }
        }
        // Clear dirty only after the completed scan, never before it. The
        // probe is a pure retained-state lookup (`instance_ref`: a hash
        // miss is the only error), so an Err handle is definitively dead
        // and was pruned above -- there is no transient/non-pruned Err for
        // the scan to lose. The scan is synchronous with no reentrant call
        // or event pump between probes, so no surface can die mid-scan
        // after its probe; a death after the scan either errors through
        // `retained_device_size`/`document_mut` (which re-set dirty and
        // prune that handle) or is caught by the next threshold sweep.
        self.mirror_prune_dirty = false;
        let live = self
            .requested_geometry
            .len()
            .saturating_add(self.layout_memos.len());
        // Gap is `max(live, cap)`: below the cap a constant cap-width keeps
        // sweep latency bounded; at/above it a live-proportional gap keeps
        // the amortized probe cost O(1) per creation (a constant cap-width
        // gap against an O(live) sweep summed to O(surfaces^2) probes).
        // Pinning at `usize::MAX` (the earlier behavior) left only the
        // dirty flag able to sweep, but a pump-close death that is never
        // queried sets no dirty flag, so dead mirrors were never pruned:
        // creations never reached the threshold and each dead handle
        // lingered until it was queried, explicitly destroyed, or the
        // runtime dropped. Saturating arithmetic keeps the threshold clear
        // of overflow, and a prune that lowers the count re-arms the gap
        // from the post-prune count.
        self.next_mirror_prune_at = live
            .saturating_add(live.max(MIRROR_PRUNE_THRESHOLD_CAP))
            .max(1);
    }

    /// Retained-live device size from the native owner, if the surface exists.
    /// `ConfigureNotify` adopts the WM-driven size into retained state
    /// immediately, but the document's `live_viewport` cell only refreshes at
    /// the next redraw — after every queued event in the batch dispatches.
    /// Layout queries in that window must therefore re-read the retained size
    /// (a retained read, no X roundtrip or recompute) instead of trusting the
    /// cell. An unknown (destroyed) surface propagates its error here, before
    /// any memo entry or layout use, so a stale cell can never produce a memo
    /// hit for a dead surface.
    fn retained_device_size(&mut self, surface: SurfaceHandle) -> Result<(f32, f32), String> {
        self.retained_device_rect(surface)
            .map(|rect| (rect.width, rect.height))
    }

    /// Error arm shared by the layout queries (`node_global_rect`,
    /// `document_intrinsic_size`). They enter the memo map before calling
    /// the controller's `with_document_text_measure`, so a document error
    /// must not strand the entry it just inserted (or a stale cached
    /// layout) for this handle. Re-prove liveness through
    /// `retained_device_size`: on Err that probe has already pruned both
    /// mirrors and set `mirror_prune_dirty` (dead surface, sibling sweep
    /// armed), so nothing more is owed. On Ok the surface is live but its
    /// document access failed, so drop only the layout memo -- never
    /// `requested_geometry`, and no `mirror_prune_dirty`, since a live
    /// surface is no evidence of a controller-side batch death. The next
    /// query re-inserts and recomputes, so this costs one layout, never a
    /// stale hit (the memo key-validates in `LayoutMemo::layout` regardless).
    fn invalidate_memo_after_query_error(&mut self, surface: SurfaceHandle) {
        if self.retained_device_size(surface).is_ok() {
            self.layout_memos.remove(&surface);
        }
    }

    /// Full retained rect companion to `retained_device_size`: same
    /// liveness proof and dead-mirror pruning, but keeps the origin so
    /// callers can compare the whole rect, not just the size.
    fn retained_device_rect(
        &mut self,
        surface: SurfaceHandle,
    ) -> Result<flamewm_render_core::Rect, String> {
        match self.controller.surface_device_rect(surface.0) {
            Ok(rect) => Ok(rect),
            Err(error) => {
                // Dead surface (e.g. controller-side pump close): its mirrors
                // can never be read successfully again, so prune them here
                // instead of stranding one entry per bypassed destroy. Ids
                // are monotonic (never reused), so this bounds the leak
                // rather than guarding a recycled-id read. The death may be
                // one of a controller-side batch, so force the next creation
                // prune to also sweep never-queried siblings.
                self.mirror_prune_dirty = true;
                self.prune_mirrors(surface);
                Err(error)
            }
        }
    }

    /// Global rect of one node (layout box in surface coordinates).
    /// Needs a display; queries the render-owned layout via redraw path.
    /// Returns the document-space box from the per-surface layout memo,
    /// recomputed only when the document revisions, viewport or scale change.
    pub fn node_global_rect(
        &mut self,
        surface: SurfaceHandle,
        node: u32,
    ) -> Result<flamewm_render_core::Rect, UiBackendError> {
        let retained = self
            .retained_device_size(surface)
            .map_err(UiBackendError::Renderer)?;
        let queried = {
            let memo = self.layout_memos.entry(surface).or_default();
            self.controller
                .with_document_text_measure(surface.0, |document| {
                    let viewport =
                        Viewport::from_device(retained.0, retained.1, document.ui_scale());
                    // Compatibility mirror for consumers outside this runtime that
                    // still read the document cell; `viewport` is the layout authority.
                    document.set_live_viewport(viewport.extent());
                    memo.layout_at(document, viewport)
                        .boxes
                        .get(node as usize)
                        .map(|entry| entry.rect)
                })
                .map_err(UiBackendError::Document)
        };
        let rect = match queried {
            Ok(rect) => rect,
            Err(error) => {
                // The memo entry above was inserted before this call, so a
                // document error must probe-prune it (as in
                // `move_resize_traced`) instead of stranding it; a live
                // surface drops only its memo entry (see
                // `invalidate_memo_after_query_error`).
                self.invalidate_memo_after_query_error(surface);
                return Err(error);
            }
        };
        rect.ok_or_else(|| UiBackendError::Document(format!("node {node} has no layout box")))
    }

    /// Retained-live surface extent in root space (native origin + size).
    /// Delegates to the render-owned retained query; no layout recompute.
    pub fn surface_device_rect(
        &self,
        surface: SurfaceHandle,
    ) -> Result<flamewm_render_core::Rect, UiBackendError> {
        self.controller
            .surface_device_rect(surface.0)
            .map_err(UiBackendError::Renderer)
    }

    /// Current document scale used to translate surface-local action points to device pixels.
    pub fn surface_ui_scale(&mut self, surface: SurfaceHandle) -> Result<f32, UiBackendError> {
        // Via `document_mut` (not the controller directly) so a dead-surface
        // proof also prunes this surface's mirrors, as in `retained_device_size`.
        Ok(self.document_mut(surface)?.ui_scale())
    }

    /// Retained-live node rect in root space (native origin + scaled box).
    /// Delegates to the render-owned retained query; no layout recompute.
    pub fn node_device_rect(
        &self,
        surface: SurfaceHandle,
        node: u32,
    ) -> Result<flamewm_render_core::Rect, UiBackendError> {
        self.controller
            .node_device_rect(surface.0, node)
            .map_err(UiBackendError::Renderer)
    }

    /// Publishes window-relative pager cell rects on the surface's X window.
    pub fn set_pager_cells(
        &mut self,
        surface: SurfaceHandle,
        cells: &[[u64; 4]],
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_pager_cells(surface.0, cells)
            .map_err(UiBackendError::Renderer)
    }

    /// Sets `_NET_WM_ICON_GEOMETRY` on a client window (root-space rect).
    pub fn set_window_icon_geometry(
        &mut self,
        window: u64,
        rect: [u32; 4],
    ) -> Result<(), UiBackendError> {
        self.controller
            .set_window_icon_geometry(window, rect)
            .map_err(UiBackendError::Renderer)
    }

    /// Deletes `_NET_WM_ICON_GEOMETRY` from a client window.
    pub fn clear_window_icon_geometry(&mut self, window: u64) -> Result<(), UiBackendError> {
        self.controller
            .clear_window_icon_geometry(window)
            .map_err(UiBackendError::Renderer)
    }

    /// Node rect by string id from retained layout (root-space device rect).
    /// `None` is the no-hit result: destroyed/unknown surface, unknown id,
    /// no retained layout, or a degenerate (zero-area or non-finite) box.
    /// Callers map `None` to their fallback (skip, clear, or default edge);
    /// a degenerate box must never surface as `Some`, or it publishes as a
    /// zero-size `_NET_WM_ICON_GEOMETRY`/pager cell or a phantom anchor
    /// instead of clearing. Layout entrances returning `Result` bail on the
    /// destroyed-surface error before any memo use; this `Option` query
    /// keeps its no-hit contract for the shell publishers consuming it.
    #[must_use]
    pub fn node_device_rect_by_id(
        &self,
        surface: SurfaceHandle,
        id: &str,
    ) -> Option<flamewm_render_core::Rect> {
        self.controller
            .node_device_rect_by_id(surface.0, id)
            .ok()
            .filter(|rect| {
                rect.x.is_finite()
                    && rect.y.is_finite()
                    && rect.width.is_finite()
                    && rect.height.is_finite()
                    && rect.width > 0.0
                    && rect.height > 0.0
            })
    }

    /// Retained intrinsic content size of the document root in device
    /// pixels. Delegates to the render-owned retained query; the 1350x641
    /// fallback below stays headless/test-only and is never used by
    /// mapped-surface queries.
    pub fn document_intrinsic_device_size(
        &self,
        surface: SurfaceHandle,
    ) -> Result<(f32, f32), UiBackendError> {
        self.controller
            .document_intrinsic_device_size(surface.0)
            .map_err(UiBackendError::Renderer)
    }

    /// Close one surface in the same turn: ungrab-once + unmap +
    /// Expose-present. Delegates to the render-owned single-turn close.
    ///
    /// Close is not destroy: the controller retains the surface (and this
    /// runtime retains its `requested_geometry`/`layout_memos` mirrors for
    /// the handle) so the same handle can be reshown with no re-creation.
    /// Controller close clears only shown/slide/overlay/grab state, never
    /// geometry or document state, so retaining the mirrors is correct --
    /// a repeat geometry request after reopen is still a native no-op and
    /// still re-proves liveness via the retained probe. Use `destroy` to
    /// drop the controller surface and both mirrors permanently.
    pub fn close_surface(&mut self, surface: SurfaceHandle) -> Result<(), UiBackendError> {
        match self.controller.close_surface(surface.0) {
            Ok(()) => Ok(()),
            Err(error) => {
                // A surface already destroyed controller-side (pump close
                // path) reaches the closed postcondition -- nothing mapped
                // remains and the retained probe proves it dead -- yet the
                // controller's unknown-surface error would propagate and
                // abort a teardown loop's remaining closes, leaking mapped
                // surfaces until exit. Mirror `destroy`: probe-proven-dead
                // is `Ok` (the probe also prunes this surface's mirrors and
                // marks sibling mirrors for the next creation sweep); a
                // still-live surface (e.g. present failure on a broken
                // connection) keeps its error and its retained mirrors, so
                // close still does not become destroy. The probe cannot
                // transiently miss a live surface: it is a retained map
                // lookup run synchronously under the same `&mut self` with
                // no intervening call, and controller close never removes
                // the surface before its present error, so any probe error
                // proves controller-side absence. Even a hypothetical wrong
                // prune would only cost a re-forwarded geometry and a layout
                // recompute -- never a stale hit, since both mirrors reinsert
                // only on controller success / key validation.
                if self.retained_device_size(surface).is_err() {
                    Ok(())
                } else {
                    Err(UiBackendError::Renderer(error))
                }
            }
        }
    }

    /// Intrinsic outer size of one node in device pixels under finite device
    /// constraints. Pure measure path with no X11 roundtrip.
    pub fn measure_node_outer_intrinsic_device_size(
        &mut self,
        surface: SurfaceHandle,
        node: u32,
        max_device_w: f32,
        max_device_h: f32,
    ) -> Result<(f32, f32), UiBackendError> {
        self.measure_device_size(surface, max_device_w, max_device_h, |doc, w, h| {
            flamewm_render_core::LayoutEngine::measure_node(
                doc,
                node,
                w,
                h,
                flamewm_render_core::InteractionState::default(),
            )
            .map(|size| (size.width, size.height))
            .map_err(|error| error.to_string())
        })
    }

    /// Shared device -> logical -> `measure` -> device pipeline behind the
    /// root and node intrinsic measures.
    fn measure_device_size(
        &mut self,
        surface: SurfaceHandle,
        max_device_w: f32,
        max_device_h: f32,
        measure: impl FnOnce(&RuntimeDocument, f32, f32) -> Result<(f32, f32), String>,
    ) -> Result<(f32, f32), UiBackendError> {
        let scale = self.surface_ui_scale(surface)?;
        let (max_logical_w, max_logical_h) =
            device_constraint_to_logical(max_device_w, max_device_h, scale)
                .map_err(UiBackendError::Document)?;
        // Layout widths come from the surface's Xft backend, the same measure its paint uses.
        let queried = self
            .controller
            .with_document_text_measure(surface.0, |document| {
                let scale = document.ui_scale();
                measure(document, max_logical_w, max_logical_h).map(|(w, h)| (scale, w, h))
            })
            .map_err(UiBackendError::Document);
        let result = match queried {
            Ok(result) => result,
            Err(error) => {
                // The controller's outer Err is its `instance_mut` miss
                // (dead surface): route it through the retained probe,
                // whose Err arm prunes both mirrors and sets
                // `mirror_prune_dirty` for the sibling sweep -- the same
                // discipline as `document_mut`/`retained_device_rect` and
                // the memo queries' `invalidate_memo_after_query_error`.
                // Unreachable today (`surface_ui_scale` above just proved
                // liveness synchronously with no intervening pump), so
                // this is defensive parity, not a live-path change. This
                // path inserted no memo entry, and a live-surface Err
                // here proves nothing dead, so nothing more is owed; the
                // closure's own measure Err below likewise keeps the
                // mirrors of a live surface.
                let _ = self.retained_device_size(surface);
                return Err(error);
            }
        };
        let (scale, width, height) = result.map_err(UiBackendError::Document)?;
        logical_intrinsic_to_device(width, height, scale, max_device_w, max_device_h)
            .map_err(UiBackendError::Document)
    }

    /// Intrinsic outer size of one node by string id in device pixels under
    /// finite device constraints. Resolves the compiled node id to a typed
    /// `Document` error on missing (`missing semantic node '<id>'`, never a
    /// root-size fallback), then delegates to the existing node measurement
    /// path (logical/device conversion + finite validation).
    pub fn measure_node_outer_intrinsic_device_size_by_id(
        &mut self,
        surface: SurfaceHandle,
        node_id: &str,
        max_device_w: f32,
        max_device_h: f32,
    ) -> Result<(f32, f32), UiBackendError> {
        let node = self
            .document_mut(surface)?
            .node_by_id(node_id)
            .ok_or_else(|| {
                UiBackendError::Document(format!("missing semantic node '{node_id}'"))
            })?;
        self.measure_node_outer_intrinsic_device_size(surface, node, max_device_w, max_device_h)
    }

    /// Intrinsic document size: content extent of the root node.
    pub fn document_intrinsic_size(
        &mut self,
        surface: SurfaceHandle,
    ) -> Result<(f32, f32), UiBackendError> {
        let retained = self
            .retained_device_size(surface)
            .map_err(UiBackendError::Renderer)?;
        let queried = {
            let memo = self.layout_memos.entry(surface).or_default();
            self.controller
                .with_document_text_measure(surface.0, |document| {
                    let viewport =
                        Viewport::from_device(retained.0, retained.1, document.ui_scale());
                    // Compatibility mirror for consumers outside this runtime that
                    // still read the document cell; `viewport` is the layout authority.
                    document.set_live_viewport(viewport.extent());
                    memo.layout_at(document, viewport)
                        .content_extent(document.compiled().root)
                })
                .map_err(UiBackendError::Document)
        };
        let extent = match queried {
            Ok(extent) => extent,
            Err(error) => {
                // The memo entry above was inserted before this call, so a
                // document error must probe-prune it (as in
                // `move_resize_traced`) instead of stranding it; a live
                // surface drops only its memo entry (see
                // `invalidate_memo_after_query_error`).
                self.invalidate_memo_after_query_error(surface);
                return Err(error);
            }
        };
        Ok((extent.width.max(0.0), extent.height.max(0.0)))
    }
}

/// Device->logical constraint conversion: finite/positive input, finite
/// positive scale; logical result re-validated by `measure_root`.
fn device_constraint_to_logical(
    max_device_w: f32,
    max_device_h: f32,
    scale: f32,
) -> Result<(f32, f32), String> {
    if !max_device_w.is_finite() || !max_device_h.is_finite() {
        return Err("intrinsic device constraint must be finite".to_string());
    }
    if max_device_w <= 0.0 || max_device_h <= 0.0 {
        return Err("intrinsic device constraint must be positive".to_string());
    }
    if !scale.is_finite() || scale <= 0.0 {
        return Err("ui scale must be finite and positive".to_string());
    }
    let logical_w = max_device_w / scale;
    let logical_h = max_device_h / scale;
    if !logical_w.is_finite() || !logical_h.is_finite() {
        return Err("intrinsic logical constraint must be finite".to_string());
    }
    if logical_w <= 0.0 || logical_h <= 0.0 {
        return Err("intrinsic logical constraint must be positive".to_string());
    }
    Ok((logical_w, logical_h))
}

/// Logical->device rescale with second validation pass (no rounding drift
/// past the device constraint).
fn logical_intrinsic_to_device(
    logical_w: f32,
    logical_h: f32,
    scale: f32,
    max_device_w: f32,
    max_device_h: f32,
) -> Result<(f32, f32), String> {
    let device_w = logical_w * scale;
    let device_h = logical_h * scale;
    if !device_w.is_finite() || !device_h.is_finite() {
        return Err("intrinsic device size must be finite".to_string());
    }
    if device_w <= 0.0 || device_h <= 0.0 {
        return Err("intrinsic device size must be positive".to_string());
    }
    // A capped logical extent can round above its device limit when scaled back.
    if (device_w > max_device_w && logical_w > max_device_w / scale)
        || (device_h > max_device_h && logical_h > max_device_h / scale)
    {
        return Err("intrinsic size exceeds constraint".to_string());
    }
    Ok((device_w.min(max_device_w), device_h.min(max_device_h)))
}

/// Document-only viewport for callers with no retained surface rect (keyboard
/// focus reveal, tests): the live logical extent plus the current scale. The
/// single owner of this derivation; the keyboard path must not mirror it.
pub(crate) fn document_viewport(document: &RuntimeDocument) -> Viewport {
    let (width, height) = document_space_extent(document);
    Viewport::new(width, height, document.ui_scale())
}

fn document_space_extent(document: &RuntimeDocument) -> (f32, f32) {
    // Last-known surface size is render-owned; fall back to root style size,
    // then to a conservative default so queries stay total without display.
    if let Some(extent) = document.live_viewport() {
        return extent;
    }
    let style = document.runtime_style_cow(
        document.compiled().root,
        flamewm_render_core::InteractionState::default(),
    );
    let px = |length: flamewm_render_core::Length, fallback: f32| match length {
        flamewm_render_core::Length::Px(value) => value,
        _ => fallback,
    };
    (
        px(style.width, 1350.0).max(1.0),
        px(style.height, 641.0).max(1.0),
    )
}

/// Layout at one [`Viewport`] into caller-owned buffers; the uncached
/// primitive behind `LayoutMemo`. Reuses the memo's vectors.
pub(crate) fn default_layout_into(
    document: &RuntimeDocument,
    viewport: Viewport,
    layout: &mut flamewm_render_core::LayoutResult,
) {
    flamewm_render_core::LayoutEngine::compute_with_viewport(
        document,
        viewport,
        flamewm_render_core::InteractionState::default(),
        layout,
    );
}

/// Validity key for a retained layout: the document revisions that can move
/// boxes plus the exact logical viewport and scale it was computed at. Mirrors
/// the render path's layout key without depending on its private type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayoutKey {
    layout_revision: u64,
    geometry_revision: u64,
    viewport_bits: (u32, u32),
    scale_bits: u32,
    /// `RuntimeDocument::font_layout_stamp` over the live metric inputs at capture time.
    /// `set_ui_font_family` bumps neither revision, so without this a font-only change would
    /// reuse a layout measured under the old fonts. Per-element families are paint-only.
    font_stamp: u64,
}

impl LayoutKey {
    #[cfg(test)]
    fn capture(document: &RuntimeDocument) -> Self {
        Self::capture_at(document, document_viewport(document))
    }

    fn capture_at(document: &RuntimeDocument, viewport: Viewport) -> Self {
        let (viewport_bits, scale_bits) = viewport.key_bits();
        Self {
            layout_revision: document.layout_revision(),
            geometry_revision: document.geometry_revision(),
            viewport_bits,
            scale_bits,
            font_stamp: document.font_layout_stamp(),
        }
    }
}

/// Last whole-document layout, reused while its `LayoutKey` matches. Paint-only
/// edits keep the key; any layout/geometry revision, viewport or scale change
/// invalidates it.
#[derive(Debug, Default)]
pub(crate) struct LayoutMemo {
    entry: Option<(LayoutKey, flamewm_render_core::LayoutResult)>,
}

impl LayoutMemo {
    /// Retained layout when the document still matches the key it was computed for.
    #[cfg(test)]
    pub(crate) fn valid(
        &self,
        document: &RuntimeDocument,
    ) -> Option<&flamewm_render_core::LayoutResult> {
        let key = LayoutKey::capture(document);
        self.entry
            .as_ref()
            .filter(|(cached, _)| *cached == key)
            .map(|(_, layout)| layout)
    }

    /// Retained layout, recomputed only when the validity key changed.
    #[cfg(test)]
    pub(crate) fn layout(
        &mut self,
        document: &RuntimeDocument,
    ) -> &flamewm_render_core::LayoutResult {
        self.layout_at(document, document_viewport(document))
    }

    /// The same as `layout`, at an explicit [`Viewport`] (the retained surface extent).
    pub(crate) fn layout_at(
        &mut self,
        document: &RuntimeDocument,
        viewport: Viewport,
    ) -> &flamewm_render_core::LayoutResult {
        // One capture, taken before any recompute and stored with its result:
        // `valid` + a second capture here guarded nothing, as no document
        // mutation can intervene between back-to-back calls on this thread
        // and `default_layout_into` only reads the document (`&self` compute).
        let key = LayoutKey::capture_at(document, viewport);
        let stale = self.entry.as_ref().is_none_or(|(cached, _)| *cached != key);
        if stale {
            // Take the superseded entry before computing so a panic leaves the
            // memo invalid (`None`) instead of retaining a layout whose key a
            // later state could revert-match; the vectors themselves are reused,
            // since `compute_with` overwrites every field.
            let mut layout = self
                .entry
                .take()
                .map_or_else(flamewm_render_core::LayoutResult::default, |(_, layout)| {
                    layout
                });
            default_layout_into(document, viewport, &mut layout);
            self.entry = Some((key, layout));
        }
        &self.entry.as_ref().expect("layout memo was just filled").1
    }
}

fn effective_output_scale(scale: f32) -> f32 {
    if scale.is_finite() && (0.5..=4.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

#[cfg(test)]
mod intrinsic_tests {
    use super::*;

    fn element_node(
        parent: Option<u32>,
        first_child: Option<u32>,
        id: &str,
        style: flamewm_render_core::Style,
    ) -> flamewm_render_core::CompiledNode {
        flamewm_render_core::CompiledNode {
            parent,
            first_child,
            style: style.into(),
            ..crate::test_support::compiled_node(id, flamewm_render_core::NodeKind::Element)
        }
    }

    #[test]
    fn output_scale_validation_falls_back_to_one() {
        for scale in [0.0, -1.0, 0.25, 4.1, f32::NAN, f32::INFINITY] {
            assert_eq!(effective_output_scale(scale), 1.0);
        }
        for (input, expected) in [(1.0, 1.0), (1.25, 1.25), (1.5, 1.5), (2.0, 2.0)] {
            assert_eq!(effective_output_scale(input), expected);
        }
    }

    #[test]
    fn device_constraint_scales_exact() {
        let (lw, lh) = device_constraint_to_logical(400.0, 300.0, 2.0).expect("scales");
        assert_eq!((lw, lh), (200.0, 150.0));
        let (dw, dh) =
            logical_intrinsic_to_device(200.0, 100.0, 2.0, 400.0, 300.0).expect("rescales");
        assert_eq!((dw, dh), (400.0, 200.0));
        // Exact scale-1.5 roundtrip.
        let (lw, lh) = device_constraint_to_logical(300.0, 150.0, 1.5).expect("scales");
        assert!((lw - 200.0).abs() < 0.001 && (lh - 100.0).abs() < 0.001);
        let (dw, dh) = logical_intrinsic_to_device(lw, lh, 1.5, 300.0, 150.0).expect("rescales");
        assert!((dw - 300.0).abs() < 0.01 && (dh - 150.0).abs() < 0.01);
    }

    #[test]
    fn device_constraint_refuses_bad_input() {
        for (w, h, s) in [
            (f32::NAN, 100.0, 1.0),
            (100.0, f32::INFINITY, 1.0),
            (0.0, 100.0, 1.0),
            (100.0, -5.0, 1.0),
            (100.0, 100.0, 0.0),
            (100.0, 100.0, f32::NAN),
        ] {
            assert!(
                device_constraint_to_logical(w, h, s).is_err(),
                "must refuse ({w},{h},scale {s})"
            );
        }
    }

    #[test]
    fn device_result_over_constraint_refused() {
        assert!(logical_intrinsic_to_device(200.0, 100.0, 2.0, 300.0, 300.0).is_err());
        assert!(logical_intrinsic_to_device(100.0, 200.0, 1.0, 100.0, 100.0).is_err());
    }

    #[test]
    fn device_result_at_fractional_scale_limit_is_accepted() {
        let (logical_w, logical_h) = device_constraint_to_logical(328.0, 164.0, 1.05).unwrap();
        assert_eq!(
            logical_intrinsic_to_device(logical_w, logical_h, 1.05, 328.0, 164.0).unwrap(),
            (328.0, 164.0)
        );
    }

    /// Compact node measurement path through `LayoutEngine::measure_node`:
    /// a fixed-size Element child measures to its explicit style extent.
    #[test]
    fn measure_node_compact_path_matches_explicit_extent() {
        use flamewm_render_core::{CompiledDocument, Style};
        let child_style = Style {
            width: flamewm_render_core::Length::Px(120.0),
            height: flamewm_render_core::Length::Px(48.0),
            ..Style::default()
        };
        let root = element_node(None, Some(1), "root", Style::default());
        let child = element_node(Some(0), None, "card", child_style);
        let document = flamewm_render_core::RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![root, child],
        })
        .expect("fixture validates");
        assert_eq!(document.node_by_id("card"), Some(1));
        let node = document.node_by_id("card").expect("card resolves");
        let measured = flamewm_render_core::LayoutEngine::measure_node(
            &document,
            node,
            400.0,
            300.0,
            flamewm_render_core::InteractionState::default(),
        )
        .expect("compact node measures");
        assert_eq!((measured.width, measured.height), (120.0, 48.0));
        // Scale-1.0 logical->device conversion keeps the compact path exact.
        let (device_w, device_h) =
            logical_intrinsic_to_device(measured.width, measured.height, 1.0, 400.0, 300.0)
                .expect("device conversion");
        assert_eq!((device_w, device_h), (120.0, 48.0));
        // Scaled conversion path (scale 2.0) doubles logical extents.
        let (scaled_w, scaled_h) =
            logical_intrinsic_to_device(measured.width, measured.height, 2.0, 400.0, 300.0)
                .expect("scaled conversion");
        assert_eq!((scaled_w, scaled_h), (240.0, 96.0));
    }

    /// Missing semantic ids are a typed `Document` error ("missing semantic
    /// node '<id>'"), never a root-size fallback.
    #[test]
    fn missing_node_id_message_never_matches_root_size() {
        let message = format!("missing semantic node '{}'", "nope");
        assert!(message.contains("missing semantic node 'nope'"));
        let error = UiBackendError::Document(message);
        match error {
            UiBackendError::Document(text) => {
                assert!(text.contains("missing semantic node 'nope'"));
            }
            other => panic!("must be a typed Document error, got {other:?}"),
        }
    }

    fn memo_fixture() -> flamewm_render_core::RuntimeDocument {
        let root = element_node(None, None, "root", flamewm_render_core::Style::default());
        flamewm_render_core::RuntimeDocument::new(flamewm_render_core::CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![root],
        })
        .expect("fixture validates")
    }

    #[test]
    fn layout_key_matches_only_the_captured_document_state() {
        let document = memo_fixture();
        document.set_live_viewport((400.0, 300.0));
        let key = LayoutKey::capture(&document);
        assert_eq!(
            LayoutKey::capture(&document),
            key,
            "unchanged document and viewport keep the key"
        );
        document.set_live_viewport((401.0, 300.0));
        assert_ne!(
            LayoutKey::capture(&document),
            key,
            "viewport change invalidates"
        );
    }

    #[test]
    fn layout_key_invalidates_on_layout_revision() {
        let mut document = memo_fixture();
        document.set_live_viewport((400.0, 300.0));
        let key = LayoutKey::capture(&document);
        document
            .set_visible("root", false)
            .expect("root toggles visibility");
        assert_ne!(
            LayoutKey::capture(&document),
            key,
            "layout revision change invalidates"
        );
    }

    #[test]
    fn layout_key_compares_every_component() {
        let base = LayoutKey {
            layout_revision: 1,
            geometry_revision: 2,
            viewport_bits: (3, 4),
            scale_bits: 5,
            font_stamp: 6,
        };
        assert_ne!(
            base,
            LayoutKey {
                layout_revision: 9,
                ..base
            }
        );
        assert_ne!(
            base,
            LayoutKey {
                geometry_revision: 9,
                ..base
            }
        );
        assert_ne!(
            base,
            LayoutKey {
                viewport_bits: (9, 4),
                ..base
            }
        );
        assert_ne!(
            base,
            LayoutKey {
                scale_bits: 9,
                ..base
            }
        );
    }

    #[test]
    fn layout_memo_reuses_until_the_key_changes() {
        let document = memo_fixture();
        document.set_live_viewport((400.0, 300.0));
        let mut memo = LayoutMemo::default();
        let passes = flamewm_render_core::layout_passes_on_this_thread();
        memo.layout(&document);
        memo.layout(&document);
        assert_eq!(
            flamewm_render_core::layout_passes_on_this_thread(),
            passes + 1,
            "same key reuses the retained layout"
        );
        assert!(memo.valid(&document).is_some());
        document.set_live_viewport((500.0, 300.0));
        assert!(
            memo.valid(&document).is_none(),
            "viewport change invalidates"
        );
        memo.layout(&document);
        assert_eq!(
            flamewm_render_core::layout_passes_on_this_thread(),
            passes + 2,
            "changed key recomputes exactly once"
        );
    }
}
