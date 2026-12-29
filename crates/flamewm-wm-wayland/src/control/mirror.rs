//! Compositor-state mirror: builds the engine's read snapshot and pushes settings into the model.

use super::*;
use std::collections::HashMap;

/// Index of each X11 window in `State::x11`. The mirror touches every managed window, and the X11
/// side is a `Vec`, so a scan per window was quadratic in an XWayland-heavy session; one index
/// makes each lookup constant.
fn x11_index(state: &State) -> HashMap<WindowId, usize> {
    state
        .x11
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (*id, index))
        .collect()
}

pub(super) fn toplevel_metadata(
    state: &State,
    x11: &HashMap<WindowId, usize>,
    id: WindowId,
) -> (String, String) {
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
    x11.get(&id)
        .map(|index| &state.x11[*index].1)
        .map(|window| (window.title(), window.class()))
        .unwrap_or_default()
}

/// The local clock the Night Shift schedule resolves against: minute of day, day of year, UTC offset.
pub(super) fn local_clock() -> flamewm_api::blue_light::LocalClock {
    use chrono::{Datelike, Local, Timelike};
    let now = Local::now();
    flamewm_api::blue_light::LocalClock {
        minutes: now.hour() * 60 + now.minute(),
        day_of_year: now.ordinal(),
        utc_offset_minutes: now.offset().local_minus_utc() / 60,
    }
}

pub(super) fn to_api_rect(rect: crate::model::Rect) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        width: rect.w,
        height: rect.h,
    }
}

/// The snapshot state a window reports: minimized wins over its layout mode.
pub(super) fn window_state_of(minimized: bool, mode: WindowMode) -> WindowState {
    match (minimized, mode) {
        (true, _) => WindowState::Minimized,
        (false, WindowMode::Maximized) => WindowState::Maximized,
        (false, WindowMode::Fullscreen) => WindowState::Fullscreen,
        (false, WindowMode::Normal | WindowMode::Snapped(_)) => WindowState::Normal,
    }
}

/// How much of the mirror a comparison covers. `Structural` skips the fields that move during a
/// drag, a resize or a pointer motion (geometry, pointer). Titles and app ids are identity, not
/// motion: they are compared in both scopes so a late `app_id`/title reaches the shell at once
/// instead of waiting for a geometry change. Every field the shell uses to decide what is on
/// screen (window set, focus, state, workspace, output) is still compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MirrorScope {
    Full,
    Structural,
}

/// Compares the live state against `prev` without building or cloning a snapshot. `false` only
/// means a rebuild is needed; it never means the mirror changed.
pub(super) fn mirror_matches(
    prev: &Mirror,
    state: &State,
    x11: &HashMap<WindowId, usize>,
    catalog: &flamewm_applications::ApplicationCatalog,
    scope: MirrorScope,
) -> bool {
    let full = scope == MirrorScope::Full;
    let pointer = (state.pointer.x as i32, state.pointer.y as i32);
    let scalars = prev.panel_coordinate_scale_percent
        == (state.xwayland_client_scale() * 100.0).round() as u16
        && displays_match(&prev.outputs, state)
        && work_areas_match(state, &prev.outputs, &prev.work_areas)
        && prev.workspace_count == state.model.workspace_count()
        && prev.active_workspace == state.model.current_workspace()
        && prev.session_locked == state.session_locked
        && prev.output_brightness_revision == state.output_brightness.revision()
        && (!full || prev.pointer == pointer);
    if !scalars {
        return false;
    }
    let focused = state.focused;
    let fallback = WaylandDesktop::output_id();
    let managed = state.model.managed();
    managed.len() == prev.windows.len()
        && managed
            .iter()
            .zip(prev.windows.iter())
            .all(|(window, snap)| {
                snap.reference.id == window.id
                    && output_for_name(&prev.outputs, state.window_output_name(window.id))
                        .unwrap_or(&fallback)
                        == &snap.output
                    && snap.state == window_state_of(window.minimized, window.mode)
                    && snap.focused == (focused == Some(window.id))
                    && snap.workspace.index == window.workspace as i32
                    && snap.attention == window.urgent
                    && toplevel_metadata_matches(
                        state,
                        x11,
                        catalog,
                        window.id,
                        &snap.title,
                        snap.app_id.as_str(),
                    )
                    && (!full
                        || (snap.outer_geometry == to_api_rect(window.frame())
                            && snap.restore_geometry == to_api_rect(window.restore)))
            })
}

