//! Dock placement: position of the dock and reveal strip, the work-area strut and the dock backdrop.

use super::*;

impl ShellLoop {
    /// Moves the dock and reveal strip, keeps the work-area strut in step with auto-hide, and maps
    /// exactly one of them: the dock while shown, the reveal strip while hidden.
    pub(super) fn place_dock(
        &mut self,
        runtime: &mut SurfaceRuntime,
        (surface, reveal): (flamewm_ui_x11::SurfaceHandle, flamewm_ui_x11::SurfaceHandle),
        frame: &dock::DockFrame,
        placement: DockPlacement,
    ) {
        let DockPlacement {
            placed,
            output,
            scale,
            auto_hide,
            reserve_space,
            squared,
            shown,
            model,
        } = placement;
        let extent = dock::slide_extent(placed, frame.edge, output);
        let offset = (model.offset() * extent as f32).round() as i32;
        let moved = dock::slide_rect(placed, frame.edge, offset);
        if self.dock_stage.placed != Some(moved) {
            let logical = flamewm_shell::runtime::x_rect_to_logical(moved);
            let _ = runtime.move_resize(surface, logical.0, logical.1, logical.2, logical.3);
            self.dock_stage.placed = Some(moved);
        }
        // Default: each slide tick keys and captures on the rect the dock occupies. Opt-in reuse
        // (FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE=1) keys on the resting rect; the first still frame after
        // a slide drops the cache and recomposes once at the exact rect.
        let moving = dock_offset_moving(model.offset());
        if backdrop_settles(self.dock_stage.backdrop_moving, moving) {
            self.dock_stage.backdrop.clear();
        }
        self.dock_stage.backdrop_moving = moving;
        // Only a shown dock samples the desktop under its pill; hidden, it does no capture work.
        if shown && !model.is_hidden() {
            let key_rect = backdrop_key_rect(slide_backdrop_reuse(), moving, placed, moved);
            self.apply_dock_backdrop(runtime, surface, key_rect);
        } else {
            self.dock_stage.backdrop.clear();
        }
        let reveal_rect = dock::reveal_rect(placed, output, frame.edge, scale);
        if self.dock_stage.reveal_placed != Some(reveal_rect) {
            let logical = flamewm_shell::runtime::x_rect_to_logical(reveal_rect);
            let _ = runtime.move_resize(reveal, logical.0, logical.1, logical.2, logical.3);
            self.dock_stage.reveal_placed = Some(reveal_rect);
            // The reveal strip never gets a projection, so it needs one paint before it can hit-test.
            let _ = runtime.redraw(reveal);
        }
        // Reserve and clip only when they change: an auto-hidden or unreserved Dock sends a zero-thickness
        // bar, which deletes its strut. The window is exactly the bar, so the pill clips its corners
        // with radius = half the bar thickness; `squared` clips nothing.
        let bar_css = if frame.edge.is_vertical() {
            frame.bar.w
        } else {
            frame.bar.h
        };
        // The strut's extent comes from the bar's distance to the screen edge (`apply_dock_strut`),
        // so the taskbar band between the Dock and the edge is already inside it.
        let reserved = dock::reserve_thickness(reserve_space, auto_hide, bar_css, scale);
        let corner_radius = dock::dock_corner_radius(bar_css, scale, squared);
        if self.dock_stage.strut != Some((placed, reserved, corner_radius)) {
            let _ = runtime.set_dock_frame(
                surface,
                Some(strut_edge(frame.edge)),
                corner_radius,
                Some(reserved),
            );
            self.dock_stage.strut = Some((placed, reserved, corner_radius));
        }
        let hidden = model.is_hidden();
        // The visible dock owns input once revealed. Do not leave a second window
        // over its icons or over the taskbar.
        let mapped = (shown && !hidden, shown && hidden);
        if self.dock_stage.mapped != Some(mapped) {
            let reveal_was_mapped = self.dock_stage.mapped.is_some_and(|(_, reveal)| reveal);
            let _ = if mapped.0 {
                runtime.show(surface)
            } else {
                runtime.hide(surface)
            };
            let _ = if mapped.1 {
                // X11 surfaces are opaque. Copy the scene behind the invisible
                // input target before mapping, avoiding a visible edge line.
                Self::apply_label_backdrop(runtime, reveal, reveal_rect);
                runtime.show(reveal)
            } else {
                runtime.hide(reveal)
            };
            // The strip is painted once at creation while unmapped; repaint on each map so it hit-tests.
            if mapped.1 && !reveal_was_mapped {
                let _ = runtime.redraw(reveal);
            }
            self.dock_stage.mapped = Some(mapped);
        }
    }

