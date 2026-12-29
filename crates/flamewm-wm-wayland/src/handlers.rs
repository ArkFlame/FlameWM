//! Smithay protocol handlers and delegate registrations for `State`.

use crate::clipboard::write_off_loop;
use flamewm_wm_wayland::protocols::toplevel::ToplevelFacts;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::buffer_has_alpha;
use smithay::backend::renderer::utils::{
    import_surface, on_commit_buffer_handler, with_renderer_surface_state,
};
use smithay::delegate_compositor;
use smithay::delegate_data_device;
use smithay::delegate_dmabuf;
use smithay::delegate_layer_shell;
use smithay::delegate_output;
use smithay::delegate_pointer_constraints;
use smithay::delegate_relative_pointer;
use smithay::delegate_seat;
use smithay::delegate_session_lock;
use smithay::delegate_shm;
use smithay::delegate_viewporter;
use smithay::delegate_xdg_decoration;
use smithay::delegate_xdg_shell;
use smithay::desktop::{
    LayerSurface as DesktopLayer, PopupKind, PopupManager, WindowSurfaceType,
    find_popup_root_surface, layer_map_for_output,
};
use smithay::input::pointer::{CursorImageStatus, PointerHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::{
    wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
    wp_tearing_control_v1::{self, WpTearingControlV1},
};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::protocol::{
    wl_buffer::WlBuffer,
    wl_data_source::WlDataSource,
    wl_output::{Transform as WlTransform, WlOutput},
    wl_seat::WlSeat,
    wl_surface::WlSurface,
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::input_method::{
    InputMethodHandler, InputMethodSeat, PopupSurface as InputPopupSurface,
};
use smithay::wayland::security_context::{
    SecurityContext, SecurityContextHandler, SecurityContextListenerSource, SecurityContextState,
};
use smithay::wayland::text_input::{TextInputManagerState, TextInputSeat};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::session_lock::session_lock_held;
use crate::state::ClientState;
use flamewm_wm_wayland::protocols::security_context::{
    ClientKind, SECURITY_CONTEXT_MANAGER_INTERFACE, SandboxInfo,
};
use flamewm_wm_wayland::protocols::tearing::{TearingCachedState, TearingHint, hint_from_wire};

/// `zwlr-output-power-management-unstable-v1`: clients turn outputs off and on.
///
/// The manager global is created only once some output has a working power mechanism
/// (`State::init_output_power_global`, called from the DRM output scan). A `set_mode` request
/// changes the registry target and queues the commit; the backend reports the outcome through
/// `Objects::announce` or `Objects::fail`.
pub(crate) mod wlr_output_power {
    use crate::state::State;
    use flamewm_wm_wayland::output_power::{OffReason, PowerMode};
    use smithay::output::Output;
    use smithay::reexports::wayland_server::backend::GlobalId;
    use smithay::reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
    };
    use wayland_protocols_wlr::output_power_management::v1::server::{
        zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
        zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
    };

    /// Protocol version advertised.
    const VERSION: u32 = 1;

    /// Live power objects with the output each one was bound to, plus the global's id.
    #[derive(Default)]
    pub struct Objects {
        global: Option<GlobalId>,
        live: Vec<(String, ZwlrOutputPowerV1)>,
    }

    impl Objects {
        /// Reports a committed mode to every live object bound to `output`.
        pub fn announce(&mut self, output: &str, mode: PowerMode) {
            self.live.retain(|(_, obj)| obj.is_alive());
            for (name, obj) in &self.live {
                if name.as_str() == output {
                    obj.mode(wire_mode(mode));
                }
            }
        }

        /// Reports a failed commit to every live object bound to `output`.
        pub fn fail(&mut self, output: &str) {
            self.live.retain(|(_, obj)| obj.is_alive());
            for (name, obj) in &self.live {
                if name.as_str() == output {
                    obj.failed();
                }
            }
        }

        /// Output unplugged: tells every object bound to it that it failed and forgets them, so a
        /// stale object cannot drive a different monitor that reuses the connector name. A later
        /// `set_mode` on it finds no output and answers `failed`.
        pub fn forget(&mut self, output: &str) {
            self.live.retain(|(name, obj)| {
                if name.as_str() != output {
                    return obj.is_alive();
                }
                if obj.is_alive() {
                    obj.failed();
                }
                false
            });
        }

        fn name_of(&self, resource: &ZwlrOutputPowerV1) -> Option<String> {
            self.live
                .iter()
                .find(|(_, obj)| obj.id() == resource.id())
                .map(|(name, _)| name.clone())
        }
    }

    fn wire_mode(mode: PowerMode) -> zwlr_output_power_v1::Mode {
        match mode {
            PowerMode::On => zwlr_output_power_v1::Mode::On,
            PowerMode::Off => zwlr_output_power_v1::Mode::Off,
        }
    }

    impl State {
        /// Advertises the manager global once some output can really change power. Idempotent.
        pub fn init_output_power_global(&mut self) {
            if self.output_power_objects.global.is_some() || !self.output_power.advertise_protocol()
            {
                return;
            }
            let id = self
                .display
                .create_global::<State, ZwlrOutputPowerManagerV1, ()>(VERSION, ());
            self.output_power_objects.global = Some(id);
        }
    }

    impl GlobalDispatch<ZwlrOutputPowerManagerV1, ()> for State {
        // Hidden from sandboxed clients (security-context, docs/fusion/hunks/security-context.md section 4).
        // Added by the input/compat owner; the rest of this file is untouched.
        fn can_view(client: Client, _global_data: &()) -> bool {
            flamewm_wm_wayland::protocols::security_context::may_see_global(
                &crate::compat::client_kind(&client),
                "zwlr_output_power_manager_v1",
            )
        }

        fn bind(
            _state: &mut Self,
            _handle: &DisplayHandle,
            _client: &Client,
            resource: New<ZwlrOutputPowerManagerV1>,
            _global_data: &(),
            data_init: &mut DataInit<'_, Self>,
        ) {
            data_init.init(resource, ());
        }
    }

    impl Dispatch<ZwlrOutputPowerManagerV1, ()> for State {
        fn request(
            state: &mut Self,
            _client: &Client,
            _resource: &ZwlrOutputPowerManagerV1,
            request: zwlr_output_power_manager_v1::Request,
            _data: &(),
            _handle: &DisplayHandle,
            data_init: &mut DataInit<'_, Self>,
        ) {
            if let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request {
                let obj = data_init.init(id, ());
                let name = Output::from_resource(&output).map(|o| o.name());
                let mode = name
                    .as_deref()
                    .and_then(|n| state.output_power.applied_mode(n));
                match (name, mode) {
                    (Some(name), Some(mode)) => {
                        obj.mode(wire_mode(mode));
                        // Objects are only pruned on a mode change, so drop the destroyed ones here too:
                        // a client that creates and destroys power objects must not grow the list.
                        state
                            .output_power_objects
                            .live
                            .retain(|(_, live)| live.is_alive());
                        state.output_power_objects.live.push((name, obj));
                    }
                    _ => obj.failed(),
                }
            }
        }
    }

    impl Dispatch<ZwlrOutputPowerV1, ()> for State {
        fn request(
            state: &mut Self,
            _client: &Client,
            resource: &ZwlrOutputPowerV1,
            request: zwlr_output_power_v1::Request,
            _data: &(),
            _handle: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
            if let zwlr_output_power_v1::Request::SetMode { mode } = request {
                set_mode(state, resource, mode);
            }
        }
    }

    fn set_mode(
        state: &mut State,
        resource: &ZwlrOutputPowerV1,
        mode: WEnum<zwlr_output_power_v1::Mode>,
    ) {
        let target = match mode {
            WEnum::Value(zwlr_output_power_v1::Mode::On) => PowerMode::On,
            WEnum::Value(zwlr_output_power_v1::Mode::Off) => PowerMode::Off,
            _ => {
                resource.failed();
                return;
            }
        };
        let Some(name) = state.output_power_objects.name_of(resource) else {
            resource.failed();
            return;
        };
        match state.output_power.request(&name, target, OffReason::Client) {
            Ok(Some(apply)) => {
                state.output_power.enqueue([apply]);
                state.request_redraw();
            }
            // Nothing to commit. If the output already is in the target mode, report it now;
            // otherwise a commit is in flight and its outcome is reported when it lands.
            Ok(None) => {
                if state.output_power.applied_mode(&name) == Some(target) {
                    resource.mode(wire_mode(target));
                }
            }
            Err(_) => resource.failed(),
        }
    }
}
use smithay::utils::Serial;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorHandler, CompositorState, Damage, RectangleKind, RegionAttributes,
    SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction, get_children,
    get_parent, get_role, with_states, with_surface_tree_upward,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::{
    PointerConstraintsHandler, PointerConstraintsState, with_pointer_constraint,
};
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::set_primary_focus;
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, LAYER_SURFACE_ROLE, Layer, LayerSurface as WlrLayerSurface,
    LayerSurfaceConfigure, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ShellClient, ToplevelSurface, XDG_POPUP_ROLE, XDG_TOPLEVEL_ROLE,
    XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::viewporter::ViewportCachedState;
use std::os::fd::OwnedFd;

use crate::model::{Mode, ResizeEdge};
use crate::state::{
    CommitDamage, Grab, Invalidation, InvalidationKind, InvalidationReason, InvalidationTarget,
    State, note_commit_damage,
};

/// Bound on popups tracked under one root surface. Smithay's `PopupManager::find_popup`
/// scans every tracked popup tree on each popup commit, so an unbounded tree lets one client
/// turn a creation burst into O(N) work per commit. 64 matches the renderer's popup-tile budget.
const MAX_POPUPS_PER_SURFACE: usize = 64;

/// Gate popups at the point they enter Smithay's tracked set, before any configure is sent.
fn popup_budget_allows(live_popups: usize) -> bool {
    live_popups < MAX_POPUPS_PER_SURFACE
}

/// Maps the xdg-shell edge onto the compositor's edge flags.
///
/// `ResizeEdge::None` means the client named no edge, which is not a resize, so no grab starts.
/// Each named edge covers the two flags that move it; corners set one of each axis.
fn model_edges(
    edges: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
) -> Option<ResizeEdge> {
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge as E;
    let (left, right, top, bottom) = match edges {
        E::None => return None,
        E::Top => (false, false, true, false),
        E::Bottom => (false, false, false, true),
        E::Left => (true, false, false, false),
        E::Right => (false, true, false, false),
        E::TopLeft => (true, false, true, false),
        E::TopRight => (false, true, true, false),
        E::BottomLeft => (true, false, false, true),
        E::BottomRight => (false, true, false, true),
        // The protocol enum is non-exhaustive: an edge this build does not know cannot be
        // resized meaningfully, so it behaves like `None` rather than guessing a direction.
        _ => return None,
    };
    Some(ResizeEdge {
        left,
        right,
        top,
        bottom,
    })
}

/// Parent window id recorded on a child toplevel when the client calls `xdg_toplevel.set_parent`.
/// Kept on the surface so the parent's destruction can close its transients deterministically.
/// A `Cell`, so a later `set_parent` (including `set_parent(null)`) replaces the recorded parent.
struct TransientParent(std::cell::Cell<Option<crate::model::WindowId>>);

/// Window id named as this surface's xdg parent, if `set_parent` was used at map time.
pub(crate) fn transient_parent_of(surface: &WlSurface) -> Option<crate::model::WindowId> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<TransientParent>()
            .and_then(|parent| parent.0.get())
    })
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(
        &self,
        client: &'a Client,
    ) -> &'a smithay::wayland::compositor::CompositorClientState {
        State::client_compositor_state(client)
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        // The commit gate's pre-commit hook must be on the surface before its first commit.
        #[cfg(feature = "drm")]
        crate::drm::sync::register_surface(surface);
        #[cfg(not(feature = "drm"))]
        let _ = surface;
    }

    fn commit(&mut self, surface: &WlSurface) {
        // Read before `on_commit_buffer_handler`, which takes the buffer and damage out of the state.
        let mut work = commit_changes_pixels(surface);
        // A buffer that flips between alpha and opaque changes the opaque region smithay derives for
        // this surface, and the cached occluders carry it. That is protocol-state work, so the commit
        // takes the full build instead of the pixel-only game fast path.
        work.state |= buffer_format_changed(surface);
        // One role lookup serves the popup and layer branches below. The geometry reads are only
        // needed by the nested eager re-import and by layer re-layout, so the tty backend's
        // ordinary toplevel/cursor commits skip both surface-state reads.
        let role = get_role(surface);
        let tracks_geometry = self.backend.is_some() || role == Some(LAYER_SURFACE_ROLE);
        let before = if tracks_geometry {
            buffer_geometry(surface)
        } else {
            None
        };
        // A surface that gains or loses its buffer maps or unmaps (toplevels, layers, popups, subsurfaces).
        // Its pointer target changes without any motion, so the revision pair is bumped for the refocus.
        let had_buffer =
            with_renderer_surface_state(surface, |state| state.buffer_size().is_some())
                .unwrap_or(false);
        // A drag icon moves by the buffer offset of each of its commits. Read it before
        // `on_commit_buffer_handler` runs; the offset is cleared by the next commit's state merge.
        if self
            .dnd_icon
            .as_ref()
            .is_some_and(|icon| icon.surface == *surface)
        {
            let delta = with_states(surface, |states| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                attrs.current().buffer_delta
            });
            crate::dnd_icon::commit(&mut self.dnd_icon, surface, delta);
        }
        on_commit_buffer_handler::<Self>(surface);
        if !self.holds.is_empty() {
            self.release_geometry_hold(surface);
        }
        let has_buffer =
            with_renderer_surface_state(surface, |state| state.buffer_size().is_some())
                .unwrap_or(false);
        if had_buffer != has_buffer {
            self.focus_revision.surfaces = self.focus_revision.surfaces.wrapping_add(1);
        }
        // Publish the current DMA-BUF feedback once per surface commit, never from
        // `dmabuf_imported` (that hook is per buffer-params and would churn the memfd).
        // The accessor is a no-op before `dmabuf::init` or after a failed refresh.
        // Skipped per commit when this surface already holds the snapshot for its output.
        // The snapshot is the slot of the output the surface sits on (primary when unmapped).
        let shown_on = self.output_name_ref(surface);
        crate::dmabuf::publish_surface_feedback(surface, Some(shown_on));
        // The preferred buffer scale is the scale of the output the surface is on, rounded up. It must
        // not echo the client's own buffer scale: that advertised 1 at 125% and told clients that do not
        // bind wp_fractional_scale to keep rendering at density 1, which the compositor then upscaled.
        // The preferred buffer transform follows the debounced scanout hint. Smithay ignores surfaces
        // below version 6 and caches identical state.
        let preferred_scale = crate::presentation_scale::buffer_scale(self.surface_scale(surface));
        with_states(surface, |states| {
            smithay::wayland::compositor::send_surface_state(
                surface,
                states,
                preferred_scale,
                crate::dmabuf::preferred_transform(),
            );
        });
        // One read for both the resize reimport and the layer re-layout below.
        let after = if tracks_geometry {
            buffer_geometry(surface)
        } else {
            None
        };
        // A repaint of a window the open switcher lists refreshes its preview (throttled there).
        // The switcher is closed almost always, so its check comes before the surface-to-window
        // lookup: that scan is O(toplevels + X11 windows) and commits are the hottest client path.
        if work.visible()
            && let Some(control) = self.control.as_ref()
            && control.switcher_open()
            && let Some(id) = self.window_for_surface(surface)
            && control.note_switcher_commit(id)
        {
            self.request_redraw();
        }
        let resized = reimports_on_resize(before, after);
        if resized {
            self.import_resized_buffer(surface);
        }
        // The client's declared minimum size can change on any toplevel commit (`set_min_size` is cached
        // state). The model needs it so a snapped tile never shrinks below what the client can draw.
        if role == Some(XDG_TOPLEVEL_ROLE) {
            self.sync_client_min(surface);
        }
        // Popup bookkeeping only applies to a surface that has the popup role. Both lookups scan
        // every known popup tree, and the common commit (toplevel, cursor, subsurface) is never a
        // popup, so the role gate keeps that path free of the scans.
        if role == Some(XDG_POPUP_ROLE) {
            self.popups.commit(surface);

            if let Some(PopupKind::Xdg(xdg)) = self.popups.find_popup(surface)
                && !xdg.is_initial_configure_sent()
            {
                let _ = xdg.send_configure();
            }
        }

        // Layer surfaces: re-arrange exclusive zones and send the first configure once. The TOPLEVEL
        // lookup matches only a layer's own `wl_surface`, which always carries the layer role, so every
        // other commit (toplevel, cursor, subsurface) skips the output and layer-map lookups.
        let layer = if role == Some(LAYER_SURFACE_ROLE) {
            let out = self.output_handle_of(surface);
            let map = layer_map_for_output(&out);
            map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()
        } else {
            None
        };
        if let Some(layer) = layer {
            // `arrange` walks every layer surface's tree and popups, so a panel that commits
            // animation frames would pay the whole layout on each commit. The layout depends only
            // on the layer's protocol state (anchor, size, margins, exclusive zone) and on a buffer
            // geometry change, never on damage alone, so a buffer-only commit skips it. An exclusive
            // zone, anchor or margin change arrives with no buffer change and no pending configure,
            // so it is caught by comparing the committed inputs instead.
            let inputs_moved = layer_arrange_inputs_moved(surface, &layer);
            if resized || inputs_moved || layer.layer_surface().has_pending_changes() {
                // The reflow below reads the work area, which arranges once when dirty.
                self.mark_layer_layout_dirty();
                self.reflow_if_work_area_changed();
            }
            if !State::layer_initial_configure_sent(surface) {
                layer.layer_surface().send_configure();
            }
            // The keyboard request is protocol state applied by this commit. Only a configured
            // layer can take the keyboard, so this runs after the initial configure above.
            self.sync_layer_keyboard(surface);
        }
        // A client can change the active constraint's region and commit with no pointer motion.
        // Re-apply capture on a changed region so the pointer is re-clamped now, not on the next motion.
        self.recheck_constraint_region(surface);
        // An ack that arrived before this pixel commit settles its geometry transaction now, not on the
        // next paint. Only the awaited window's own surface counts; settle never flushes, so no re-entry.
        if self.geometry_awaits_surface(surface) {
            self.settle_geometry_transaction(std::time::Instant::now());
        }
        // A commit that carries no new buffer, no damage and no frame request changes nothing on
        // screen. Repainting for it is the idle wake storm this gate removes. Everything else is
        // classified before invalidation: content-only commits rebuild the scene but leave the
        // shell mirror (and the control service that publishes it) untouched; only structural
        // invalidations elsewhere ask for a full repaint.
        let is_cursor = self.is_client_cursor_surface(surface);
        let is_hidden = !is_cursor && self.surface_is_hidden(surface);
        let (kind, reason) = classify_commit(work, is_cursor, is_hidden, resized);
        // A tty frame-only commit changes no pixels: it owes its frame callback and nothing else. That
        // debt is answered by the tty paint pass as `CallbackOnly`, so no render or flip is spent on it.
        if tty_frame_callback_only(reason, self.backend.is_some()) {
            self.note_frame_callback_owed();
        } else if commit_needs_invalidation(kind, reason, self.backend.is_some()) {
            // A frame-only commit ends in a cursor-scope request that the host-drawn nested path
            // may skip, and only a paint sends frame callbacks. Owe that paint explicitly.
            if reason == InvalidationReason::FrameCallback && self.backend.is_some() {
                self.note_frame_only_commit();
            }
            let bounds = |geo: Option<(i32, i32, i32)>| geo.map(|(w, h, _)| (0, 0, w, h));
            // Only a plain content commit of a window's own root surface may keep the cached scene: the
            // game fast path rebuilds that window's client elements alone. Anything else passes no window.
            let pixel_window = (kind == InvalidationKind::SurfaceLocalPixels
                && reason == InvalidationReason::BufferOrDamage
                && work.content
                && !work.children
                && !work.state
                && !resized
                && !is_hidden
                && !is_cursor)
                // Cached lookup: this runs on every game-surface pixel commit, and the root check
                // below rejects any stale id, so a cache miss only falls back to the full build.
                .then(|| self.window_for_surface_cached(surface))
                .flatten()
                .filter(|&id| {
                    self.window_wl_surface(id)
                        .is_some_and(|root| root.id() == surface.id())
                });
            // Only a pixel-window commit can be scoped by its damage; any other commit makes the next
            // paint's fast-path check fall back to the whole rect (it refuses on a non-pixel scene anyway).
            note_commit_damage(if pixel_window.is_some() {
                work.damage
            } else {
                CommitDamage::Unknown
            });
            // The window-space rect this commit changed, when its damage names one. The scoped paint
            // repaints that rect plus the halo instead of the whole window.
            let changed = pixel_window
                .and_then(|id| self.commit_damage_window_rect(id, surface, work.damage));
            self.invalidate_commit(
                pixel_window,
                changed,
                Invalidation {
                    kind,
                    target: InvalidationTarget::Surface(surface.id()),
                    reason,
                    old_bounds: bounds(before),
                    new_bounds: bounds(after),
                    // Assigned by `State::invalidate` so duplicates cannot reuse a revision.
                    revision: 0,
                },
            );
        }
    }
}