/// Whether the canonical app id of the live raw id `raw` equals the stored canonical `app_id`. It
/// borrows on the common path, so the per-turn mirror check usually allocates nothing.
fn live_app_id_matches(
    catalog: &flamewm_applications::ApplicationCatalog,
    raw: &str,
    app_id: &str,
) -> bool {
    catalog.window_app_id("", raw) == app_id
}

/// Non-allocating twin of `toplevel_metadata`: true when the live title and canonical app id equal
/// the given ones.
fn toplevel_metadata_matches(
    state: &State,
    x11: &HashMap<WindowId, usize>,
    catalog: &flamewm_applications::ApplicationCatalog,
    id: WindowId,
    title: &str,
    app_id: &str,
) -> bool {
    if let Some(top) = state.toplevel(id) {
        return compositor::with_states(top.wl_surface(), |states| {
            states.data_map.get::<XdgToplevelSurfaceData>().map_or(
                title.is_empty() && live_app_id_matches(catalog, "", app_id),
                |data| {
                    let data = data
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    data.title.as_deref().unwrap_or("") == title
                        && live_app_id_matches(
                            catalog,
                            data.app_id.as_deref().unwrap_or(""),
                            app_id,
                        )
                },
            )
        });
    }
    x11.get(&id).map_or(
        title.is_empty() && live_app_id_matches(catalog, "", app_id),
        |index| {
            let window = &state.x11[*index].1;
            window.title() == title && live_app_id_matches(catalog, &window.class(), app_id)
        },
    )
}

/// True when the focused window is a visible fullscreen client, i.e. something is presenting.
pub(super) fn fullscreen_presenting(state: &State) -> bool {
    let Some(focused) = state.focused else {
        return false;
    };
    state.model.managed().iter().any(|window| {
        window.id == focused && !window.minimized && matches!(window.mode, WindowMode::Fullscreen)
    })
}

/// What `sync` must do for one loop turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MirrorPlan {
    /// The snapshot already matches the state: nothing to build.
    Current,
    /// A fullscreen client is presenting and only fields that move with pointer or geometry differ.
    /// The snapshot stays as it is until a structural change or the presentation ends.
    Deferred,
    /// Something the shell reads changed: build once and publish.
    Rebuild,
}

/// Decides the sync action from the three comparison results. `structural` is only meaningful when
/// `presenting` is true and `full` is false.
pub(super) const fn mirror_plan(full: bool, presenting: bool, structural: bool) -> MirrorPlan {
    if full {
        MirrorPlan::Current
    } else if presenting && structural {
        MirrorPlan::Deferred
    } else {
        MirrorPlan::Rebuild
    }
}

/// Workspace actions target indices. Switching the visible workspace leaves
/// those indices intact, while changing the count invalidates them.
fn workspace_revision_after(revision: u64, old: (usize, usize), new: (usize, usize)) -> u64 {
    if old.0 == new.0 {
        revision
    } else {
        revision.wrapping_add(1).max(1)
    }
}

/// Invalidate publication even when a queued workspace plan has already
/// projected its result into the mirror before the compositor applied it.
pub(super) fn invalidate_mirror_generation(generation: &Cell<u64>, pending: &Cell<bool>) {
    generation.set(generation.get().wrapping_add(1));
    pending.set(true);
}

/// The title and canonical app id of window `id`. The matching `previous` snapshot gives its strings
/// up by move when the live metadata still equals them, so an unchanged name costs no allocation;
/// only a changed or new name is read from the compositor. The app id is canonicalised like X11's:
/// a window of a pinned application then carries the pinned launcher's id.
fn window_names(
    state: &State,
    x11: &HashMap<WindowId, usize>,
    catalog: &flamewm_applications::ApplicationCatalog,
    id: WindowId,
    previous: Option<&mut WindowSnapshot>,
) -> (String, DesktopAppId) {
    if let Some(previous) = previous.filter(|old| {
        old.reference.id == id
            && toplevel_metadata_matches(state, x11, catalog, id, &old.title, old.app_id.as_str())
    }) {
        return (
            std::mem::take(&mut previous.title),
            std::mem::take(&mut previous.app_id),
        );
    }
    let (title, raw_app_id) = toplevel_metadata(state, x11, id);
    let app_id = catalog.window_app_id("", &raw_app_id).into_owned();
    (title, DesktopAppId::new(app_id))
}