    /// Installs the dock's pseudo-transparency: what lies beneath the pill, opacity and blur from
    /// the taskbar material, so changing the surface material changes both together. With windows
    /// beneath (X11 window manager) the live composition shows them; otherwise the desktop layer.
    /// Recomposes on a rect or material change, and on root child changes while the live path is
    /// in use. A pointer hover, a slide or a same-generation tick reuses the cached composition.
    /// An opaque material takes no capture.
    fn apply_dock_backdrop(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: flamewm_ui_x11::SurfaceHandle,
        rect: (i32, i32, u32, u32),
    ) {
        use flamewm_shell::effect_deps::{blur_affected_rect, trace_details, BackdropKey};
        static DEBUG_TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

        let (opacity, blur) = match self.settings_cache.as_ref() {
            Some(settings) => crate::entry::settings_projection::dock_backdrop_percents(settings),
            None => return,
        };
        // Opaque material hides whatever lies beneath: drop any backdrop and capture nothing.
        if !flamewm_ui_x11::backdrop::backdrop_needed(opacity, blur) {
            if self.dock_stage.backdrop.installed() {
                let _ = runtime.set_surface_backdrop(surface, None);
                self.dock_stage.backdrop.clear();
            }
            return;
        }
        let generation = self.take_effect_generation(runtime);
        let live_active = runtime.live_backdrop_in_use();
        let key = BackdropKey {
            rect,
            opacity,
            blur,
            // A static desktop-layer backdrop does not sample root children.
            generation: if live_active { generation } else { 0 },
            live: live_active,
        };
        let previous = self.dock_stage.backdrop.last_key();
        if !self.dock_stage.backdrop.needs_recompose(key) {
            return;
        }
        // Only the blur reach of this rect can be affected by a content change.
        // The cache key above carries the same reach through every later motion.
        // Computing it is worth nothing unless the backdrop trace is actually on;
        // this gate mirrors the one in `crate::surface_backdrop::backdrop_trace`.
        let trace_enabled = *DEBUG_TRACE
            .get_or_init(|| std::env::var_os("FLAMEWM_DEBUG_BACKDROP").is_some_and(|v| v == "1"));
        if let Some(trace) = trace_details(trace_enabled, || {
            let affected = blur_affected_rect(rect, opacity, blur, runtime.root_geometry());
            let content_invalidation = previous.is_some_and(|old| old.generation != key.generation);
            format!(
                "dock backdrop previous={previous:?} rect={rect:?} affected={affected:?} generation={generation} live={live_active} content_invalidation={content_invalidation}",
            )
        }) {
            crate::surface_backdrop::backdrop_trace(format_args!("{trace}"));
        }
        self.dock_stage.backdrop.mark(key);
        if rect.2 == 0 || rect.3 == 0 {
            let _ = runtime.set_surface_backdrop(surface, None);
            return;
        }
        match runtime.live_backdrop(surface, rect, blur) {
            // The pixels beneath are unchanged: the snapshot already on the dock is current.
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Unchanged)) => return,
            Ok(Some(flamewm_ui_x11::backdrop::LiveSurfaceFrame::Pixels(words))) => {
                let _ = runtime.set_surface_backdrop(surface, Some((&words, rect.2, rect.3)));
                return;
            }
            // No redirected frames (no window manager redirect): the desktop layer alone.
            Ok(None) | Err(_) => {}
        }
        let words = runtime.desktop_backdrop(rect, opacity, blur);
        let _ = match words {
            Some(words) => runtime.set_surface_backdrop(surface, Some((&words, rect.2, rect.3))),
            None => runtime.set_surface_backdrop(surface, None),
        };
    }

    /// Pointer over the dock or its reveal strip; keeps the dock shown or starts its hide delay.
    /// Applies the hold at once: the event path does not tick, so this syncs the slide and
    /// republishes the hide deadline itself.
    pub(crate) fn dock_pointer(
        &mut self,
        runtime: &mut SurfaceRuntime,
        surface: PointerSurface,
        inside: bool,
    ) {
        let now = std::time::Instant::now();
        let before = self.dock_stage.autohide;
        if let Some(mut model) = self.dock_stage.autohide {
            model.set_pointer(surface, inside, now);
            // A repeated hold state (the usual case for motion inside the bar) leaves the model
            // equal, so the sync below stays idle instead of rebuilding the whole dock.
            self.dock_stage.autohide_dirty |= Some(model) != before;
            self.dock_stage.autohide = Some(model);
        }
        let changed = pointer_state_changed(
            self.dock_stage.pointer_last,
            surface,
            inside,
            before,
            self.dock_stage.autohide,
        );
        self.dock_stage.pointer_last = Some((surface, inside));
        // Repeated motion can arrive while a menu, drag or bounce is active. Those states
        // deliberately make `dock_idle` false, so checking it here used to run a complete
        // sync on every motion. The normal tick owns their progress and domain changes.
        if changed {
            self.sync_dock(
                runtime,
                flamewm_shell::runtime::ChangedDomains::default(),
                false,
            );
            self.publish_wake(now);
        }
    }

    /// Hover on the reveal strip: the dock slides in while the pointer is over it.
    pub(crate) fn route_dock_reveal(&mut self, runtime: &mut SurfaceRuntime, event: &SurfaceEvent) {
        if event.action.phase == ActionPhase::Hover {
            // Hover events repeat while the pointer remains inside. Re-read the Trash directory
            // only when entering the reveal strip, not once per pointer-motion event.
            if event.action.inside
                && self.dock_stage.pointer_last != Some((PointerSurface::Reveal, true))
            {
                // Revealing is the only time the Trash folder is re-read; a change forces a rebuild.
                self.refresh_dock_trash();
            }
            self.dock_pointer(runtime, PointerSurface::Reveal, event.action.inside);
        }
    }
}