impl State {
    /// Passes the window's declared minimum size to the model. Repaints only when the stored limit
    /// changed, so a commit that leaves the minimum alone costs one cached lookup and a compare.
    fn sync_client_min(&mut self, surface: &WlSurface) {
        let Some(id) = self.window_for_surface_cached(surface) else {
            return;
        };
        self.sync_client_min_for(id);
    }

    /// Passes the window's current declared minimum (xdg or ICCCM) to the model and repaints when it
    /// changed. Shared by the toplevel commit path and the `XWayland` `WM_NORMAL_HINTS` path.
    pub(crate) fn sync_client_min_for(&mut self, id: crate::model::WindowId) {
        let (min, _) = self.client_size_limits(id);
        if self.model.set_client_min(id, min) {
            self.request_redraw();
        }
    }

    /// Imports a just-resized buffer now, while the renderer is at hand. Nested sessions only:
    /// the DRM path has no renderer in the commit handler and keeps the render-time import.
    fn import_resized_buffer(&mut self, surface: &WlSurface) {
        let Some(backend) = self.backend.as_mut() else {
            return;
        };
        let renderer = backend.renderer();
        if let Err(error) = with_states(surface, |states| import_surface(renderer, states)) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: eager import of resized buffer failed: {error}"
            );
        }
    }

    /// Whether the surface paints nothing on screen: a window the model does not show (minimised or on
    /// another workspace), or a panel or dock that the scene walk drops beneath an opaque fullscreen
    /// cover. Commits from such a surface change no on-screen pixels, so they owe no repaint. The cover
    /// rules mirror `scene::walk_scene_on`: overlay layers and menus stay shown, and cursor and lock
    /// surfaces never reach this (the caller excludes them).
    fn surface_is_hidden(&self, surface: &WlSurface) -> bool {
        if let Some(id) = self.window_for_surface_cached(surface) {
            return self.model.is_hidden(id);
        }
        if get_role(surface) == Some(LAYER_SURFACE_ROLE) {
            let out = self.output_handle_of(surface);
            let layer = {
                let map = layer_map_for_output(&out);
                map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                    .map(smithay::desktop::LayerSurface::layer)
            };
            return match layer {
                // A Top layer yields only to the active cover; Bottom and Background are skipped by the walk
                // under any cover. Both are the predicates the scene walk and the callback throttle use.
                Some(Layer::Top) => crate::scene::walk_active_cover_on(self, &out).is_some(),
                Some(Layer::Bottom | Layer::Background) => {
                    crate::scene::walk_cover_on(self, &out).is_some()
                }
                _ => false,
            };
        }
        // Unmanaged X11 entry: the scene walks every unmanaged entry on each output, so a dock is hidden only
        // when every output has the active cover, and a below-window when every output has any cover.
        self.unmanaged
            .iter()
            .find(|entry| entry.surface.wl_surface().as_ref() == Some(surface))
            .is_some_and(|entry| {
                (entry.kind == crate::xwayland::Kind::Dock
                    && crate::scene::docks_covered_on_every_output(self))
                    || (entry.below && crate::scene::covered_on_every_output(self))
            })
    }
}

/// Logical buffer size and scale of a surface, or `None` before its first buffer.
fn buffer_geometry(surface: &WlSurface) -> Option<(i32, i32, i32)> {
    with_renderer_surface_state(surface, |state| {
        let size = state.buffer_size()?;
        Some((size.w, size.h, state.buffer_scale()))
    })
    .flatten()
}

/// True when a commit changed an existing buffer's geometry. Smithay's damage bag keeps damage
/// from commits since the last import, clipped to each commit's own buffer; a resize between
/// imports would leave wider damage that the old texture cannot take (`GL_INVALID_VALUE` in
/// glTexSubImage2D). Importing at the resize commit drops that stale damage.
pub(crate) fn reimports_on_resize(
    before: Option<(i32, i32, i32)>,
    after: Option<(i32, i32, i32)>,
) -> bool {
    matches!((before, after), (Some(b), Some(a)) if b != a)
}

/// The committed inputs `LayerMap::arrange` reads from one layer. The arrange runs only on a buffer
/// resize or a pending configure, so a commit that changes only these would keep the old work area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayerArrangeInputs {
    size: (i32, i32),
    anchor: Anchor,
    exclusive_zone: ExclusiveZone,
    margin: (i32, i32, i32, i32),
}

impl LayerArrangeInputs {
    fn of(layer: &DesktopLayer) -> Self {
        let state = layer.cached_state();
        let margin = state.margin;
        Self {
            size: (state.size.w, state.size.h),
            anchor: state.anchor,
            exclusive_zone: state.exclusive_zone,
            margin: (margin.top, margin.right, margin.bottom, margin.left),
        }
    }

    /// Records `self` as the inputs the last arrange saw; true when they differ from that record.
    fn replace_last(self, last: &mut Option<Self>) -> bool {
        let moved = *last != Some(self);
        *last = Some(self);
        moved
    }
}

/// Whether a layer's committed arrange inputs moved since its previous commit. The record lives in
/// the layer's own surface data, so every commit refreshes it.
fn layer_arrange_inputs_moved(surface: &WlSurface, layer: &DesktopLayer) -> bool {
    let now = LayerArrangeInputs::of(layer);
    with_states(surface, |states| {
        states
            .data_map
            .insert_if_missing_threadsafe(|| std::sync::Mutex::new(None::<LayerArrangeInputs>));
        let Some(slot) = states
            .data_map
            .get::<std::sync::Mutex<Option<LayerArrangeInputs>>>()
        else {
            return true;
        };
        let mut last = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        now.replace_last(&mut last)
    })
}

/// A region fingerprint: `None` (whole surface) must stay distinct from an empty region,
/// because an empty input region blocks every pointer hit while `None` allows every hit.
/// One region rectangle as `(kind, x, y, width, height)`.
type RegionRects = Vec<(u8, i32, i32, i32, i32)>;

fn region_facts(region: Option<&RegionAttributes>) -> Option<RegionRects> {
    region.map(|region| {
        region
            .rects
            .iter()
            .map(|(kind, rect)| {
                let kind = match kind {
                    RectangleKind::Add => 0,
                    RectangleKind::Subtract => 1,
                };
                (kind, rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
            })
            .collect()
    })
}

fn transform_id(transform: WlTransform) -> u8 {
    match transform {
        WlTransform::Normal => 0,
        WlTransform::_90 => 1,
        WlTransform::_180 => 2,
        WlTransform::_270 => 3,
        WlTransform::Flipped => 4,
        WlTransform::Flipped90 => 5,
        WlTransform::Flipped180 => 6,
        WlTransform::Flipped270 => 7,
        // Non-exhaustive protocol enum: an unknown value is still a distinct state.
        _ => 255,
    }
}

/// The parts of committed surface state that change rendering or hit testing without an
/// obvious buffer or damage entry. Smithay keeps these in `SurfaceAttributes::current` after
/// the commit is applied, so a change is found by comparing with the last observed value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SurfaceFacts {
    transform: u8,
    scale: i32,
    opaque: Option<RegionRects>,
    input: Option<RegionRects>,
    /// Buffer offset of this commit. Smithay takes it out of the pending state on every commit, so
    /// it is `None` after any commit that carries no `attach` offset. `None` and `(0, 0)` are the
    /// same offset, so they must compare equal: otherwise an attach-every-frame client (Chromium,
    /// Helium) flips this on each alternate commit and reads as protocol-state work.
    delta: (i32, i32),
    /// Subsurface location, applied by an ancestor's commit for synchronized children.
    location: Option<(i32, i32)>,
}

/// Last committed facts for one surface. `None` means first sight: seed the snapshot without
/// inventing work, so scanning a tree for the first time cannot trigger a spurious repaint.
#[derive(Clone, Debug, Default)]
struct SurfaceSeen {
    facts: SurfaceFacts,
    /// `None` when this surface was only visited as an ancestor of another commit: its direct
    /// children were not read, so they must not be compared as a change on its next commit.
    children: Option<Vec<ObjectId>>,
}

/// A surface first seen as an ancestor has no recorded child list; that is not a change.
fn children_changed<T: PartialEq>(previous: Option<&Vec<T>>, next: &[T]) -> bool {
    previous.is_some_and(|previous| previous.as_slice() != next)
}

