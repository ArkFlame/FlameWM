//! Compositor-state mirror: builds the engine's read snapshot and pushes settings into the model.

use super::*;

pub(super) fn toplevel_metadata(state: &State, id: WindowId) -> (String, String) {
    if let Some(top) = state.toplevel(id) {
        return compositor::with_states(top.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .map(|data| {
                    let data = data
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (
                        data.title.clone().unwrap_or_default(),
                        data.app_id.clone().unwrap_or_default(),
                    )
                })
                .unwrap_or_default()
        });
    }
    state
        .x11
        .iter()
        .find(|(wid, _)| *wid == id)
        .map(|(_, window)| (window.title(), window.class()))
        .unwrap_or_default()
}

/// Minutes after local midnight for the Night Shift schedule.
pub(super) fn now_minutes() -> u32 {
    use chrono::{Local, Timelike};
    let now = Local::now();
    now.hour() * 60 + now.minute()
}

pub(super) fn to_api_rect(rect: crate::model::Rect) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        width: rect.w,
        height: rect.h,
    }
}

/// Reads the compositor state into the engine's mirror.
///
/// `workspace_revision` is passed in (not derived) so the engine can advance it when the topology
/// or the visible workspace moves; deriving it here would make the value depend on the observation
/// point instead of the change.
pub(super) fn build_mirror(state: &State, workspace_revision: u64) -> Mirror {
    let focused = state.focused;
    let windows = state
        .model
        .managed()
        .iter()
        .map(|window| {
            let (title, app_id) = toplevel_metadata(state, window.id);
            let minimized = window.minimized;
            let window_state = match (minimized, window.mode) {
                (true, _) => WindowState::Minimized,
                (false, WindowMode::Maximized) => WindowState::Maximized,
                (false, WindowMode::Fullscreen) => WindowState::Fullscreen,
                (false, WindowMode::Normal | WindowMode::Snapped(_)) => WindowState::Normal,
            };
            WindowSnapshot {
                reference: WindowRef {
                    id: window.id,
                    generation: 1,
                },
                title,
                app_id: DesktopAppId::new(app_id),
                outer_geometry: to_api_rect(window.frame()),
                restore_geometry: to_api_rect(window.restore),
                state: window_state,
                sticky: false,
                focused: focused == Some(window.id),
                workspace: WorkspaceRef {
                    index: window.workspace as i32,
                    revision: 1,
                },
                output: WaylandDesktop::output_id(),
                state_generation: 1,
                unresponsive: false,
                skip_taskbar: false,
                attention: false,
            }
        })
        .collect();
    let pointer = (state.pointer.x as i32, state.pointer.y as i32);
    Mirror {
        windows,
        output: to_api_rect(state.output_rect()),
        work_area: to_api_rect(state.work_area()),
        workspace_count: state.model.workspace_count(),
        active_workspace: state.model.current_workspace(),
        workspace_revision,
        pointer,
        session_locked: state.session_locked,
    }
}

impl Service {
    /// Refreshes the mirror from `state` and reports whether it changed.
    ///
    /// The workspace revision advances here, in the same place the visible workspace and the
    /// topology are observed: a switch, a count change, or a plan that moves windows between
    /// workspaces is an announcement the pager must receive, so the revision is part of the mirror
    /// comparison instead of a value a reader derives on demand.
    pub(super) fn sync(&self, state: &State) -> bool {
        // Compare the two workspace fields the revision tracks without cloning every window
        // snapshot, and patch the revision into the one built mirror instead of building twice.
        let mut next = build_mirror(state, self.workspace_revision.get());
        let workspace_moved = {
            let previous = self.mirror.borrow();
            previous.workspace_count != next.workspace_count
                || previous.active_workspace != next.active_workspace
        };
        if workspace_moved {
            let revision = self.workspace_revision.get() + 1;
            self.workspace_revision.set(revision);
            // `workspace_revision` is the only mirror field derived from the previous mirror;
            // everything else was built from the same state above.
            next.workspace_revision = revision;
        }
        let changed = *self.mirror.borrow() != next;
        if changed {
            *self.mirror.borrow_mut() = next;
            self.publish_pending.set(true);
        }
        changed
    }