/// Reads the compositor state into the engine's mirror.
///
/// `workspace_revision` is passed in (not derived) so the engine can advance it when the topology
/// changes; deriving it here would make the value depend on the observation
/// point instead of the change. `recycled` is the previous window list, handed over by value so
/// unchanged titles and app ids move into the new snapshots instead of being read again.
pub(super) fn build_mirror(
    state: &State,
    catalog: &flamewm_applications::ApplicationCatalog,
    workspace_revision: u64,
    mut recycled: Vec<WindowSnapshot>,
) -> Mirror {
    let outputs = display_outputs(state);
    let work_areas = display_work_areas(state, &outputs);
    let focused = state.focused;
    let x11 = x11_index(state);
    let windows = state
        .model
        .managed()
        .iter()
        .enumerate()
        .map(|(index, window)| {
            // Managed order is stable between rebuilds, so the same index usually holds this window.
            let (title, app_id) =
                window_names(state, &x11, catalog, window.id, recycled.get_mut(index));
            let window_state = window_state_of(window.minimized, window.mode);
            WindowSnapshot {
                reference: WindowRef {
                    id: window.id,
                    generation: 1,
                },
                title,
                app_id,
                outer_geometry: to_api_rect(window.frame()),
                restore_geometry: to_api_rect(window.restore),
                state: window_state,
                sticky: false,
                focused: focused == Some(window.id),
                workspace: WorkspaceRef {
                    index: window.workspace as i32,
                    revision: 1,
                },
                output: output_for_name(&outputs, state.window_output_name(window.id))
                    .cloned()
                    .unwrap_or_else(WaylandDesktop::output_id),
                state_generation: 1,
                unresponsive: false,
                skip_taskbar: false,
                attention: window.urgent,
            }
        })
        .collect();
    let output_levels = output_levels(state, &outputs);
    let pointer = (state.pointer.x as i32, state.pointer.y as i32);
    Mirror {
        windows,
        connector_output_ids: state.drm_layout_initialized,
        panel_coordinate_scale_percent: (state.xwayland_client_scale() * 100.0).round() as u16,
        outputs,
        work_areas,
        display_revision: 1,
        workspace_count: state.model.workspace_count(),
        active_workspace: state.model.current_workspace(),
        workspace_revision,
        pointer,
        session_locked: state.session_locked,
        output_brightness_revision: state.output_brightness.revision(),
        output_levels,
    }
}

/// Brightness of every non-panel output, in layout order. The panel keeps the backlight snapshot.
fn output_levels(state: &State, outputs: &[OutputSnapshot]) -> Vec<OutputBrightnessLevel> {
    outputs
        .iter()
        .filter(|output| !flamewm_api::output_brightness::is_panel_connector(&output.connector))
        .map(|output| OutputBrightnessLevel {
            connector: output.connector.clone(),
            percent: state.output_brightness.level(&output.connector),
        })
        .collect()
}

/// Minimum gap between two stats of the workspace count file. Matches the output-scale bound, so a
/// count written by hand lands within this window, and a turn inside it costs no syscall.
const WORKSPACE_COUNT_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