thread_local! {
    /// Scratch child list for one commit: swapped with the recorded list so both buffers stay
    /// warm instead of allocating a Vec and cloning ids on every commit.
    static CHILDREN_SCRATCH: std::cell::RefCell<Vec<ObjectId>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Compare tree order with the last commit, then exchange buffers: `scratch` leaves holding
/// the old list to be cleared and refilled next time.
fn exchange_children<T: PartialEq>(scratch: &mut Vec<T>, recorded: &mut Option<Vec<T>>) -> bool {
    let changed = children_changed(recorded.as_ref(), scratch.as_slice());
    std::mem::swap(recorded.get_or_insert_with(Vec::new), scratch);
    changed
}

/// Compares the last committed facts with this commit's, as `(subsurface moved, state changed)`.
/// A move of one subsurface in its parent is tree work (subsurface sync). A change of the whole
/// surface's own facts (region, transform, scale, buffer offset) is protocol state work. A
/// location-only change never counts as state.
fn facts_change(previous: &SurfaceFacts, now: &SurfaceFacts) -> (bool, bool) {
    if previous == now {
        return (false, false);
    }
    let moved = previous.location != now.location;
    let without_location = SurfaceFacts {
        location: previous.location,
        ..now.clone()
    };
    (moved, without_location != *previous)
}

fn surface_facts(states: &SurfaceData) -> SurfaceFacts {
    let mut attrs = states.cached_state.get::<SurfaceAttributes>();
    let attrs = attrs.current();
    let mut subsurface = states.cached_state.get::<SubsurfaceCachedState>();
    let location = subsurface.current().location;
    SurfaceFacts {
        transform: transform_id(attrs.buffer_transform),
        scale: attrs.buffer_scale,
        opaque: region_facts(attrs.opaque_region.as_ref()),
        input: region_facts(attrs.input_region.as_ref()),
        delta: attrs
            .buffer_delta
            .map_or((0, 0), |delta| (delta.x, delta.y)),
        location: Some((location.x, location.y)),
    }
}

/// What a commit (or a subsurface in its tree) actually carries. Read before
/// `on_commit_buffer_handler`, which drains the buffer and damage from the committed state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CommitPixels {
    /// A new or removed buffer, or surface damage, is present. A new buffer with empty damage
    /// is still content: Firefox/Chromium/Steam reuse damage-empty commits for full reuploads.
    content: bool,
    /// A client frame callback waits on this commit.
    frame: bool,
    /// An applied subsurface location, order or tree change.
    children: bool,
    /// Opaque/input region, transform, scale or buffer offset changed with no damage.
    state: bool,
    /// The root surface's own damage, in surface-local pixels (subsurface damage is excluded).
    damage: CommitDamage,
}

/// One damage entry as surface-local pixels. A buffer-space rect maps to the surface only with unit
/// buffer scale, normal transform and no viewport; otherwise it is `Unknown`, which is conservative.
fn damage_as_surface(damage: &Damage, unscaled: bool) -> CommitDamage {
    let (x, y, w, h) = match damage {
        Damage::Surface(rect) => (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h),
        Damage::Buffer(rect) if unscaled => (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h),
        Damage::Buffer(_) => return CommitDamage::Unknown,
    };
    if w <= 0 || h <= 0 {
        return CommitDamage::Unknown;
    }
    CommitDamage::Rect((x, y, w, h))
}

impl CommitPixels {
    fn visible(self) -> bool {
        self.content || self.frame || self.children || self.state
    }
}

fn commit_changes_pixels(surface: &WlSurface) -> CommitPixels {
    // A `Cell` lets the visit and the early-stop closures observe the same flags.
    let found = std::cell::Cell::new(CommitPixels::default());

    // Tree shape is read before the traversal: inside it Smithay holds the tree lock, so
    // `get_children` there would deadlock. An added or removed subsurface can expose or hide
    // pixels even when the commit itself carries no damage. The scratch is thread-local and
    // only exchanged under the state borrow below, never under the tree lock.
    CHILDREN_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        scratch.clear();
        scratch.extend(
            get_children(surface)
                .iter()
                .map(smithay::reexports::wayland_server::Resource::id),
        );
        with_states(surface, |states| {
            let cell = states
                .data_map
                .get_or_insert(|| std::cell::RefCell::new(None::<SurfaceSeen>));
            let mut record = cell.borrow_mut();
            let seen = record.get_or_insert_with(SurfaceSeen::default);
            if exchange_children(&mut scratch, &mut seen.children) {
                let mut value = found.get();
                value.children = true;
                found.set(value);
            }
        });
    });

    with_surface_tree_upward(
        surface,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_child, states, ()| {
            let mut guard = states.cached_state.get::<SurfaceAttributes>();
            let attrs = guard.current();
            let mut seen = found.get();
            seen.content |= attrs.buffer.is_some() || !attrs.damage.is_empty();
            seen.frame |= !attrs.frame_callbacks.is_empty();
            if _child.id() == surface.id() {
                // The root's own damage is the only pixel rect the fast path can scope. The walk visits the
                // root first, so this runs before the early stop below.
                let mut viewport = states.cached_state.get::<ViewportCachedState>();
                let vp = viewport.current();
                let unscaled = attrs.buffer_scale == 1
                    && attrs.buffer_transform == WlTransform::Normal
                    && vp.src.is_none()
                    && vp.dst.is_none();
                seen.damage = attrs.damage.iter().fold(seen.damage, |acc, damage| {
                    acc.union(damage_as_surface(damage, unscaled))
                });
            }
            drop(guard);

            let now = surface_facts(states);
            let cell = states
                .data_map
                .get_or_insert(|| std::cell::RefCell::new(None::<SurfaceSeen>));
            let mut record = cell.borrow_mut();
            match record.as_mut() {
                None => {
                    *record = Some(SurfaceSeen {
                        facts: now,
                        ..Default::default()
                    });
                }
                Some(previous) => {
                    let (moved, state_changed) = facts_change(&previous.facts, &now);
                    seen.children |= moved;
                    seen.state |= state_changed;
                    previous.facts = now;
                }
            }
            found.set(seen);
            // The processor sees the committed surface first, then its descendants. A
            // descendant's own commit detects its state changes, so early stop is safe.
        },
        // Stop only when both content and callback are known; stopping on `children` alone
        // would mislabel a parent's buffer commit as a subsurface-only change.
        |_, _, ()| {
            let seen = found.get();
            !(seen.content && seen.frame)
        },
    );
    found.get()
}

/// Alpha-ness of the last buffer a surface committed. Smithay's opaque region for a surface is
/// the whole rectangle for an opaque buffer, so a format flip changes it without any region change.
#[derive(Debug, Default)]
struct BufferAlphaSeen(Option<bool>);

/// True when this commit's new buffer differs in alpha-ness from the surface's previous buffer, or
/// when that alpha cannot be read after a previous one was known. Both cases can change occluders,
/// so the caller treats them as protocol-state work. A commit without a new buffer never changes it.
fn buffer_format_changed(surface: &WlSurface) -> bool {
    let assigned = with_states(surface, |states| {
        let mut attrs = states.cached_state.get::<SurfaceAttributes>();
        let current = attrs.current();
        match current.buffer.as_ref() {
            Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer_has_alpha(buffer)),
            _ => None,
        }
    });
    let Some(now) = assigned else {
        return false;
    };
    with_states(surface, |states| {
        let cell = states
            .data_map
            .get_or_insert(|| std::cell::RefCell::new(BufferAlphaSeen::default()));
        let mut seen = cell.borrow_mut();
        let changed = seen.0.is_some_and(|previous| now != Some(previous));
        seen.0 = now;
        changed
    })
}

/// Whether a tty frame-only commit (no pixels, only a frame callback) owes its callback and nothing else.
/// Such a commit is recorded as callback debt instead of a repaint, and the tty paint pass answers it as
/// `CallbackOnly`. The nested backend never takes this path: only a host-drawn paint sends its callback.
fn tty_frame_callback_only(reason: InvalidationReason, nested: bool) -> bool {
    reason == InvalidationReason::FrameCallback && !nested
}

/// Whether a classified commit reaches the invalidation path. The nested backend keeps the cursor-scope
/// request for a frame-only commit, because only a host-drawn paint sends its callback.
fn commit_needs_invalidation(
    kind: InvalidationKind,
    _reason: InvalidationReason,
    _nested: bool,
) -> bool {
    // A frame-only commit still owes its client a frame callback, and only a paint answers it. The tty
    // never reaches this for a frame-only commit (see `tty_frame_callback_only`). Skipping that paint
    // left the client waiting for unrelated input (V12).
    kind != InvalidationKind::NoDamage
}

/// Picks the narrowest invalidation for a commit from its actual work, role and visibility.
/// A commit never becomes a shell change here: buffer geometry is a scene repaint, not a
/// window geometry or mirror change. Hidden or offscreen surfaces carry no visible work.
fn classify_commit(
    work: CommitPixels,
    is_cursor: bool,
    is_hidden: bool,
    resized: bool,
) -> (InvalidationKind, InvalidationReason) {
    if !work.visible() {
        return (InvalidationKind::NoDamage, InvalidationReason::NoOp);
    }
    if is_hidden {
        return (InvalidationKind::NoDamage, InvalidationReason::Hidden);
    }
    if is_cursor {
        return (
            InvalidationKind::CursorOnly,
            InvalidationReason::CursorImage,
        );
    }
    if resized {
        // The mirror reports model window frames, not texture size: this is a scene repaint
        // only and must not set `mirror_dirty` (control::after_dispatch gate). It is still
        // `Geometry`, not `SurfaceLocalPixels`: a scoped pixel paint derives its rect from the
        // current window rect alone, so pixels the old buffer occupied outside it (after a
        // shrink, or a growth past the halo) would never be repainted. `Geometry` keeps the
        // scene scope while taking the full-damage fallback in `scoped_pixel_damage`.
        return (
            InvalidationKind::Geometry,
            InvalidationReason::GeometryChange,
        );
    }
    if work.frame && !work.content && !work.children && !work.state {
        // A frame request without new pixels changes no scene element. The cursor-scope repaint still
        // sends this surface its frame callback (send_frame_callbacks runs on every paint) and reuses the
        // cached scene, so it skips the full scene build that a pixel invalidation would cost.
        return (
            InvalidationKind::CursorOnly,
            InvalidationReason::FrameCallback,
        );
    }
    // Children/state commits (pure or mixed with content) can move pixels arbitrarily far
    // outside the committing surface's rect: subsurface position is unbounded, and so are
    // buffer offset/transform.
    // For an unmanaged surface (popup/layer) `scoped_pixel_damage` derives its rect from that
    // surface's `visible_rect` plus the 64px halo, so pixels at the old (or new) position
    // beyond that halo would never be repainted. `classify_commit` cannot tell managed from
    // unmanaged here, so both take `Geometry` (scene scope, full-damage fallback, no mirror),
    // as resized commits do.
    if work.children && !work.frame {
        return (
            InvalidationKind::Geometry,
            InvalidationReason::SubsurfaceSync,
        );
    }
    if work.state && !work.frame {
        return (
            InvalidationKind::Geometry,
            InvalidationReason::ProtocolState,
        );
    }
    (
        InvalidationKind::SurfaceLocalPixels,
        InvalidationReason::BufferOrDamage,
    )
}

delegate_compositor!(State);

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

delegate_shm!(State);

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        // Nested: the winit backend owns the renderer, so the import is answered now.
        if let Some(backend) = self.backend.as_mut() {
            crate::dmabuf::settle_import(backend.renderer(), &dmabuf, notifier);
            return;
        }
        // Native: the renderer lives in `drm::Drm`. The queue is settled on the next paint, and
        // this wake-up guarantees that paint happens even when no other client is drawing.
        // A client can import faster than we paint; refuse excess imports rather than let the
        // queue grow without bound.
        if crate::state::has_paint_queue_room(self.pending_dmabufs.len()) {
            self.pending_dmabufs.push((dmabuf, notifier));
            self.request_redraw();
        } else {
            notifier.failed();
        }
    }
}

delegate_dmabuf!(State);