    /// Pushes `titlebars` and `windowMargin` from the committed settings into the model.
    ///
    /// The values are read the way X11 `live_settings` reads them: a missing or ill-typed value
    /// keeps the product default, so a hand-edited file cannot put the model in an odd state.
    pub(super) fn sync_chrome_settings(&self, state: &mut State) {
        let snapshot = self.host.borrow().settings_snapshot();
        let (titlebars, window_margin) = chrome_settings(&snapshot);
        if state.model.titlebars() != titlebars || state.model.window_margin() != window_margin {
            state.model.configure(titlebars, window_margin);
            state.request_redraw();
        }
        let (edge_snap, edge_px) = edge_snap_settings(&snapshot);
        state.show_content_while_dragging = show_content_while_dragging(&snapshot);
        state.snap_preview_enabled = snap_preview_enabled(&snapshot);
        // The titlebar font re-resolves only when `fontFamily` actually changes, so this stays cheap per sync.
        if crate::font::set_family(font_family(&snapshot).as_deref()) {
            crate::font::warm();
            state.request_redraw();
        }
        state.colour_filter = colour_filter(&snapshot);
        state.zoom_level = zoom_level(&snapshot);
        state.zoom_follow = zoom_follow_mode(&snapshot);
        state.zoom_origin = None;
        // Fullscreen fit is re-read on every sync; a change repaints the fitted windows at once.
        let fullscreen_scaling = flamewm_api::settings::fullscreen_scaling(&snapshot);
        if state.fullscreen_scaling != fullscreen_scaling {
            state.fullscreen_scaling = fullscreen_scaling;
            state.request_redraw();
        }
        // Idle display-off is re-read on every sync, so an edit takes effect without a restart.
        let idle_after = flamewm_wm_wayland::output_power::idle_off_after(
            flamewm_api::settings::idle_display_off_minutes(&snapshot),
        );
        if state.idle_off_after != idle_after {
            state.idle_off_after = idle_after;
            // A running timer keeps its old deadline. Drop it so the new period is measured from the last input.
            if let Some(token) = state.idle_timer.take() {
                state.loop_handle.remove(token);
            }
            // The timer is only armed on the DRM backend; `arm_idle_timer` is drm-gated.
            #[cfg(feature = "drm")]
            state.arm_idle_timer();
        }
        let dock = flamewm_window_core::dock_reserve::dock_reserve_from_snapshot(&snapshot);
        if state.dock_reserve != dock {
            state.dock_reserve = dock;
            state.reflow_if_work_area_changed();
        }
        if state.model.edge_snap() != (edge_snap, edge_px) {
            state.model.configure_edge_snap(edge_snap, edge_px);
        }
        // The window outline comes from the same shared owner X11 reads, so both backends show one
        // `windowOutlineColor` / `windowOutlineOpacity` / `outlines` ring style.
        // Light titlebar material and its ink follow the same `appearance` the other surfaces use.
        // Cached bars bake both in, so an appearance change drops them.
        let appearance = flamewm_ui_core::glass::appearance_from_settings(&snapshot);
        let fill = flamewm_ui_core::surface::titlebar_fill(&snapshot);
        let blur = flamewm_ui_core::surface::surface_blur_percent(&snapshot);
        // The Dock's own material (taskbar role), which sets its backdrop; read as the shell does.
        let (dock_opacity, dock_blur) = flamewm_ui_core::surface::dock_backdrop_percents(&snapshot);
        if crate::render::set_dock_material(crate::render::DockMaterial {
            opacity: dock_opacity,
            blur: dock_blur,
        }) {
            state.request_redraw();
        }
        let light_changed = crate::render::set_titlebar_light(appearance.light);
        // `titlebarButtonStyle` is hot-reloaded: a change drops the cached bars so the plates repaint.
        let shape_changed = crate::render::set_titlebar_button_shape(
            flamewm_ui_core::surface::titlebar_button_shape(&snapshot),
        );
        let fill_changed = crate::render::set_glass_fill(
            fill.rgb,
            fill.alpha,
            blur,
            appearance.reduce_transparency,
        );
        if light_changed || fill_changed || shape_changed {
            state.decorations.borrow_mut().invalidate_bars();
            state.request_redraw();
        }
        // The snap preview borrows the desktop-selection accent, the same `accent` setting.
        if state
            .snap_preview
            .set_accent(flamewm_api::settings::accent_rgb(&snapshot))
        {
            state.request_redraw();
        }
        let stroke = flamewm_ui_core::surface::window_outline_stroke(&snapshot);
        let outline_changed =
            state
                .decorations
                .borrow_mut()
                .set_outline(stroke.rgb, stroke.alpha, stroke.width);
        if outline_changed {
            state.request_redraw();
        }
        // The workspace topology is a product decision persisted beside the settings file, and X11
        // already honours it. Adopting it here is what makes the pager's cells match the session
        // instead of a compiled-in default.
        if let Some(count) = self.host.borrow().workspace_count() {
            let moved = state.model.set_count(count);
            state.request_redraw();
            if moved {
                state.refocus();
            }
        }
        // Blue light filter: the compositor has no DRM gamma ramp through Smithay, so it paints the
        // shared amber veil instead. One comparison per turn keeps this off the paint path.
        let blue_light = resolve_at(
            flamewm_api::blue_light::BlueLightConfig::from_snapshot(
                &self.host.borrow().settings_snapshot(),
            ),
            now_minutes(),
        )
        .intensity;
        if state.blue_light_intensity != blue_light {
            state.blue_light_intensity = blue_light;
            state.request_redraw();
        }
    }
}