impl Service {
    /// Refreshes the mirror from `state` and reports whether it was rebuilt (and so may have changed).
    ///
    /// The workspace revision advances here, in the same place the visible workspace and the
    /// topology are observed: a switch, a count change, or a plan that moves windows between
    /// workspaces is an announcement the pager must receive, so the revision is part of the mirror
    /// comparison instead of a value a reader derives on demand.
    pub(super) fn sync(&self, state: &State) -> bool {
        // Cheap, non-allocating checks first: `turn` and `after_dispatch` both call this, so an
        // unchanged mirror costs one scan and no build. While a fullscreen client presents, geometry
        // and pointer changes are deferred; identity changes still rebuild at once.
        let plan = {
            let x11 = x11_index(state);
            let previous = self.mirror.borrow();
            // A rejected queued plan can leave a projected revision in the
            // mirror even when its count matches the live model again.
            let revision_current = previous.workspace_revision == self.workspace_revision.get();
            let full = revision_current
                && mirror_matches(&previous, state, &x11, &self.catalog, MirrorScope::Full);
            let presenting = !full && fullscreen_presenting(state);
            let structural = revision_current
                && presenting
                && mirror_matches(
                    &previous,
                    state,
                    &x11,
                    &self.catalog,
                    MirrorScope::Structural,
                );
            mirror_plan(full, presenting, structural)
        };
        if plan != MirrorPlan::Rebuild {
            return false;
        }
        // The previous window list moves into the rebuild, so unchanged titles and app ids keep their
        // allocations. The list is empty until the rebuilt mirror is stored below.
        let recycled = std::mem::take(&mut self.mirror.borrow_mut().windows);
        // Compare the two workspace fields the revision tracks without cloning every window
        // snapshot, and patch the revision into the one built mirror instead of building twice.
        let mut next = build_mirror(
            state,
            &self.catalog,
            self.workspace_revision.get(),
            recycled,
        );
        {
            let previous = self.mirror.borrow();
            next.display_revision = if previous.outputs == next.outputs
                && previous.panel_coordinate_scale_percent == next.panel_coordinate_scale_percent
            {
                previous.display_revision
            } else {
                previous.display_revision.wrapping_add(1).max(1)
            };
        }
        let revision = {
            let previous = self.mirror.borrow();
            workspace_revision_after(
                self.workspace_revision.get(),
                (previous.workspace_count, previous.active_workspace),
                (next.workspace_count, next.active_workspace),
            )
        };
        self.workspace_revision.set(revision);
        next.workspace_revision = revision;
        // The cheap comparison above already found a difference. The field-by-field compare that
        // used to follow cannot see the old windows now (they moved into `next`), so the rebuilt
        // mirror is stored and the generation advances. The publish side compares the bus view itself
        // and emits nothing when it is identical.
        *self.mirror.borrow_mut() = next;
        invalidate_mirror_generation(&self.mirror_generation, &self.publish_pending);
        true
    }