#[cfg(feature = "drm")]
smithay::delegate_drm_syncobj!(State);

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell
    }

    fn new_client(&mut self, _client: ShellClient) {}

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Same cap as layer surfaces: a client creating toplevels without bound is closed untracked.
        let client = self
            .display
            .get_client(surface.wl_surface().id())
            .ok()
            .map(|c| c.id());
        let existing = client.as_ref().map_or(0, |id| self.toplevels_of(id));
        if toplevel_over_cap(existing) {
            surface.send_close();
            return;
        }
        // A GUI launch that exits cleanly is judged by whether a window like this one follows it.
        flamewm_applications::launch_watch::OPENED_WINDOWS.note();
        let id = self.alloc_id();
        let workspace = self.model.current_workspace();
        // The window opens on one output, inside that output's work area. The surface's output and
        // the rect come from the same value, so they cannot disagree.
        // Debug seam: with virtual outputs configured, new windows open on the newest one.
        let (name, area) = if let Some(virtual_output) = self.debug_outputs.newest() {
            virtual_output
        } else {
            let name = self.output_name_under_pointer();
            let area = self.work_area_on(&name);
            (name, area)
        };
        let rect = self.model.cascade_rect(workspace, area);
        self.model.add(id, rect, workspace);
        crate::state::transition::note_opening(id);
        // xdg-decoration objects can only be created after the toplevel exists, so at this point no
        // object is bound. KWin-style default: the client draws its own frame until it asks otherwise.
        self.model
            .set_client_side(id, crate::model::xdg_client_side(false));
        self.set_surface_output(surface.wl_surface(), name);
        self.toplevels.push((id, surface.clone()));
        // First commit of a mapped window is O(1): record the association at map time.
        self.cache_surface_window(surface.wl_surface(), id);
        self.foreign_toplevel_open(id, ToplevelFacts::default());
        self.set_focus(Some(id));
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        // `new_toplevel` fires during `get_toplevel`, before the client can send `set_parent`, so
        // this callback is where an xdg parent becomes known. Both surfaces are already mapped.
        let Some(parent_surface) = surface.parent() else {
            // `set_parent(null)`: the old parent must not close this window when it goes away.
            with_states(surface.wl_surface(), |states| {
                if let Some(parent) = states.data_map.get::<TransientParent>() {
                    parent.0.set(None);
                }
            });
            return;
        };
        let Some(parent_id) = self.window_for_surface(&parent_surface) else {
            return;
        };
        let Some(child_id) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        let Some((parent, child)) = self
            .model
            .get(parent_id)
            .cloned()
            .zip(self.model.get(child_id).cloned())
        else {
            return;
        };

        // Place the child's frame over the parent's frame, converting the pure result back to the
        // client rect the model stores (the titlebar band sits above the client rect).
        let output = self.output_name_of(&parent_surface);
        let work = self.work_area_on(&output);
        let as_api = |r: crate::model::Rect| flamewm_api::Rect::new(r.x, r.y, r.w, r.h);
        let band = if child.decorated() {
            crate::model::TITLEBAR_HEIGHT
        } else {
            0
        };
        let frame = crate::transient::center_over_parent(
            as_api(parent.frame()),
            child.rect.w,
            child.rect.h.saturating_add(band),
            as_api(work),
        );
        let rect = crate::model::Rect::new(
            frame.x,
            frame.y.saturating_add(band),
            child.rect.w,
            child.rect.h,
        );
        self.model.set_rect(child_id, rect);
        // Inherit the parent's workspace and output, not the pointer's; the default mode stays
        // `Normal`, so the dialog is floating. Focus raises it above the parent.
        self.model.move_to_workspace(child_id, parent.workspace);
        with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get_or_insert(|| TransientParent(std::cell::Cell::new(None)))
                .0
                .set(Some(parent_id));
        });
        self.set_surface_output(surface.wl_surface(), output);
        if self.model.is_hidden(child_id) {
            // The parent's workspace is not the current one, so the child is off screen. `set_focus`
            // refuses it, and a child that was focused when created must not keep the keyboard.
            if self.focused == Some(child_id) {
                self.refocus();
            }
        } else {
            self.set_focus(Some(child_id));
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        // The titlebar reads `titles`, not the surface, so a native `xdg_toplevel.set_title` must land there too.
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            let title = smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
                states
                    .data_map
                    .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                    .map(|data| {
                        data.lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .title
                            .clone()
                            .unwrap_or_default()
                    })
                    .unwrap_or_default()
            });
            self.store_window_title(id, title);
        }
        self.request_mirror_sync();
        self.foreign_toplevel_refresh(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.request_mirror_sync();
        self.foreign_toplevel_refresh(&surface);
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.popup_grab_on_destroy(surface.wl_surface());
        // A destroyed popup no longer hides what is under the pointer: re-run the hover hit test.
        self.focus_revision.surfaces = self.focus_revision.surfaces.wrapping_add(1);
        self.forget_surface_output(surface.wl_surface());
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        // Smithay attaches each popup to its root's tree, and `find_popup` walks that tree on
        // every popup commit. Refuse at the gate rather than tracking an unbounded tree: the
        // client gets `popup_done` (no configure), so it never maps a popup we will not render.
        // A popup with no resolvable root cannot be rendered and would only grow the unmapped
        // scan, so it is refused too.
        // Smithay keeps dead popup trees (destroyed toplevels, closed menus) until `cleanup`
        // prunes them; run it here so the trees and grab records stay bounded by live popups.
        self.popups.cleanup();
        let root = find_popup_root_surface(&PopupKind::Xdg(surface.clone())).ok();
        let accepted = root.as_ref().is_some_and(|root| {
            popup_budget_allows(PopupManager::popups_for_surface(root).count())
        });
        if !accepted {
            surface.send_popup_done();
            return;
        }
        if let Some(parent) = surface.get_parent_surface() {
            let name = self.output_name_of(&parent);
            self.set_surface_output(surface.wl_surface(), name);
        }
        let target = self.popup_target(&surface);
        surface.with_pending_state(|state| {
            state.geometry = popup_geometry(positioner, target);
        });
        // Tracked before the configure, so a popup smithay cannot attach is refused with `popup_done`
        // and never configured: the client has nothing to map and must destroy it.
        if self
            .popups
            .track_popup(PopupKind::Xdg(surface.clone()))
            .is_err()
        {
            surface.send_popup_done();
            self.forget_surface_output(surface.wl_surface());
            return;
        }
        let _ = surface.send_configure();
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        // The serial must name the newest press that was forwarded to this window: a client with no
        // live button press behind the request must not start an interactive grab. Only the single
        // seat is used, so the `WlSeat` argument needs no lookup.
        if !self.client_grab_allowed(surface.wl_surface(), serial) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: xdg move refused: no live press serial for this window"
            );
            return;
        }
        let Some(id) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        self.refresh_dock_struts();
        if let Some(managed) = self.model.get(id).cloned() {
            self.begin_pointer_grab(Grab::move_window(
                id,
                (self.pointer.x, self.pointer.y),
                &managed,
                false,
                true,
            ));
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    ) {
        // A client that draws its own decorations asks to be resized from an edge. Drive the same
        // `Grab::Resize` the compositor's grip uses, so the client sees ordinary configure changes
        // and the drag is owned by one code path rather than a second implementation. The serial
        // must name the live press on this window, exactly as for `move_request`.
        if !self.client_grab_allowed(surface.wl_surface(), serial) {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: xdg resize refused: no live press serial for this window"
            );
            return;
        }
        let Some(id) = self.window_for_surface(surface.wl_surface()) else {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: xdg resize refused: surface has no managed window"
            );
            return;
        };
        let Some(edge) = model_edges(edges) else {
            // `None`: no edge bits. Nothing to resize from.
            return;
        };
        // A maximized window resized from its edge first returns to its restore rect.
        self.detach_maximized_for_resize(id);
        if let Some(managed) = self.model.get(id).cloned() {
            self.set_focus(Some(id));
            self.begin_pointer_grab(Grab::Resize {
                id,
                pointer: (self.pointer.x, self.pointer.y),
                start: managed.rect,
                edge,
                client_owned: true,
            });
        }
    }

    fn grab(&mut self, surface: PopupSurface, _seat: WlSeat, serial: Serial) {
        // Explicit grab (xdg_popup.grab): the chain takes the keyboard and an outside press dismisses
        // it topmost-first. A refused grab is dismissed here, except InvalidGrab, which smithay has
        // already answered with a protocol error. Only the single seat is used, so the WlSeat
        // argument is not looked up.
        // While locked the keyboard belongs to the lock client: refuse the grab outright.
        if !crate::session_lock::popup_grab_allowed(self.session_locked) {
            surface.send_popup_done();
            return;
        }
        // An exclusive layer surface (launcher, OSD) owns the keyboard: a menu grab would steal it.
        if self.pin_focus_to_exclusive_layer() {
            surface.send_popup_done();
            return;
        }
        let kind = PopupKind::Xdg(surface.clone());
        let Some(root) = find_popup_root_surface(&kind).ok() else {
            surface.send_popup_done();
            return;
        };
        self.end_stale_popup_chain(&root);
        let seat = self.seat.clone();
        let mut grab = match self
            .popups
            .grab_popup::<State>(root.clone(), kind, &seat, serial)
        {
            Ok(grab) => grab,
            Err(err) => {
                if !matches!(err, smithay::desktop::PopupGrabError::InvalidGrab) {
                    surface.send_popup_done();
                }
                return;
            }
        };
        if let Some(keyboard) = seat.get_keyboard() {
            // A keyboard already held by a different grab yields only to this same input event.
            let prior = grab.previous_serial().unwrap_or(serial);
            if keyboard.is_grabbed() && !(keyboard.has_grab(serial) || keyboard.has_grab(prior)) {
                // Topmost dismisses only this popup, which `grab_popup` appended last. `All` would also
                // dismiss the chain that still holds the keyboard and leave its state pointing at dead popups.
                grab.ungrab(smithay::desktop::PopupUngrabStrategy::Topmost);
                return;
            }
            // The keyboard leaves the focused window here: run the same release path as every other
            // focus move (lock or confine release, pointer re-sync, hidden-cursor owner transition).
            let prev = self.focused;
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(
                self,
                smithay::desktop::PopupKeyboardGrab::new(&grab),
                serial,
            );
            self.on_keyboard_focus_changed(prev);
            self.capture_owner_transition();
        }
        self.popup_grab = Some(crate::popup_grab::PopupGrabState { grab, root });
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.set_maximized(surface.wl_surface(), true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.set_maximized(surface.wl_surface(), false);
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, output: Option<WlOutput>) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            // The client may name the output it wants; an unknown or missing one falls back to the
            // output the window sits on (see `State::fullscreen_target`).
            let requested = output
                .as_ref()
                .and_then(smithay::output::Output::from_resource)
                .map(|o| o.name());
            self.set_fullscreen_requested(id, requested.as_deref(), true);
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            self.set_fullscreen_id(id, false);
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.window_for_surface(surface.wl_surface()) {
            // A popup grab rooted on the window being hidden would keep keyboard focus on a popup
            // nobody can see until an outside click.
            self.dismiss_popup_grab_rooted_at(surface.wl_surface());
            self.minimize_window(id);
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let target = self.popup_target(&surface);
        surface.with_pending_state(|state| {
            state.geometry = popup_geometry(positioner, target);
        });
        surface.send_repositioned(token);
        let _ = surface.send_configure();
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(id) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        self.release_mode_lease(id, crate::mode_lease_queue::EndReason::Exit);
        // A destroyed window's surface must not keep an owner in the commit cache.
        self.invalidate_surface_window(surface.wl_surface());
        // Live titles are stored for Wayland windows too now, so a destroyed one must not keep its entry.
        self.titles.remove(&id);
        // Close xdg transients deepest-first so no dialog is orphaned when its parent goes away.
        // Sending `close` lets each client destroy its own surface, which recurses through this
        // callback for deeper children.
        let edges: Vec<(u64, u64)> = self
            .toplevels
            .iter()
            .filter_map(|(child_id, child)| {
                if !child.alive() {
                    return None;
                }
                transient_parent_of(child.wl_surface()).map(|parent_id| (*child_id, parent_id))
            })
            .collect();
        let children: Vec<_> = crate::transient::descendant_close_order(id, &edges)
            .into_iter()
            .filter_map(|child_id| self.toplevel(child_id).cloned())
            .collect();
        for child in children {
            child.send_close();
        }
        self.forget_surface_output(surface.wl_surface());
        self.toplevels.retain(|(wid, _)| *wid != id);
        self.foreign_toplevel_close(id);
        self.model.remove(id);
        self.holds.forget(id);
        let ended_grab = self.grab.is_some_and(
            |grab| matches!(grab, Grab::Move { id: g, .. } | Grab::Resize { id: g, .. } if g == id),
        );
        if ended_grab {
            self.grab = None;
            self.refresh_cursor_status();
            self.snap_preview.hide();
        }
        self.clear_keyboard_grab_for(id);
        if self.focused == Some(id) {
            // Capture the window that lost focus so its constraint is released with its real surface.
            let prev = self.focused;
            self.focused = None;
            self.refocus();
            // set_focus(None) saw no change, so it did not release the hidden-cursor owner.
            self.release_unfocused_capture_owner();
            self.on_keyboard_focus_changed(prev);
            self.capture_owner_transition();
        }
        // A grab rooted on this window has no popup left to hold, and the dead root can never
        // receive the key that would dismiss it: end the chain and restore focus.
        self.dismiss_popup_grab_rooted_at(surface.wl_surface());
        if ended_grab {
            self.resolve_pointer_hover();
        }
    }
}

impl State {
    fn foreign_toplevel_refresh(&mut self, surface: &ToplevelSurface) {
        let Some(id) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        // Sync sends nothing for an unchanged snapshot, so skip building the owned facts (String clones)
        // when the role data still equals what the handle last stored.
        let Some((_, _, real)) = self.foreign_toplevel_handles.get(&id) else {
            return;
        };
        if toplevel_facts_match(surface, real) {
            return;
        }
        self.foreign_toplevel_sync(id, toplevel_facts(surface));
    }

    /// Maximize or restore by explicit request, idempotent in both directions.
    pub fn set_maximized(&mut self, surface: &WlSurface, on: bool) {
        let Some(id) = self.window_for_surface(surface) else {
            return;
        };
        self.set_maximized_id(id, on);
    }

    pub fn set_maximized_id(&mut self, id: crate::model::WindowId, on: bool) {
        let Some(current) = self.model.get(id).map(|w| w.mode) else {
            return;
        };
        let want_max = on;
        let is_max = current == Mode::Maximized;
        // A maximize request for a window maximized on another output lays it out on its own output
        // instead of being an idempotent no-op.
        let relocate = want_max && self.maximized_on_other_output(id);
        if current == Mode::Fullscreen || (want_max == is_max && !relocate) {
            // A state request is always answered: the client waits on the configure. Same rule as
            // the fullscreen path (`answer_geometry_request`).
            self.answer_geometry_request(id);
            return;
        }
        self.apply_maximize_change(id, relocate);
    }

    /// Maximize toggle for `id` (keybinding, titlebar button, IPC). A window maximized on another
    /// output is laid out again on its current output; the toggle only restores it on the same one.
    pub fn toggle_maximize_id(&mut self, id: crate::model::WindowId) {
        let relocate = self.maximized_on_other_output(id);
        self.apply_maximize_change(id, relocate);
    }

    /// Whether the window is maximized into a work area on an output other than the one it sits on.
    pub(crate) fn maximized_on_other_output(&self, id: crate::model::WindowId) -> bool {
        let Some(window) = self.model.get(id) else {
            return false;
        };
        let work_output = window.work.map(|work| self.output_for_rect(work));
        maximized_relocates(window.mode, work_output, self.output_for_rect(window.rect))
    }

    /// Applies a maximize change: relaying a window out on its current output when `relocate`, else
    /// toggling it. Only a request that will move the window needs the current Dock reservations;
    /// the event-driven cache keeps them fresh for every other request.
    fn apply_maximize_change(&mut self, id: crate::model::WindowId, relocate: bool) {
        self.refresh_dock_struts();
        let work = self.work_area_of(id);
        if relocate {
            self.model.refit_output(id, work);
        } else {
            self.model.toggle_maximize(id, work);
        }
        self.apply_geometry(id);
    }

    /// Whether the window is fullscreen on an output other than the one it sits on. Such a window is
    /// covered again on its current output by a fullscreen request, not released.
    pub(crate) fn fullscreen_on_other_output(&self, id: crate::model::WindowId) -> bool {
        self.model.get(id).is_some_and(|window| {
            fullscreen_relocates(
                window.mode,
                window.fullscreen_owner.as_deref(),
                self.output_for_rect(window.rect),
            )
        })
    }

    /// Fullscreen on or off for `id` on the output the window sits on (keyboard and shortcut paths).
    pub fn set_fullscreen_id(&mut self, id: crate::model::WindowId, on: bool) {
        // A compositor toggle is not a client request: the sticky `fullscreen_requested` flag that
        // `set_fullscreen_requested` may set on the shared path is put back as it was.
        let asked_before = self.model.get(id).map(|window| window.fullscreen_requested);
        if self.x11_window(id).is_some() {
            self.x11_fullscreen_request(id, on);
        } else {
            self.set_fullscreen_requested(id, None, on);
        }
        if let (Some(asked), Some(window)) = (asked_before, self.model.get_mut(id)) {
            window.fullscreen_requested = asked;
        }
    }

    /// Fullscreen on or off for `id`, on the output `requested` names when it is a live output and
    /// on the window's own output otherwise. Fullscreen covers the whole output, panels and docks
    /// included (`KWin` `FullScreenArea`), so the client's size matches the mode it asked for.
    pub fn set_fullscreen_requested(
        &mut self,
        id: crate::model::WindowId,
        requested: Option<&str>,
        on: bool,
    ) {
        let accepted = self.reapply_fullscreen_on(id, requested, on);
        // The sticky mark is set once the model accepted the request or the window already is
        // fullscreen (an idempotent repeat), never for a refused request such as a zero-sized output.
        let already = self
            .model
            .get(id)
            .is_some_and(|w| w.mode == crate::model::Mode::Fullscreen);
        if on && (accepted || already) {
            self.model.note_fullscreen_requested(id);
        }
    }

    /// Same as [`Self::set_fullscreen_requested`] without the sticky `fullscreen_requested` mark.
    /// Use it for compositor-driven fullscreen (output return, toggles): only a client request
    /// (xdg `set_fullscreen`, X11 `_NET_WM_STATE_FULLSCREEN`) may mark the window. Returns whether the
    /// model accepted the request (`WindowModel::set_fullscreen_on`).
    pub fn reapply_fullscreen_on(
        &mut self,
        id: crate::model::WindowId,
        requested: Option<&str>,
        on: bool,
    ) -> bool {
        let (owner, output) = self.fullscreen_target(id, requested);
        // An idempotent request (already fullscreen at this output size) or a refused one (zero-sized
        // output) changes nothing, so it must not re-read Dock struts or re-apply the lease. It still
        // owes the client a configure for the newest request: a game waiting for it would stall.
        if !self.model.set_fullscreen_on(
            id,
            Some(owner.as_str()),
            output,
            on,
            crate::model::FullscreenIntent::Requested,
        ) {
            self.answer_geometry_request(id);
            return false;
        }
        self.refresh_dock_struts();
        self.apply_geometry(id);
        // A cover that appears or clears moves the Docks it hides in X stacking with no X event and
        // no focus change (a pointer that never moves): restack now so XWayland routes clicks to the game.
        self.sync_xwayland_stacking();
        // The toggle moved the window, so a confine region the client set in the old coordinates is
        // stale until its next commit: re-check it against the new rect now.
        if let Some(surface) = self.window_wl_surface(id) {
            self.recheck_constraint_region(&surface);
        }
        // Temporary-mode lease (G19): the DRM dispatch decides; default keeps the desktop mode.
        if on {
            // Entering fullscreen moves the window: re-sync the capture to its new rect at once.
            self.apply_pointer_capture();
            self.request_mode_lease(id, &owner);
        } else {
            self.release_mode_lease(id, crate::mode_lease_queue::EndReason::Unfullscreen);
            // Leaving fullscreen can end the hidden-cursor owner's capture rights: release it first,
            // then the transition re-syncs capture and restores the desktop cursor.
            self.drop_hidden_cursor_if_not_allowed(id);
            self.capture_owner_transition();
        }
        true
    }

    /// Owner name and full output rect a fullscreen request for `id` resolves to. A name that is not
    /// a live output is ignored, so the window keeps its own output rather than a primary guess.
    fn fullscreen_target(
        &self,
        id: crate::model::WindowId,
        requested: Option<&str>,
    ) -> (String, crate::model::Rect) {
        let name = resolve_fullscreen_output(requested, &self.layout_outputs)
            .map_or_else(|| self.window_output_name(id).to_owned(), str::to_owned);
        let rect = self.output_rect_on(&name);
        (name, rect)
    }
}

/// Output a fullscreen request lands on: the requested name when it is a live output, else `None`
/// so the caller falls back to the window's own output. Pure so the fallback rule is unit-tested.
fn resolve_fullscreen_output<'a>(requested: Option<&'a str>, live: &[String]) -> Option<&'a str> {
    requested.filter(|name| live.iter().any(|known| known.as_str() == *name))
}

/// Whether a fullscreen window sits on an output other than the one it is fullscreen on. A fullscreen
/// window with no recorded owner is treated as on its own output, so the toggle keeps its old meaning.
fn fullscreen_relocates(mode: Mode, owner: Option<&str>, current: &str) -> bool {
    mode == Mode::Fullscreen && owner.is_some_and(|owner| owner != current)
}

/// Whether a maximized window's work area lies on an output other than the one it sits on, so it must
/// be laid out again there. Any other mode, or a window with no recorded work area, never relocates.
fn maximized_relocates(mode: Mode, work_output: Option<&str>, current: &str) -> bool {
    mode == Mode::Maximized && work_output.is_some_and(|output| output != current)
}

delegate_xdg_shell!(State);

impl XdgDecorationHandler for State {
    /// A created decoration object with no request resolves to server-side (`KWin` `Undefined` ->
    /// `Server`). A toplevel that never creates one has no object and keeps its own frame (see
    /// `new_toplevel`).
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.negotiate_decoration(&toplevel, false);
    }

    /// Honours the client. A client that asks for client-side decoration (GTK/Firefox CSD, Chromium
    /// custom frame) is granted it and loses the Flame band; a client that asks for server-side keeps it.
    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: zxdg_toplevel_decoration_v1::Mode) {
        let client_side = mode == zxdg_toplevel_decoration_v1::Mode::ClientSide;
        self.negotiate_decoration(&toplevel, client_side);
    }

    /// The client gave the choice back: return to the server-side preference.
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.negotiate_decoration(&toplevel, false);
    }
}

impl State {
    /// Records the granted decoration owner for a toplevel and pushes it to the client. The model
    /// owns the band; `apply_geometry` sends the matching `xdg-decoration` mode in the configure.
    fn negotiate_decoration(&mut self, toplevel: &ToplevelSurface, client_side: bool) {
        if let Some(id) = self.window_for_surface(toplevel.wl_surface()) {
            // A repeated request for the granted mode changes neither the band nor the layout.
            if self.model.set_client_side(id, client_side) {
                self.apply_geometry(id);
            }
            return;
        }
        // Not yet managed (decoration bound before the toplevel was mapped in the model). Only a real
        // change to the pending mode, or a toplevel whose initial configure has not gone out yet,
        // needs a configure; a repeated identical request would otherwise re-send an identical one.
        let mode = crate::state::decoration_mode_for(client_side);
        let changed = toplevel.with_pending_state(|state| {
            if state.decoration_mode == Some(mode) {
                false
            } else {
                state.decoration_mode = Some(mode);
                true
            }
        });
        if changed || !toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }
}

delegate_xdg_decoration!(State);

/// Layer-shell surfaces one client may create and not destroy, mapped or not; a surface over this
/// cap is closed without being tracked or mapped.
const MAX_LAYER_SURFACES_PER_CLIENT: usize = 64;

/// Toplevels one client may create and not destroy; a toplevel over this cap is closed untracked.
const MAX_TOPLEVELS_PER_CLIENT: usize = 512;

/// True when a client already holding `existing_for_client` layer surfaces must not get another.
fn layer_surface_over_cap(existing_for_client: usize) -> bool {
    existing_for_client >= MAX_LAYER_SURFACES_PER_CLIENT
}

/// True when a client already holding `existing_for_client` toplevels must not get another.
fn toplevel_over_cap(existing_for_client: usize) -> bool {
    existing_for_client >= MAX_TOPLEVELS_PER_CLIENT
}

impl State {
    /// Tracked layer surfaces (mapped or not) that belong to `client`.
    fn layer_surfaces_of(&self, client: &ClientId) -> usize {
        self.layer_surfaces
            .iter()
            .filter(|layer| {
                self.display
                    .get_client(layer.wl_surface().id())
                    .is_ok_and(|c| c.id() == *client)
            })
            .count()
    }

    /// Tracked toplevels that belong to `client`.
    fn toplevels_of(&self, client: &ClientId) -> usize {
        self.toplevels
            .iter()
            .filter(|(_, top)| {
                self.display
                    .get_client(top.wl_surface().id())
                    .is_ok_and(|c| c.id() == *client)
            })
            .count()
    }
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let client = self
            .display
            .get_client(surface.wl_surface().id())
            .ok()
            .map(|c| c.id());
        let existing = client.as_ref().map_or(0, |id| self.layer_surfaces_of(id));
        if layer_surface_over_cap(existing) {
            surface.send_close();
            return;
        }
        self.layer_surfaces.push(surface.clone());
        // No requested output: the on-screen keyboard follows the focused window, other layers the pointer.
        let requested = output
            .as_ref()
            .and_then(smithay::output::Output::from_resource)
            .map(|out| out.name())
            .or_else(|| {
                if crate::output_layout::follows_focus(&namespace) {
                    self.focused_output_name()
                } else {
                    None
                }
            });
        let live: Vec<String> = if requested.is_some() {
            self.output_handles
                .iter()
                .map(smithay::output::Output::name)
                .chain([self.output.name()])
                .collect()
        } else {
            // With no requested output the layout rule always returns the pointer's output, so
            // the full name list (one String per output) is not built at all.
            Vec::new()
        };
        let pointer = self.output_name_under_pointer();
        let name = crate::output_layout::choose_layer_output(requested.as_deref(), &live, &pointer)
            .to_owned();
        let out = self.output_handle(&name);
        self.set_surface_output(surface.wl_surface(), name);
        let desktop = DesktopLayer::new(surface, namespace);
        let mut map = layer_map_for_output(&out);
        let _ = map.map_layer(&desktop);
        drop(map);
        self.mark_layer_layout_dirty();
        self.reflow_if_work_area_changed();
    }

    fn ack_configure(&mut self, _surface: WlSurface, _configure: LayerSurfaceConfigure) {}

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        // Smithay drops the layer from its live list before this hook, so the fallback focus
        // never points at the dying surface.
        self.release_layer_keyboard(surface.wl_surface());
        self.layer_surfaces
            .retain(|tracked| tracked.wl_surface() != surface.wl_surface());
        // Same as popups: pointer focus must not stay on a destroyed layer (OSD, notification).
        self.focus_revision.surfaces = self.focus_revision.surfaces.wrapping_add(1);
        let out = self.output_handle_of(surface.wl_surface());
        self.forget_surface_output(surface.wl_surface());
        let mut map = layer_map_for_output(&out);
        let target = map
            .layers()
            .find(|layer| layer.layer_surface().wl_surface() == surface.wl_surface())
            .cloned();
        if let Some(target) = target {
            map.unmap_layer(&target);
        }
        drop(map);
        self.mark_layer_layout_dirty();
        self.reflow_if_work_area_changed();
        self.request_redraw();
        // Same rule as a destroyed toplevel: a grab rooted on this layer dies with it, or the
        // keyboard stays pinned inside a popup with no visible UI.
        self.dismiss_popup_grab_rooted_at(surface.wl_surface());
    }
}

delegate_layer_shell!(State);

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|surface| self.display.get_client(surface.id()).ok());
        set_data_device_focus(&self.display, seat, client.clone());
        set_primary_focus(&self.display, seat, client);
        self.sync_shortcuts_inhibitor(focused.cloned());
        keep_text_input_out_of_lock(self, seat);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.client_cursor_status = image;
        self.refresh_cursor_status();
        // A hidden cursor starts a capture of the focused window; a visible one releases it.
        self.on_client_cursor_image();
    }
}

delegate_seat!(State);

impl smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(
        &mut self,
    ) -> &mut smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit
    }

    fn new_inhibitor(
        &mut self,
        _inhibitor: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitor,
    ) {
        // Activation is decided by the focus rule in `sync_shortcuts_inhibitor`, never by the client.
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        self.sync_shortcuts_inhibitor(focus);
    }

    fn inhibitor_destroyed(
        &mut self,
        inhibitor: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitor,
    ) {
        if self.active_shortcuts_inhibitor.as_ref() == Some(&inhibitor) {
            self.active_shortcuts_inhibitor = None;
        }
    }
}

smithay::delegate_keyboard_shortcuts_inhibit!(State);

/// Identity of a pointer constraint's region. `None` (whole surface) must stay distinct from an
/// empty region, and rect order and add/subtract kind are part of it.
type ConstraintRegionFingerprint = Option<Vec<(u8, i32, i32, i32, i32)>>;

fn constraint_region_fingerprint(region: Option<&RegionAttributes>) -> ConstraintRegionFingerprint {
    region.map(|region| {
        region
            .rects
            .iter()
            .map(|(kind, rect)| {
                let kind = match kind {
                    RectangleKind::Add => 0,
                    RectangleKind::Subtract => 1,
                };
                (kind, rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
            })
            .collect()
    })
}

/// Whether a committed region differs from the one last seen for the surface. A first sight is
/// not a change: constraint creation already applied the region in force at that point.
fn constraint_region_changed(
    previous: Option<&ConstraintRegionFingerprint>,
    current: &ConstraintRegionFingerprint,
) -> bool {
    previous.is_some_and(|previous| previous != current)
}

thread_local! {
    /// Pointer-constraint region last seen per surface. Smithay reports creation but never
    /// destruction, so entries are pruned when the next constraint is created. A surface without
    /// an entry is not constrained, and its commits never read constraint state.
    static CONSTRAINT_REGIONS: std::cell::RefCell<Vec<(WlSurface, ConstraintRegionFingerprint)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Records the region a just-created constraint is in force with, dropping records whose
/// constraint is gone. Its first commit then only sees a change the client actually made.
fn note_constraint_region(surface: &WlSurface, pointer: &PointerHandle<State>) {
    let region = with_pointer_constraint(surface, pointer, |constraint| {
        constraint.map(|constraint| constraint_region_fingerprint(constraint.region()))
    })
    .unwrap_or_default();
    CONSTRAINT_REGIONS.with(|regions| {
        let mut regions = regions.borrow_mut();
        regions.retain(|(seen, _)| {
            with_pointer_constraint(seen, pointer, |constraint| constraint.is_some())
        });
        match regions.iter().position(|(seen, _)| *seen == *surface) {
            Some(index) => regions[index].1 = region,
            None => regions.push((surface.clone(), region)),
        }
    });
}

impl State {
    /// A commit can change the active pointer constraint's region without moving the pointer.
    /// Re-apply capture when the fingerprint changes so the clamp happens on the commit.
    /// `apply_pointer_capture` keeps the focus-owned capture rules: it captures only a
    /// keyboard-owned window and never revives a released owner.
    fn recheck_constraint_region(&mut self, surface: &WlSurface) {
        // Every client commit reaches here and almost none carry a constraint. The tracked check is a
        // thread-local scan, so it runs first; the focus rule (switcher, window and keyboard lookups)
        // is a pure read and is only paid by a surface that actually holds a constraint.
        let tracked = CONSTRAINT_REGIONS
            .with(|regions| regions.borrow().iter().any(|(seen, _)| seen == surface));
        if !tracked {
            return;
        }
        // A region change on a surface without keyboard focus must not reset the pointer.
        if !self.constraint_focus_allowed(surface) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let changed = CONSTRAINT_REGIONS.with(|regions| {
            let mut regions = regions.borrow_mut();
            let Some(index) = regions.iter().position(|(seen, _)| seen == surface) else {
                return false;
            };
            let constraint = with_pointer_constraint(surface, &pointer, |constraint| {
                constraint.map(|constraint| {
                    (
                        constraint.is_active(),
                        constraint_region_fingerprint(constraint.region()),
                    )
                })
            });
            let Some((active, region)) = constraint else {
                regions.remove(index);
                return false;
            };
            let changed = active && constraint_region_changed(Some(&regions[index].1), &region);
            regions[index].1 = region;
            changed
        });
        if changed {
            self.apply_pointer_capture();
        }
    }
}

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        // Recorded before any focus check: the motion path's constraint gate depends on it.
        self.note_pointer_constraint(surface);
        note_constraint_region(surface, pointer);
        // A constraint created on the focused surface takes effect at once; its region is checked
        // on the next motion, when the compositor syncs constraints with the pointer position.
        if pointer.current_focus().as_ref() != Some(surface) {
            return;
        }
        // A managed window's constraint is wanted only while that window holds keyboard focus.
        if !self.constraint_focus_allowed(surface) {
            return;
        }
        with_pointer_constraint(surface, pointer, |c| {
            if let Some(c) = c.filter(|c| !c.is_active()) {
                c.activate();
            }
        });
        // A pointer outside a newly active constraint's rect is warped in at once.
        self.apply_pointer_capture();
    }

    /// A lock committed a cursor position hint. The warp happens when the lock ends (see
    /// `State::settle_lock_hint` and `release_constraint`), not here: the pointer is still locked.
    /// Only a lock that is currently active may hint. An unfocused lock never took effect, so its
    /// hint is dropped, and any queued hint from this surface is cleared with it.
    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        let active =
            with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| c.is_active()));
        if active {
            self.lock_hint = Some((surface.clone(), location));
        } else if self
            .lock_hint
            .as_ref()
            .is_some_and(|(queued, _)| queued == surface)
        {
            self.lock_hint = None;
        }
    }
}