    /// Arms one timer for the next Night Shift boundary. An idle Wayland loop has no timer of its
    /// own, so a scheduled window would otherwise flip only on the next input or bus wake. A new
    /// config replaces the pending timer; the timer re-arms itself from its callback.
    pub(super) fn arm_blue_light_wake(&self, state: &State) {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        if let Some(token) = self.blue_light_wake.take() {
            state.loop_handle.remove(token);
        }
        let Some(config) = self.blue_light_config.get() else {
            return;
        };
        let Some(delay) = flamewm_api::blue_light::refresh_delay(config, local_clock()) else {
            return;
        };
        let inserted =
            state
                .loop_handle
                .insert_source(Timer::from_duration(delay), |_, (), state| {
                    if let Some(service) = state.control.clone() {
                        service.blue_light_wake.set(None);
                        service.sync_chrome_settings(state);
                        service.arm_blue_light_wake(state);
                    }
                    TimeoutAction::Drop
                });
        match inserted {
            Ok(token) => self.blue_light_wake.set(Some(token)),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: blue light wake could not be armed: {error}"
            ),
        }
    }

    /// Pushes the settings-derived chrome into the model and the render caches.
    ///
    /// The chrome is applied only when `PlatformHost::settings_generation` moved, so an unchanged
    /// turn neither copies the settings map nor re-applies the chrome. The first sync always applies.
    /// The workspace count and the blue-light intensity stay outside the gate: the count is read from
    /// its own file (throttled, see `persisted_workspace_count`), and the blue-light schedule follows
    /// the time of day on every turn, using the config cached by the last applied sync.
    ///
    /// Returns whether a mirror input may have moved (the chrome was re-applied, or the count or the
    /// visible workspace changed), so the turn knows whether it owes a closing `sync`.
    pub(super) fn sync_chrome_settings(&self, state: &mut State) -> bool {
        let mut changed = false;
        let generation = self.host.borrow().settings_generation();
        if self.settings_sync_key.get() != Some(generation) {
            let snapshot = self.host.borrow().settings_snapshot();
            self.blue_light_config.set(Some(
                flamewm_api::blue_light::BlueLightConfig::from_snapshot(&snapshot),
            ));
            self.arm_blue_light_wake(state);
            Self::apply_chrome_settings(state, snapshot);
            self.settings_sync_key.set(Some(generation));
            changed = true;
        }
        // The workspace topology is a product decision persisted beside the settings file, and X11
        // already honours it. Adopting it here is what makes the pager's cells match the session
        // instead of a compiled-in default.
        if let Some(count) = self.persisted_workspace_count(state) {
            let before = state.model.workspace_count();
            let moved = state.model.set_count(count);
            // The count is read on every turn: repaint only when it really moved, not for an
            // unchanged file value.
            let count_moved = state.model.workspace_count() != before;
            if count_moved {
                state.request_redraw();
            }
            if moved {
                state.refocus();
            }
            changed |= count_moved || moved;
        }
        // Blue light filter: the compositor has no DRM gamma ramp through Smithay, so it paints the
        // shared amber veil instead. One comparison per turn keeps this off the paint path.
        if let Some(config) = self.blue_light_config.get() {
            let blue_light = flamewm_api::blue_light::resolve_at(config, local_clock()).intensity;
            if state.blue_light_intensity != blue_light {
                state.blue_light_intensity = blue_light;
                // The intensity is a lane of the DRM scene cache's veil stamp, so an
                // intensity-only change must bump the generation like the flat-glass flip
                // below; otherwise the generation-equal fast path would trust the stale veil.
                state.bump_stamp_generation();
                state.request_redraw();
            }
        }
        changed
    }

    /// The persisted workspace count to apply this turn, re-read only when the file's stamp moved.
    ///
    /// The stat runs at most once per `WORKSPACE_COUNT_CHECK_INTERVAL`. A turn inside that window
    /// applies nothing (`None`) and arms one timer for the window's end, which re-reads the file. The
    /// window must not re-apply the cached count: a plan applied this turn has already moved the model
    /// ahead of the last read, and a stale count would pull it back. The first call always stats.
    fn persisted_workspace_count(&self, state: &State) -> Option<usize> {
        let now = Instant::now();
        if let Some(last) = self.workspace_count_checked_at.get() {
            let since = now.duration_since(last);
            if since < WORKSPACE_COUNT_CHECK_INTERVAL {
                self.arm_workspace_count_recheck(
                    state,
                    WORKSPACE_COUNT_CHECK_INTERVAL.checked_sub(since).unwrap(),
                );
                return None;
            }
        }
        self.workspace_count_checked_at.set(Some(now));
        let stamp = std::fs::metadata(&self.workspace_count_path)
            .and_then(|meta| meta.modified())
            .ok();
        match self.workspace_count_cache.get() {
            Some((cached_stamp, count)) if cached_stamp == stamp => count,
            _ => {
                let count = self.host.borrow().workspace_count();
                self.workspace_count_cache.set(Some((stamp, count)));
                count
            }
        }
    }

    /// Arms the single timer that ends the count throttle window. A pending timer is kept, so a burst
    /// of turns arms at most one. The callback re-runs the chrome sync, which stats the file now that
    /// the window has ended, and closes the mirror if the count moved.
    fn arm_workspace_count_recheck(&self, state: &State, remaining: std::time::Duration) {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        if self.workspace_count_wake.get().is_some() {
            return;
        }
        let delay = remaining.max(std::time::Duration::from_millis(1));
        let inserted =
            state
                .loop_handle
                .insert_source(Timer::from_duration(delay), |_, (), state| {
                    if let Some(service) = state.control.clone() {
                        service.workspace_count_wake.set(None);
                        if service.sync_chrome_settings(state) {
                            service.sync(state);
                        }
                    }
                    TimeoutAction::Drop
                });
        match inserted {
            Ok(token) => self.workspace_count_wake.set(Some(token)),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-wayland: workspace count recheck could not be armed: {error}"
            ),
        }
    }

    /// Applies the settings-derived chrome for one committed settings snapshot.
    ///
    /// The values are read the way X11 `live_settings` reads them: a missing or ill-typed value
    /// keeps the product default, so a hand-edited file cannot put the model in an odd state.
    fn apply_chrome_settings(state: &mut State, snapshot: flamewm_api::settings::SettingsSnapshot) {
        let (titlebars, window_margin) = chrome_settings(&snapshot);
        if state.model.titlebars() != titlebars || state.model.window_margin() != window_margin {
            state.model.configure(titlebars, window_margin);
            state.request_redraw();
        }
        let (edge_snap, edge_px) = edge_snap_settings(&snapshot);
        state.show_content_while_dragging = show_content_while_dragging(&snapshot);
        state.focus_follows_mouse = focus_follows_mouse(&snapshot);
        state.snap_preview_enabled = snap_preview_enabled(&snapshot);
        state.switcher_all_workspaces = switcher_all_workspaces(&snapshot);
        state.apply_aids(crate::input::aids::Aids::from_snapshot(&snapshot));
        crate::state::transition::apply_settings(&snapshot);
        let cursor_theme = flamewm_api::settings::setting_text(&snapshot, "cursorTheme", "");
        let cursor_path = std::env::var("XCURSOR_PATH").unwrap_or_default();
        if state.cursors.sync_theme(&cursor_theme, &cursor_path) {
            state.request_cursor_paint();
            crate::cursor::refresh_fallback_theme(state.cursors.theme_name());
        }
        state.configure_cursor_size(flamewm_api::settings::cursor_size_px(&snapshot));
        // XWayland clients follow the same XSETTINGS table as the X11 session: theme, fonts, dark
        // preference and DPI. The cursor is the nominal setting, not a transient shake-to-locate size.
        let xsettings = crate::xwayland_xsettings::input_from_snapshot(
            &snapshot,
            state.cursors.theme_name(),
            flamewm_api::settings::cursor_size_px(&snapshot).clamp(8, 256),
        );
        state.xsettings.set_input(xsettings);
        state.sync_xwayland_client_scale();
        // The titlebar font re-resolves only when `fontFamily` actually changes, so this stays cheap per sync.
        if crate::font::set_family(font_family(&snapshot).as_deref()) {
            crate::font::warm();
            // Cached bars were rasterised with the previous family (or the bitmap fallback).
            state.decorations.borrow_mut().invalidate_bars();
            state.request_redraw();
        }
        // The Fonts page size, bold and shadow are baked into the cached titlebar pixels, so a change drops them.
        if crate::font::set_title_style(title_style(&snapshot)) {
            state.decorations.borrow_mut().invalidate_bars();
            state.request_redraw();
        }
        state.colour_filter = colour_filter(&snapshot);
        state.zoom_level = zoom_level(&snapshot);
        // Push follow holds the last origin across frames, and this runs on every bus turn. Only a
        // change of follow mode re-centres the magnifier; an unchanged mode keeps the held origin.
        let zoom_follow = zoom_follow_mode(&snapshot);
        if state.zoom_follow != zoom_follow {
            state.zoom_origin = None;
        }
        state.zoom_follow = zoom_follow;
        // Fullscreen fit is re-read on every sync; a change repaints the fitted windows at once.
        let fullscreen_scaling = flamewm_api::settings::fullscreen_scaling(&snapshot);
        if state.fullscreen_scaling != fullscreen_scaling {
            state.fullscreen_scaling = fullscreen_scaling;
            state.request_redraw();
        }
        // Idle display-off and auto-lock are re-read on every sync, so an edit takes effect without a restart.
        let idle_after = flamewm_wm_wayland::output_power::idle_off_after(
            flamewm_api::settings::idle_display_off_minutes(&snapshot),
        );
        let locked_off = flamewm_wm_wayland::output_power::idle_off_after(
            flamewm_api::settings::screensaver_display_off_minutes(&snapshot),
        );
        if state.locked_off_after != locked_off {
            state.locked_off_after = locked_off;
            crate::idle_notify::reschedule_idle_timer(state);
        }
        let lock_after = flamewm_wm_wayland::output_power::idle_lock_after(
            flamewm_api::settings::lock_timeout_minutes(&snapshot),
        );
        let idle_dim = flamewm_api::output_brightness::idle_dim_after(
            flamewm_api::settings::idle_dim_minutes(&snapshot),
        );
        if state.idle_off_after != idle_after
            || state.idle_lock_after != lock_after
            || state.idle_dim_after != idle_dim
        {
            state.idle_off_after = idle_after;
            state.idle_lock_after = lock_after;
            state.idle_dim_after = idle_dim;
            // Turning the dim off ends a dim already on: no input may come to restore it.
            if idle_dim.is_none() {
                state.set_idle_dim(false);
            }
            // A running timer keeps its old deadline. Drop it so the new period is measured from the last input.
            if let Some(token) = state.idle_timer.take() {
                state.loop_handle.remove(token);
            }
            // The timer is only armed on the DRM backend; `arm_idle_timer` is drm-gated.
            #[cfg(feature = "drm")]
            state.arm_idle_timer();
        }
        // `keyboardLayout` is re-read on every sync: an edit recompiles the seat keymap at once, so
        // typing follows the setting without a compositor restart (issue #143).
        let layout = crate::input::resolved_layout(&flamewm_api::settings::setting_text(
            &snapshot,
            "keyboardLayout",
            flamewm_api::settings::DEFAULT_KEYBOARD_LAYOUT,
        ))
        .to_owned();
        // A refused keymap keeps the live layout and is not recorded: the next settings change retries.
        if state.keyboard_layout != layout {
            match crate::input::apply_keyboard_layout(state, &layout) {
                Ok(()) => state.keyboard_layout = layout,
                Err(error) => flamewm_api::diag_eprintln!(
                    "flamewm-wayland: keyboardLayout={layout} not applied: {error}"
                ),
            }
        }
        // Key repeat follows `keyboardRepeatDelayMs` / `keyboardRepeatRate` the same way: a changed
        // pair is pushed to the seat once, in smithay's (rate, delay) order.
        let repeat = keyboard_repeat_from_snapshot(&snapshot);
        if let Some((rate, delay)) = repeat_change(state.keyboard_repeat, repeat) {
            if let Some(keyboard) = state.seat.get_keyboard() {
                keyboard.change_repeat_info(rate, delay);
            }
            state.keyboard_repeat = repeat;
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
        let flat_before = crate::render::glass_flat();
        let fill_changed = crate::render::set_glass_fill(
            fill.rgb,
            fill.alpha,
            blur,
            appearance.reduce_transparency,
        );
        if crate::render::glass_flat() != flat_before {
            state.bump_stamp_generation();
        }
        if light_changed || fill_changed || shape_changed {
            state.decorations.borrow_mut().invalidate_bars();
            state.request_redraw();
        }
        // Both compositor-drawn outlines follow the live shared accent.
        if state
            .desktop_marquee
            .set_accent(flamewm_api::settings::accent_rgb(&snapshot))
            && state.desktop_marquee.is_visible()
        {
            state.request_redraw();
        }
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
        // `windowShadows` is off by default. A change alters the cast of every floating window, so it
        // repaints the whole scene rather than a scoped region.
        let shadows = flamewm_api::settings::setting_bool(&snapshot, "windowShadows", false);
        if state.decorations.borrow_mut().set_window_shadows(shadows) {
            state.request_full_redraw();
        }
        // The launch icon beside the pointer. Off drops pending launches; a new animation applies to the
        // next launch and to the one on screen, which is repainted with the pointer.
        let feedback = flamewm_api::settings::setting_bool(&snapshot, "launchFeedback", true);
        let style = crate::launch_badge::Style::from_setting(&flamewm_api::settings::setting_text(
            &snapshot,
            "launchFeedbackAnimation",
            "none",
        ));
        if state.launch_badge.borrow_mut().configure(feedback, style) {
            state.request_cursor_paint();
        }
    }
}