delegate_pointer_constraints!(State);
delegate_relative_pointer!(State);

/// Registers `zwp_pointer_constraints_v1` and `zwp_relative_pointer_manager_v1`. Both managers only
/// own their globals, so they are not kept.
pub(crate) fn init_pointer_protocols(display: &DisplayHandle) {
    let _constraints = PointerConstraintsState::new::<State>(display);
    let _relative = RelativePointerManagerState::new::<State>(display);
    // wp_pointer_warp_v1: dispatch lives in cursor_warp.rs. Not kept, like the managers above.
    let _warp = display.create_global::<
        State,
        smithay::reexports::wayland_protocols::wp::pointer_warp::v1::server::wp_pointer_warp_v1::WpPointerWarpV1,
        _,
    >(1, ());
}

impl SelectionHandler for State {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        seat: Seat<Self>,
    ) {
        // An explicit clear drops the kept text; a new owner's text is read and kept (see `clipboard`).
        match &source {
            Some(source) => self.read_client_selection(ty, &source.mime_types(), seat),
            None => self.compat.clipboard.slot_mut(ty).clear(),
        }
        // Wayland clipboard owner changed: advertise its mime types to X11 clients.
        if let Some(xwm) = self.xwm.as_mut() {
            let mime_types = source.map(|source| source.mime_types());
            if let Err(error) = xwm.new_selection(ty, mime_types) {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: clipboard bridge to X11 failed: {error}"
                );
            }
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &(),
    ) {
        // Locked: no client reads the selection (an X11 client can ask without focus). Dropping `fd`
        // gives the reader EOF.
        if !crate::clipboard::history_visible(self.session_locked) {
            return;
        }
        // Kept text (a Wayland owner that exited, or one re-published by the compositor) is served here.
        // The slot hands out shared bytes, so this path copies no payload on the compositor loop.
        if let Some(bytes) = self.compat.clipboard.slot(ty).bytes(&mime_type) {
            write_off_loop(bytes, fd);
            return;
        }
        // An X11 client pastes from a Wayland owner: stream the data into the X11 side.
        if let Some(xwm) = self.xwm.as_mut()
            && let Err(error) = xwm.send_selection(ty, mime_type, fd, self.loop_handle.clone())
        {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: clipboard transfer to X11 failed: {error}"
            );
        }
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }
}

impl ClientDndGrabHandler for State {
    fn started(
        &mut self,
        _source: Option<WlDataSource>,
        icon: Option<WlSurface>,
        _seat: Seat<Self>,
    ) {
        self.dnd_icon = crate::dnd_icon::start(icon);
        self.request_paint();
    }

    fn dropped(&mut self, _target: Option<WlSurface>, _validated: bool, _seat: Seat<Self>) {
        // Dropped and cancelled drags both end here (`validated` false is a cancel).
        self.dnd_icon = None;
        self.request_paint();
    }
}
impl ServerDndGrabHandler for State {}

delegate_data_device!(State);

impl OutputHandler for State {}

delegate_output!(State);
delegate_session_lock!(State);

delegate_viewporter!(State);

/// `wp_tearing_control_manager_v1`: per-surface presentation hint. The hint is double buffered in
/// smithay's cached surface state, so it takes effect at the surface commit. The policy and the DRM
/// flip decision live in `flamewm_wm_wayland::protocols::tearing`.
pub(crate) fn init_tearing_global(display: &DisplayHandle) -> GlobalId {
    display.create_global::<State, WpTearingControlManagerV1, ()>(1, ())
}

/// One claim flag per surface. smithay's data map cannot remove entries, so the flag is cleared when
/// the tearing object is destroyed and claimed again by the next object on that surface.
#[derive(Default)]
struct TearingClaim(AtomicBool);

impl GlobalDispatch<WpTearingControlManagerV1, ()> for State {
    fn bind(
        _state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<WpTearingControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpTearingControlManagerV1, ()> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        manager: &WpTearingControlManagerV1,
        request: wp_tearing_control_manager_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } = request {
            let claimed = with_states(&surface, |states| {
                states
                    .data_map
                    .get_or_insert_threadsafe(TearingClaim::default)
                    .0
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            });
            if !claimed {
                manager.post_error(
                    wp_tearing_control_manager_v1::Error::TearingControlExists,
                    "surface already has a tearing control object",
                );
                return;
            }
            data_init.init(id, surface);
        }
    }
}

impl Dispatch<WpTearingControlV1, WlSurface> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &WpTearingControlV1,
        request: wp_tearing_control_v1::Request,
        surface: &WlSurface,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let hint = match request {
            wp_tearing_control_v1::Request::SetPresentationHint { hint } => hint_from_wire(hint),
            wp_tearing_control_v1::Request::Destroy => TearingHint::Vsync,
            _ => return,
        };
        with_states(surface, |states| {
            let mut guard = states.cached_state.get::<TearingCachedState>();
            guard.pending().hint = hint;
        });
    }

    fn destroyed(
        _state: &mut State,
        _client: ClientId,
        _resource: &WpTearingControlV1,
        surface: &WlSurface,
    ) {
        with_states(surface, |states| {
            if let Some(claim) = states.data_map.get::<TearingClaim>() {
                claim.0.store(false, Ordering::Release);
            }
        });
    }
}

/// `wp_security_context_manager_v1`: Flatpak-style sandboxes connect their clients through a
/// listener socket. The global is hidden from clients that already arrived through one.
pub(crate) fn init_security_context(display: &DisplayHandle) -> SecurityContextState {
    SecurityContextState::new::<State, _>(display, |client| {
        crate::compat::global_visible(client, SECURITY_CONTEXT_MANAGER_INTERFACE)
    })
}

impl SecurityContextHandler for State {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        let kind = ClientKind::Sandboxed(SandboxInfo {
            engine: context.sandbox_engine,
            app_id: context.app_id,
            instance_id: context.instance_id,
        });
        let inserted = self
            .loop_handle
            .insert_source(source, move |stream, (), state| {
                let data = std::sync::Arc::new(ClientState {
                    kind: kind.clone(),
                    ..Default::default()
                });
                if let Err(error) = state.display.insert_client(stream, data) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: sandboxed client rejected: {error}"
                    );
                }
            });
        if let Err(error) = inserted {
            flamewm_api::diag_eprintln!(
                "flamewm-wayland: security-context listener not registered: {error}"
            );
        }
    }
}

smithay::delegate_security_context!(State);

/// `zwp_text_input_manager_v3`: the client side of text input, which carries focus and preedit state.
///
/// `zwp_input_method_manager_v2` is deliberately not advertised. An input method that takes the keyboard
/// receives every key through its grab and must pass the keys it does not use on through a virtual keyboard.
/// The only virtual keyboard is the env-gated one in `input::virtual_input`, so a normal session has no way
/// for that pass-through to reach applications, and typing would be lost. Re-advertise the input-method
/// global only together with a pass-through path that a real input method has been seen to use.
pub(crate) fn init_text_input_protocols(display: &DisplayHandle) {
    let _text_input = TextInputManagerState::new::<State>(display);
}

/// Ends text input and any input-method keyboard grab for a session that has just locked. Called by the
/// lock request after the lock flag is set. Runs outside every keyboard callback, so `unset_grab` is safe.
pub(crate) fn release_input_methods_for_lock(state: &mut State) {
    state.seat.text_input().set_focus(None);
    release_keyboard_grab_for_lock(state);
}

/// Ends any keyboard grab while the session is locked, so the next key reaches the focused client and not
/// an input method. Called before each key is forwarded. `KeyboardHandle::unset_grab` takes only smithay's
/// keyboard mutex, so it is safe outside a keyboard callback. While locked, no grab may take the lock client's
/// keys, whichever kind it is (an input method's grab is the one this guards against if it is ever advertised).
pub(crate) fn release_keyboard_grab_for_lock(state: &mut State) {
    if !session_lock_held() {
        return;
    }
    if let Some(keyboard) = state.seat.get_keyboard()
        && keyboard.is_grabbed()
    {
        keyboard.unset_grab(state);
    }
}

/// Keeps text input and the input method out of a locked session, from inside `focus_changed`.
///
/// smithay moves text-input focus with keyboard focus, so the lock surface would otherwise be the
/// focused text input. It is cleared here; the input method stays deactivated because smithay already
/// deactivated it when the focus moved. An input method that holds the keyboard is released from the
/// idle loop: `focus_changed` runs inside the keyboard's own lock, and `unset_grab` would deadlock there.
/// `keyboard_grabbed` locks only the input method's mutex, so it is safe to read here.
fn keep_text_input_out_of_lock(state: &mut State, seat: &Seat<State>) {
    if !session_lock_held() {
        return;
    }
    seat.text_input().set_focus(None);
    if seat.input_method().keyboard_grabbed() {
        state
            .loop_handle
            .insert_idle(release_keyboard_grab_for_lock);
    }
}

/// Places an input-method popup just below the text cursor, so it does not cover the text being typed.
/// The cursor rectangle is relative to the focused surface, which is also the popup's parent.
fn place_below_cursor(popup: &InputPopupSurface) {
    let cursor = popup.text_input_rectangle();
    popup.set_location((cursor.loc.x, cursor.loc.y + cursor.size.h).into());
}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: InputPopupSurface) {
        // Tracked in the same popup tree as xdg popups, so the scene walk paints it over its parent.
        self.popups.cleanup();
        let root = surface.get_parent().map(|parent| parent.surface.clone());
        let Some(root) = root else {
            return;
        };
        if !popup_budget_allows(PopupManager::popups_for_surface(&root).count()) {
            return;
        }
        place_below_cursor(&surface);
        let _ = self.popups.track_popup(PopupKind::InputMethod(surface));
        self.request_redraw();
    }

    fn dismiss_popup(&mut self, surface: InputPopupSurface) {
        let root = surface.get_parent().map(|parent| parent.surface.clone());
        if let Some(root) = root {
            let _ = PopupManager::dismiss_popup(&root, &PopupKind::InputMethod(surface));
        }
        self.request_redraw();
    }

    fn popup_repositioned(&mut self, surface: InputPopupSurface) {
        place_below_cursor(&surface);
        self.request_redraw();
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.window_for_surface(parent)
            .and_then(|id| self.model.get(id))
            .map(|managed| Rectangle::from_size((managed.rect.w, managed.rect.h).into()))
            .unwrap_or_default()
    }
}

smithay::delegate_text_input_manager!(State);

smithay::delegate_foreign_toplevel_list!(State);

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevels
    }
}

/// Whether the surface's title and app id still equal `known`, compared in place without cloning.
fn toplevel_facts_match(surface: &ToplevelSurface, known: &ToplevelFacts) -> bool {
    with_states(surface.wl_surface(), |states| {
        match states.data_map.get::<XdgToplevelSurfaceData>() {
            Some(data) => {
                // Same poisoned-lock policy as `toplevel_facts`.
                let data = data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                data.title.as_deref().unwrap_or_default() == known.title
                    && data.app_id.as_deref().unwrap_or_default() == known.app_id
            }
            None => known.title.is_empty() && known.app_id.is_empty(),
        }
    })
}

/// The title and app id a toplevel surface currently holds, read from its xdg role data.
fn toplevel_facts(surface: &ToplevelSurface) -> ToplevelFacts {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|data| {
                // A poisoned role lock still holds valid title/app_id data; never panic the compositor on it.
                let data = data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                ToplevelFacts {
                    title: data.title.clone().unwrap_or_default(),
                    app_id: data.app_id.clone().unwrap_or_default(),
                }
            })
            .unwrap_or_default()
    })
}

impl State {
    /// Whether `serial` may start a client move or resize on `toplevel`: the newest forwarded press
    /// must have carried this serial, focused this surface or a subsurface of it, and neither the
    /// session lock nor the window state may forbid the grab. Shared by the xdg and `XWayland`
    /// requests.
    pub(crate) fn client_grab_allowed(&self, toplevel: &WlSurface, serial: Serial) -> bool {
        let press = crate::input::pointer::last_press();
        let same_tree = press
            .as_ref()
            .is_some_and(|(_, pressed)| surface_in_tree(toplevel, pressed));
        let window_allows = self
            .window_for_surface(toplevel)
            .is_some_and(|id| client_grab_window_allows(self, id));
        crate::input::pointer::client_grab_allowed(
            serial,
            press.map(|(press_serial, _)| (press_serial, same_tree)),
            crate::input::pointer::client_button_held(),
            self.session_locked,
            window_allows,
        )
    }

    /// Constraint target for `surface`'s popup, in the coordinate space the returned geometry uses:
    /// the parent surface's window geometry, in parent local units. `None` when the parent is neither
    /// a mapped managed window, a mapped layer surface, nor a popup on one of those, in which case the
    /// unconstrained rectangle is the only safe answer.
    fn popup_target(
        &self,
        surface: &PopupSurface,
    ) -> Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>> {
        let parent = surface.get_parent_surface()?;
        if let Some(target) = self.layer_popup_target(&parent) {
            return Some(target);
        }
        let Some((id, origin)) = self.surface_origin_and_window(&parent) else {
            return self.nested_layer_popup_target(surface, &parent);
        };
        let stretch = self.window_stretch(id).unwrap_or((1.0, 1.0));
        Some(popup_target_bounds(self.work_area_of(id), origin, stretch))
    }

    /// Constraint target for a submenu: a popup whose parent is a popup in the popup tree of a
    /// layer-shell surface, at any depth. The layer target is stated in the root layer surface's
    /// coordinates, so it is shifted into the parent popup's window-geometry space, where the
    /// submenu's geometry is stated. `None` when the popup tree has no layer-shell root.
    fn nested_layer_popup_target(
        &self,
        surface: &PopupSurface,
        parent: &WlSurface,
    ) -> Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>> {
        let root = find_popup_root_surface(&PopupKind::Xdg(surface.clone())).ok()?;
        let layer = self.layer_popup_target(&root)?;
        let parent_origin = popup_window_origin(&root, (0, 0).into(), parent)?;
        Some(nested_popup_target_bounds(layer, parent_origin))
    }

    /// Constraint target for a popup whose parent is a layer-shell surface (panel, dock or tray menu):
    /// the whole output, in the layer surface's own coordinates. `None` when `parent` is not a mapped
    /// layer surface.
    fn layer_popup_target(
        &self,
        parent: &WlSurface,
    ) -> Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>> {
        let output = self.output_handle_of(parent);
        // `layer_geometry` reads the location only a fresh arrange sets. Arrange before taking the
        // layer map lock: it locks the same maps.
        self.arrange_layers_if_dirty();
        let map = layer_map_for_output(&output);
        let layer = map.layer_for_surface(parent, WindowSurfaceType::TOPLEVEL)?;
        let at = map.layer_geometry(layer)?.loc;
        let size = self.output_rect_of_handle(&output);
        Some(layer_popup_target_bounds((size.w, size.h), at))
    }

    /// Layout-logical window-geometry origin of `surface` and the window whose work area bounds it.
    /// The parent's own `set_window_geometry` offset is added, because xdg popup geometry is stated
    /// relative to that rectangle. A popup parent resolves through the root window's popup tree, the
    /// same offsets the scene draws with.
    fn surface_origin_and_window(
        &self,
        surface: &WlSurface,
    ) -> Option<(crate::model::WindowId, (f64, f64))> {
        if !surface.is_alive() {
            return None;
        }
        if let Some(id) = self.window_for_surface(surface) {
            let (sx, sy) = self.window_stretch(id).unwrap_or((1.0, 1.0));
            let (gx, gy) = xdg_window_geometry_offset(surface);
            let origin = self.client_origin(id)?;
            return Some((
                id,
                (origin.0 + f64::from(gx) * sx, origin.1 + f64::from(gy) * sy),
            ));
        }
        for (id, top) in &self.toplevels {
            let (sx, sy) = self.window_stretch(*id).unwrap_or((1.0, 1.0));
            let (rx, ry) = xdg_window_geometry_offset(top.wl_surface());
            for (popup, offset) in PopupManager::popups_for_surface(top.wl_surface()) {
                if popup.wl_surface() == surface {
                    let (gx, gy) = xdg_window_geometry_offset(surface);
                    let origin = self.client_origin(*id)?;
                    return Some((
                        *id,
                        (
                            origin.0 + (f64::from(rx) + f64::from(offset.x) + f64::from(gx)) * sx,
                            origin.1 + (f64::from(ry) + f64::from(offset.y) + f64::from(gy)) * sy,
                        ),
                    ));
                }
            }
        }
        None
    }
}

/// The surface-local origin of the window geometry the client declared, `(0, 0)` when it declared
/// none. xdg popup positions and constraint targets are both relative to this rectangle.
pub(crate) fn xdg_window_geometry_offset(surface: &WlSurface) -> (i32, i32) {
    with_states(surface, |states| {
        let mut cached = states
            .cached_state
            .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
        let current = cached.current();
        current
            .geometry
            .map_or((0, 0), |geometry| (geometry.loc.x, geometry.loc.y))
    })
}

/// True when `focus` is `toplevel` or a subsurface of it. Walking the surface parents proves the
/// tree without a window lookup, so a titlebar drag from a subsurface is still the same client.
fn surface_in_tree(toplevel: &WlSurface, focus: &WlSurface) -> bool {
    let mut current = Some(focus.clone());
    while let Some(surface) = current {
        // A destroyed subsurface has lost its user data; walking it would panic instead of
        // refusing a stale request.
        if !surface.is_alive() {
            return false;
        }
        if &surface == toplevel {
            return true;
        }
        current = get_parent(&surface);
    }
    false
}

/// A minimized window cannot be dragged and a fullscreen one draws no band, so neither may start a
/// client-driven grab. An already running grab owns the pointer until its release, so a second
/// request must not replace it. Every other mode (including maximized and snapped) keeps the old
/// behavior.
fn client_grab_window_allows(state: &State, id: crate::model::WindowId) -> bool {
    state.grab.is_none()
        && state
            .model
            .get(id)
            .is_some_and(|window| !window.minimized && !matches!(window.mode, Mode::Fullscreen))
}

/// The work area `work` as seen from a parent surface whose client origin is `origin`, divided by
/// the parent's presentation stretch. `work_area_of` is already in logical layout pixels (the output
/// scale is applied there); popup geometry is in parent-surface units, so only the stretch converts.
fn popup_target_bounds(
    work: crate::model::Rect,
    origin: (f64, f64),
    stretch: (f64, f64),
) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
    let sx = finite_scale(stretch.0);
    let sy = finite_scale(stretch.1);
    let left = ((f64::from(work.x) - origin.0) / sx).floor() as i32;
    let top = ((f64::from(work.y) - origin.1) / sy).floor() as i32;
    let right = ((f64::from(work.x.saturating_add(work.w)) - origin.0) / sx).ceil() as i32;
    let bottom = ((f64::from(work.y.saturating_add(work.h)) - origin.1) / sy).ceil() as i32;
    smithay::utils::Rectangle::new(
        (left, top).into(),
        (
            right.saturating_sub(left).max(0),
            bottom.saturating_sub(top).max(0),
        )
            .into(),
    )
}

/// The whole output `output` (width, height) as a constraint target for a popup whose layer-shell
/// parent sits at `at` in output coordinates. The parent's local origin is `at`, so the output's
/// top-left corner is `-at`.
fn layer_popup_target_bounds(
    output: (i32, i32),
    at: smithay::utils::Point<i32, smithay::utils::Logical>,
) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
    smithay::utils::Rectangle::new(
        (at.x.saturating_neg(), at.y.saturating_neg()).into(),
        (output.0.max(0), output.1.max(0)).into(),
    )
}

/// `layer`, a constraint target in the root layer surface's coordinates, re-expressed in the local
/// space of a nested popup whose window-geometry origin is `parent_origin` in those same coordinates.
fn nested_popup_target_bounds(
    layer: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    parent_origin: smithay::utils::Point<i32, smithay::utils::Logical>,
) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
    smithay::utils::Rectangle::new(
        (
            layer.loc.x.saturating_sub(parent_origin.x),
            layer.loc.y.saturating_sub(parent_origin.y),
        )
            .into(),
        layer.size,
    )
}

/// Window-geometry origin of the popup `target` in the popup tree under `surface`, where `origin` is
/// `surface`'s own window-geometry origin. A popup's origin is its parent's origin plus its offset from
/// the parent and its own window-geometry offset, the convention `surface_origin_and_window` uses.
fn popup_window_origin(
    surface: &WlSurface,
    origin: smithay::utils::Point<i32, smithay::utils::Logical>,
    target: &WlSurface,
) -> Option<smithay::utils::Point<i32, smithay::utils::Logical>> {
    for (popup, offset) in PopupManager::popups_for_surface(surface) {
        let child = popup.wl_surface();
        let (gx, gy) = xdg_window_geometry_offset(child);
        let child_origin: smithay::utils::Point<i32, smithay::utils::Logical> = (
            origin.x.saturating_add(offset.x).saturating_add(gx),
            origin.y.saturating_add(offset.y).saturating_add(gy),
        )
            .into();
        if child == target {
            return Some(child_origin);
        }
        if let Some(found) = popup_window_origin(child, child_origin, target) {
            return Some(found);
        }
    }
    None
}

fn finite_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// The popup rectangle for `positioner` after its client-supplied numbers are held to a range
/// where smithay's unchecked `i32` sums (anchor point plus offset plus size) cannot overflow, then
/// constrained to `target` when one is known.
fn popup_geometry(
    positioner: PositionerState,
    target: Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>>,
) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
    let positioner = bounded_positioner(positioner);
    match target {
        Some(target) => positioner.get_unconstrained_geometry(target),
        None => positioner.get_geometry(),
    }
}

fn bounded_positioner(mut positioner: PositionerState) -> PositionerState {
    const LIMIT: i32 = 1 << 20;
    let held = |value: i32| value.clamp(-LIMIT, LIMIT);
    positioner.offset = (held(positioner.offset.x), held(positioner.offset.y)).into();
    positioner.rect_size = (held(positioner.rect_size.w), held(positioner.rect_size.h)).into();
    positioner.anchor_rect = smithay::utils::Rectangle::new(
        (
            held(positioner.anchor_rect.loc.x),
            held(positioner.anchor_rect.loc.y),
        )
            .into(),
        (
            held(positioner.anchor_rect.size.w),
            held(positioner.anchor_rect.size.h),
        )
            .into(),
    );
    positioner
}

#[cfg(test)]
mod layer_surface_cap_tests {
    use super::{MAX_LAYER_SURFACES_PER_CLIENT, layer_surface_over_cap};

    #[test]
    fn surface_over_cap_is_refused_only_at_the_limit() {
        assert!(!layer_surface_over_cap(0));
        assert!(!layer_surface_over_cap(MAX_LAYER_SURFACES_PER_CLIENT - 1));
        assert!(layer_surface_over_cap(MAX_LAYER_SURFACES_PER_CLIENT));
        assert!(layer_surface_over_cap(usize::MAX));
    }

    #[test]
    fn toplevel_over_cap_is_refused_only_at_the_limit() {
        use super::{MAX_TOPLEVELS_PER_CLIENT, toplevel_over_cap};
        assert!(!toplevel_over_cap(0));
        assert!(!toplevel_over_cap(MAX_TOPLEVELS_PER_CLIENT - 1));
        assert!(toplevel_over_cap(MAX_TOPLEVELS_PER_CLIENT));
    }
}

#[cfg(test)]
mod fullscreen_output_tests {
    use super::resolve_fullscreen_output;

    fn live() -> Vec<String> {
        vec!["DP-1".to_owned(), "HDMI-A-1".to_owned()]
    }

    /// No output named (the shortcut path and clients passing NULL): the window's own output wins.
    #[test]
    fn missing_output_falls_back_to_window_output() {
        assert_eq!(resolve_fullscreen_output(None, &live()), None);
    }

    /// A game naming a live monitor gets that monitor, not the window's current one.
    #[test]
    fn live_named_output_is_honoured() {
        assert_eq!(
            resolve_fullscreen_output(Some("HDMI-A-1"), &live()),
            Some("HDMI-A-1")
        );
    }

    /// A stale or unplugged output name is ignored rather than guessed at.
    #[test]
    fn unknown_output_falls_back_to_window_output() {
        assert_eq!(resolve_fullscreen_output(Some("DP-9"), &live()), None);
        assert_eq!(resolve_fullscreen_output(Some("DP-1"), &[]), None);
    }

    /// A fullscreen window moved to another output is covered again there; on its own output a
    /// fullscreen toggle releases it, and an unrecorded owner keeps the old release meaning.
    #[test]
    fn fullscreen_on_another_output_is_relocated_not_released() {
        use super::{Mode, fullscreen_relocates};
        assert!(fullscreen_relocates(
            Mode::Fullscreen,
            Some("DP-1"),
            "eDP-1"
        ));
        assert!(!fullscreen_relocates(
            Mode::Fullscreen,
            Some("DP-1"),
            "DP-1"
        ));
        assert!(!fullscreen_relocates(Mode::Fullscreen, None, "eDP-1"));
        assert!(!fullscreen_relocates(Mode::Normal, Some("DP-1"), "eDP-1"));
        assert!(!fullscreen_relocates(
            Mode::Maximized,
            Some("DP-1"),
            "eDP-1"
        ));
    }