/// `(delay_ms, rate)` from `keyboardRepeatDelayMs` and `keyboardRepeatRate`. The bounds are the
/// shared `flamewm_api::settings` ones the platform validator also uses, so a value from a newer
/// file stays in range.
pub(crate) fn keyboard_repeat_from_snapshot(
    snapshot: &flamewm_api::settings::SettingsSnapshot,
) -> (u16, u16) {
    use flamewm_api::settings::{
        KEYBOARD_REPEAT_DELAY_MS_MAX, KEYBOARD_REPEAT_DELAY_MS_MIN, KEYBOARD_REPEAT_RATE_MAX,
        KEYBOARD_REPEAT_RATE_MIN,
    };
    let (default_delay, default_rate) = crate::state::DEFAULT_KEYBOARD_REPEAT;
    let delay = flamewm_api::settings::setting_integer(
        snapshot,
        "keyboardRepeatDelayMs",
        i64::from(default_delay),
    )
    .clamp(
        i64::from(KEYBOARD_REPEAT_DELAY_MS_MIN),
        i64::from(KEYBOARD_REPEAT_DELAY_MS_MAX),
    );
    let rate = flamewm_api::settings::setting_integer(
        snapshot,
        "keyboardRepeatRate",
        i64::from(default_rate),
    )
    .clamp(
        i64::from(KEYBOARD_REPEAT_RATE_MIN),
        i64::from(KEYBOARD_REPEAT_RATE_MAX),
    );
    (
        u16::try_from(delay).unwrap_or(default_delay),
        u16::try_from(rate).unwrap_or(default_rate),
    )
}

/// smithay's `KeyboardHandle::change_repeat_info` takes `(rate, delay)`, the reverse of
/// `add_keyboard`'s `(delay, rate)`. Swapping them silently gives a 25 ms delay, so the order lives here.
pub(crate) fn repeat_info_args(delay_ms: u16, rate: u16) -> (i32, i32) {
    (i32::from(rate), i32::from(delay_ms))
}

/// The `change_repeat_info` arguments when `wanted` differs from the `cached` pair, else `None`.
pub(crate) fn repeat_change(cached: (u16, u16), wanted: (u16, u16)) -> Option<(i32, i32)> {
    (cached != wanted).then(|| repeat_info_args(wanted.0, wanted.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_switch_publishes_without_invalidating_topology_actions() {
        assert_eq!(workspace_revision_after(7, (4, 0), (4, 2)), 7);
        assert_eq!(workspace_revision_after(7, (4, 2), (3, 1)), 8);
        assert_eq!(workspace_revision_after(7, (3, 1), (4, 1)), 8);
    }

    #[test]
    fn minimized_wins_over_mode() {
        assert!(matches!(
            window_state_of(true, WindowMode::Fullscreen),
            WindowState::Minimized
        ));
        assert!(matches!(
            window_state_of(false, WindowMode::Maximized),
            WindowState::Maximized
        ));
        assert!(matches!(
            window_state_of(false, WindowMode::Fullscreen),
            WindowState::Fullscreen
        ));
        assert!(matches!(
            window_state_of(false, WindowMode::Normal),
            WindowState::Normal
        ));
    }

    #[test]
    fn unchanged_state_builds_nothing() {
        assert_eq!(mirror_plan(true, false, false), MirrorPlan::Current);
        assert_eq!(mirror_plan(true, true, true), MirrorPlan::Current);
    }

    #[test]
    fn presenting_defers_only_non_structural_changes() {
        assert_eq!(mirror_plan(false, true, true), MirrorPlan::Deferred);
        assert_eq!(mirror_plan(false, true, false), MirrorPlan::Rebuild);
    }

    #[test]
    fn not_presenting_rebuilds_on_any_change() {
        assert_eq!(mirror_plan(false, false, true), MirrorPlan::Rebuild);
        assert_eq!(mirror_plan(false, false, false), MirrorPlan::Rebuild);
    }

    #[test]
    fn repeat_info_args_puts_rate_first_for_smithay() {
        assert_eq!(repeat_info_args(600, 25), (25, 600));
    }

    #[test]
    fn unchanged_repeat_pair_is_not_reapplied() {
        assert_eq!(repeat_change((600, 25), (600, 25)), None);
        assert_eq!(repeat_change((600, 25), (700, 25)), Some((25, 700)));
        assert_eq!(repeat_change((600, 25), (600, 30)), Some((30, 600)));
    }

    #[test]
    fn repeat_snapshot_defaults_and_clamps() {
        let mut snapshot = flamewm_api::settings::SettingsSnapshot::new(1);
        assert_eq!(keyboard_repeat_from_snapshot(&snapshot), (600, 25));
        snapshot.values.insert(
            "keyboardRepeatDelayMs".to_owned(),
            flamewm_api::settings::SettingValue::Integer(9000),
        );
        snapshot.values.insert(
            "keyboardRepeatRate".to_owned(),
            flamewm_api::settings::SettingValue::Integer(0),
        );
        assert_eq!(keyboard_repeat_from_snapshot(&snapshot), (5000, 1));
    }
}