    /// A maximized window whose work area is on another output is laid out again on its own output.
    #[test]
    fn maximized_on_another_output_is_relaid_not_restored() {
        use super::{Mode, maximized_relocates};
        assert!(maximized_relocates(Mode::Maximized, Some("DP-1"), "eDP-1"));
        assert!(!maximized_relocates(
            Mode::Maximized,
            Some("eDP-1"),
            "eDP-1"
        ));
        assert!(!maximized_relocates(Mode::Maximized, None, "eDP-1"));
        assert!(!maximized_relocates(Mode::Normal, Some("DP-1"), "eDP-1"));
        assert!(!maximized_relocates(
            Mode::Fullscreen,
            Some("DP-1"),
            "eDP-1"
        ));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn layer_arrange_runs_only_when_a_committed_input_moves() {
        use super::{Anchor, ExclusiveZone, LayerArrangeInputs};
        let panel = LayerArrangeInputs {
            size: (0, 32),
            anchor: Anchor::TOP,
            exclusive_zone: ExclusiveZone::Exclusive(32),
            margin: (0, 0, 0, 0),
        };
        let mut last = None;
        assert!(panel.replace_last(&mut last), "first commit arranges");
        assert!(
            !panel.replace_last(&mut last),
            "an unchanged commit skips the arrange"
        );
        let released = LayerArrangeInputs {
            exclusive_zone: ExclusiveZone::Neutral,
            ..panel
        };
        assert!(
            released.replace_last(&mut last),
            "a released zone re-arranges"
        );
    }

    #[test]
    fn eager_import_only_when_an_existing_buffer_changes_geometry() {
        use super::reimports_on_resize;
        // First buffer: no earlier import to go stale.
        assert!(!reimports_on_resize(None, Some((10, 31, 1))));
        // Same geometry: the normal render-time import is correct.
        assert!(!reimports_on_resize(Some((32, 31, 1)), Some((32, 31, 1))));
        // Shrink or grow: earlier damage is wider or narrower than this buffer.
        assert!(reimports_on_resize(Some((32, 31, 1)), Some((10, 31, 1))));
        assert!(reimports_on_resize(Some((10, 31, 1)), Some((32, 31, 1))));
        // Scale change alone also changes the texture mapping.
        assert!(reimports_on_resize(Some((32, 31, 1)), Some((32, 31, 2))));
        // Buffer removed: nothing to import.
        assert!(!reimports_on_resize(Some((32, 31, 1)), None));
    }

    use super::model_edges;
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge as E;

    /// Every edge the protocol can name reaches the matching model flag, including corners.
    #[test]
    fn protocol_edges_map_to_model_edges() {
        let left = model_edges(E::Left).expect("left resizes");
        assert!(left.left && !left.right && !left.top && !left.bottom);

        let bottom_right = model_edges(E::BottomRight).expect("corner resizes");
        assert!(bottom_right.right && bottom_right.bottom);
        assert!(!bottom_right.left && !bottom_right.top);

        let top_left = model_edges(E::TopLeft).expect("corner resizes");
        assert!(top_left.left && top_left.top);
        assert!(!top_left.right && !top_left.bottom);
    }

    /// A request naming no edge is not a resize, so no grab is started.
    #[test]
    fn a_none_edge_is_not_a_resize() {
        assert!(model_edges(E::None).is_none());
    }

    /// The popup gate stops a creation burst at the bound while ordinary menus still fit.
    #[test]
    fn popup_burst_cannot_grow_tracked_set_past_bound() {
        use super::{MAX_POPUPS_PER_SURFACE, popup_budget_allows};
        let mut tracked = 0;
        for _ in 0..MAX_POPUPS_PER_SURFACE * 4 {
            if popup_budget_allows(tracked) {
                tracked += 1;
            }
        }
        assert_eq!(tracked, MAX_POPUPS_PER_SURFACE);
        assert!(!popup_budget_allows(tracked));
        // A menu and its submenu are far inside the budget and remain tracked.
        assert!(popup_budget_allows(1));
        assert!(popup_budget_allows(3));
    }

    use super::{
        CommitPixels, children_changed, classify_commit, constraint_region_changed,
        constraint_region_fingerprint, exchange_children, region_facts, transform_id,
    };
    use crate::state::{InvalidationKind, InvalidationReason};
    use smithay::reexports::wayland_server::backend::ObjectId;
    use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
    use smithay::wayland::compositor::RegionAttributes;

    /// A commit is never automatically a shell change; each kind of actual work stops at
    /// its narrowest category.
    #[test]
    fn frame_only_commit_is_callback_debt_on_tty_and_a_paint_when_nested() {
        use super::{commit_needs_invalidation, tty_frame_callback_only};
        let frame = (
            InvalidationKind::CursorOnly,
            InvalidationReason::FrameCallback,
        );
        assert!(tty_frame_callback_only(frame.1, false));
        assert!(!tty_frame_callback_only(frame.1, true));
        assert!(!tty_frame_callback_only(
            InvalidationReason::BufferOrDamage,
            false
        ));
        assert!(commit_needs_invalidation(frame.0, frame.1, true));
        let content = (
            InvalidationKind::SurfaceLocalPixels,
            InvalidationReason::BufferOrDamage,
        );
        assert!(commit_needs_invalidation(content.0, content.1, false));
        assert!(!commit_needs_invalidation(
            InvalidationKind::NoDamage,
            InvalidationReason::NoOp,
            true
        ));
    }

    use super::{SurfaceFacts, facts_change};

    fn facts(delta: (i32, i32), location: Option<(i32, i32)>) -> SurfaceFacts {
        SurfaceFacts {
            delta,
            location,
            ..Default::default()
        }
    }

    #[test]
    fn unchanged_surface_facts_are_no_work() {
        let steady = facts((0, 0), None);
        assert_eq!(facts_change(&steady, &steady.clone()), (false, false));
    }

    #[test]
    fn subsurface_move_is_tree_work_not_state() {
        let before = facts((0, 0), Some((0, 0)));
        let after = facts((0, 0), Some((5, 5)));
        assert_eq!(facts_change(&before, &after), (true, false));
    }

    #[test]
    fn buffer_offset_region_or_transform_change_is_state_work() {
        let base = facts((0, 0), None);
        assert_eq!(facts_change(&base, &facts((3, 0), None)), (false, true));
        let opaque = SurfaceFacts {
            opaque: Some(vec![(0, 0, 0, 100, 100)]),
            ..base.clone()
        };
        assert_eq!(facts_change(&base, &opaque), (false, true));
        let rotated = SurfaceFacts {
            transform: 1,
            ..base.clone()
        };
        assert_eq!(facts_change(&base, &rotated), (false, true));
    }

    /// An opaque undecorated client that attaches and damages every frame: each commit with an
    /// unchanged surface state must reach the invalidation as its own pixels, never as state work
    /// (which takes the full scene build and bars the game fast path).
    #[test]
    fn attach_every_frame_opaque_client_classifies_as_own_pixels() {
        let steady = facts((0, 0), None);
        let mut previous = steady.clone();
        for _frame in 0..120 {
            let (moved, state_changed) = facts_change(&previous, &steady);
            previous = steady.clone();
            let work = CommitPixels {
                content: true,
                frame: true,
                children: moved,
                state: state_changed,
                damage: CommitDamage::Rect((0, 0, 640, 360)),
            };
            assert_eq!(
                classify_commit(work, false, false, false),
                (
                    InvalidationKind::SurfaceLocalPixels,
                    InvalidationReason::BufferOrDamage
                )
            );
        }
    }

    #[test]
    fn commit_work_maps_to_its_own_invalidation() {
        let none = CommitPixels::default();
        assert_eq!(
            classify_commit(none, false, false, false),
            (InvalidationKind::NoDamage, InvalidationReason::NoOp)
        );
        let content = CommitPixels {
            content: true,
            ..Default::default()
        };
        assert_eq!(
            classify_commit(content, false, false, false),
            (
                InvalidationKind::SurfaceLocalPixels,
                InvalidationReason::BufferOrDamage
            )
        );
        let frame = CommitPixels {
            frame: true,
            ..Default::default()
        };
        assert_eq!(
            classify_commit(frame, false, false, false),
            (
                InvalidationKind::CursorOnly,
                InvalidationReason::FrameCallback
            )
        );
        let children = CommitPixels {
            children: true,
            ..Default::default()
        };
        assert_eq!(
            classify_commit(children, false, false, false),
            (
                InvalidationKind::Geometry,
                InvalidationReason::SubsurfaceSync
            )
        );
        let state = CommitPixels {
            state: true,
            ..Default::default()
        };
        assert_eq!(
            classify_commit(state, false, false, false),
            (
                InvalidationKind::Geometry,
                InvalidationReason::ProtocolState
            )
        );
        // A resize keeps the scene scope (Geometry) so pixels outside the new window rect are
        // repainted, but it must not set the mirror: the reason is GeometryChange, not a
        // protocol-state or buffer invalidation.
        assert_eq!(
            classify_commit(content, false, false, true),
            (
                InvalidationKind::Geometry,
                InvalidationReason::GeometryChange
            )
        );
        // A cursor image is cursor-only even when a resize also committed a new buffer.
        assert_eq!(
            classify_commit(content, true, false, true),
            (
                InvalidationKind::CursorOnly,
                InvalidationReason::CursorImage
            )
        );
    }

    /// Empty damage is not an empty commit: a buffer with no damage is a full reupload
    /// (Firefox/Chromium/Steam), and a callback-only or region-only commit still owes work.
    #[test]
    fn meaningful_commits_with_empty_damage_are_not_dropped() {
        let buffer_only = CommitPixels {
            content: true,
            ..Default::default()
        };
        assert!(buffer_only.visible());
        assert_ne!(
            classify_commit(buffer_only, false, false, false).0,
            InvalidationKind::NoDamage
        );
        let callback_only = CommitPixels {
            frame: true,
            ..Default::default()
        };
        assert_ne!(
            classify_commit(callback_only, false, false, false).1,
            InvalidationReason::NoOp
        );
        let region_only = CommitPixels {
            state: true,
            ..Default::default()
        };
        assert_ne!(
            classify_commit(region_only, false, false, false).1,
            InvalidationReason::NoOp
        );
        let subsurface_position_only = CommitPixels {
            children: true,
            ..Default::default()
        };
        assert_ne!(
            classify_commit(subsurface_position_only, false, false, false).1,
            InvalidationReason::NoOp
        );
        assert!(!CommitPixels::default().visible());
    }

    /// `None` means the whole surface is live; an empty region means no pixels or no input.
    #[test]
    fn region_fingerprint_keeps_none_distinct_from_empty() {
        assert_eq!(region_facts(None), None);
        assert_eq!(
            region_facts(Some(&RegionAttributes::default())),
            Some(Vec::new())
        );
    }

    /// A constraint region change re-clamps, but a first sight does not: creation already applied
    /// it. `None` (whole surface) and an empty region stay different states.
    #[test]
    fn constraint_region_change_keeps_none_distinct_from_empty() {
        let whole = constraint_region_fingerprint(None);
        let empty = constraint_region_fingerprint(Some(&RegionAttributes::default()));
        assert_ne!(whole, empty);
        assert!(!constraint_region_changed(None, &whole));
        assert!(!constraint_region_changed(Some(&whole), &whole));
        assert!(constraint_region_changed(Some(&whole), &empty));
        assert!(constraint_region_changed(Some(&empty), &whole));
    }

    /// A surface first seen as an ancestor has no child list recorded; treating that as a
    /// tree change would repaint once for every subsurface tree on the first commit.
    #[test]
    fn unseen_child_list_is_not_a_tree_change() {
        let one = vec![ObjectId::null()];
        assert!(!children_changed(None, &one));
        assert!(!children_changed(Some(&one), &one));
        assert!(children_changed(Some(&one), &[]));
    }

    /// The pooled list preserves exact tree order and reuses both buffers after warm-up.
    #[test]
    fn pooled_children_keep_order_and_reuse_allocation() {
        let mut scratch: Vec<u32> = Vec::new();
        let mut recorded = None;
        let mut warm = None;
        for round in 0..3u32 {
            scratch.clear();
            scratch.extend([30 + round, 10 + round, 20 + round]);
            assert_eq!(exchange_children(&mut scratch, &mut recorded), round != 0);
            assert_eq!(
                recorded.as_ref().unwrap().as_slice(),
                &[30 + round, 10 + round, 20 + round]
            );
            let capacity = (scratch.capacity(), recorded.as_ref().unwrap().capacity());
            if round == 1 {
                warm = Some(capacity);
            } else if round == 2 {
                assert_eq!(Some(capacity), warm);
            }
        }
    }

    #[test]
    fn transform_fingerprint_is_stable_and_distinct() {
        assert_eq!(
            transform_id(WlTransform::Normal),
            transform_id(WlTransform::Normal)
        );
        assert_ne!(
            transform_id(WlTransform::Normal),
            transform_id(WlTransform::_90)
        );
        assert_ne!(
            transform_id(WlTransform::_90),
            transform_id(WlTransform::Flipped90)
        );
    }

    /// Hidden and offscreen windows carry no visible work: their video and animation commits
    /// must not rebuild the scene, and their frame callbacks are not answered while hidden.
    #[test]
    fn hidden_surface_commit_is_no_damage() {
        let content = CommitPixels {
            content: true,
            frame: true,
            children: true,
            state: true,
            damage: CommitDamage::Empty,
        };
        assert_eq!(
            classify_commit(content, false, true, true),
            (InvalidationKind::NoDamage, InvalidationReason::Hidden)
        );
    }

    use super::{
        CommitDamage, layer_popup_target_bounds, nested_popup_target_bounds, popup_geometry,
        popup_target_bounds,
    };
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_positioner::{
        Anchor, ConstraintAdjustment, Gravity,
    };
    use smithay::utils::Rectangle;
    use smithay::wayland::shell::xdg::PositionerState;

    /// A menu anchored to the parent's bottom-right corner, flush with `anchor_rect`.
    fn anchored_bottom_right(adjustment: ConstraintAdjustment) -> PositionerState {
        PositionerState {
            rect_size: (100, 100).into(),
            anchor_rect: Rectangle::new((0, 0).into(), (1000, 1000).into()),
            anchor_edges: Anchor::BottomRight,
            gravity: Gravity::BottomRight,
            constraint_adjustment: adjustment,
            ..Default::default()
        }
    }

    #[test]
    fn popup_target_is_the_work_area_from_the_parent_origin() {
        let target = popup_target_bounds(
            crate::model::Rect::new(0, 0, 1920, 1080),
            (100.0, 60.0),
            (1.0, 1.0),
        );
        assert_eq!(
            target,
            Rectangle::new((-100, -60).into(), (1920, 1080).into())
        );
    }

    #[test]
    fn layer_popup_target_is_the_output_in_layer_coordinates() {
        // A bottom panel 40px tall on a 1920x1080 output: its origin is (0, 1040).
        let target = layer_popup_target_bounds((1920, 1080), (0, 1040).into());
        assert_eq!(
            target,
            Rectangle::new((0, -1040).into(), (1920, 1080).into())
        );
    }

    #[test]
    fn nested_popup_target_shifts_the_layer_output_into_the_parent_popup() {
        // Output target (0, -1040) in the panel's space; a submenu whose parent popup has its
        // window-geometry origin at (200, 300) in that space sees the output corner 200px left
        // and 1340px above its own origin.
        let layer = layer_popup_target_bounds((1920, 1080), (0, 1040).into());
        let target = nested_popup_target_bounds(layer, (200, 300).into());
        assert_eq!(
            target,
            Rectangle::new((-200, -1340).into(), (1920, 1080).into())
        );
    }

    #[test]
    fn popup_target_follows_the_parent_stretch() {
        let target = popup_target_bounds(
            crate::model::Rect::new(0, 0, 2000, 1000),
            (300.0, 100.0),
            (2.0, 2.0),
        );
        assert_eq!(
            target,
            Rectangle::new((-150, -50).into(), (1000, 500).into())
        );
    }

    #[test]
    fn popup_flips_each_edge_when_the_positioner_allows_it() {
        // The flipped popup fits: the target reaches 500px left/above the anchor rectangle.
        let target = Rectangle::new((-500, -500).into(), (1550, 1550).into());
        let geometry = popup_geometry(
            anchored_bottom_right(ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY),
            Some(target),
        );
        assert_eq!(
            geometry,
            Rectangle::new((-100, -100).into(), (100, 100).into())
        );
    }

    #[test]
    fn popup_slides_each_edge_when_flipping_is_forbidden() {
        // No flip: the popup keeps its anchor and slides back inside the 1050px target.
        let target = Rectangle::new((0, 0).into(), (1050, 1050).into());
        let geometry = popup_geometry(
            anchored_bottom_right(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY),
            Some(target),
        );
        assert_eq!(
            geometry,
            Rectangle::new((950, 950).into(), (100, 100).into())
        );
    }

    #[test]
    fn an_unknown_parent_keeps_the_unconstrained_geometry() {
        let geometry = popup_geometry(anchored_bottom_right(ConstraintAdjustment::empty()), None);
        assert_eq!(
            geometry,
            Rectangle::new((1000, 1000).into(), (100, 100).into())
        );
    }
}

#[cfg(test)]
mod commit_damage_mapping_tests {
    use super::{CommitDamage, Damage, damage_as_surface};
    use smithay::utils::{Buffer, Logical, Rectangle};

    #[test]
    fn surface_damage_maps_directly() {
        let damage = Damage::Surface(Rectangle::<i32, Logical>::new(
            (4, 6).into(),
            (10, 12).into(),
        ));
        assert_eq!(
            damage_as_surface(&damage, false),
            CommitDamage::Rect((4, 6, 10, 12))
        );
    }

    #[test]
    fn buffer_damage_maps_only_when_unscaled() {
        let damage = Damage::Buffer(Rectangle::<i32, Buffer>::new((2, 3).into(), (8, 9).into()));
        assert_eq!(
            damage_as_surface(&damage, true),
            CommitDamage::Rect((2, 3, 8, 9))
        );
        assert_eq!(damage_as_surface(&damage, false), CommitDamage::Unknown);
    }

    #[test]
    fn empty_rect_is_unknown_not_a_zero_area_skip() {
        let damage = Damage::Surface(Rectangle::<i32, Logical>::new((0, 0).into(), (0, 5).into()));
        assert_eq!(damage_as_surface(&damage, true), CommitDamage::Unknown);
    }
}
