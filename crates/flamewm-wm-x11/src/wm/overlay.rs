use super::window_ops::{FrameMapReason, set_frame_mapped};
use super::*;

impl<C: Connection> Wm<'_, C> {
    /// Single WM-owned frame corner radius used by every transition path,
    /// including the direct ARGB open-fade fast path.
    fn transition_corner_radius(&self, client: Window) -> u32 {
        self.clients.get(&client).map_or(0, |state| {
            u32::from(flamewm_skin::recipes::decoration::corner_radius(
                state.has_rounded_frame(),
                self.decoration_tokens.style,
            ))
        })
    }

    /// Captures the frame (or reuses the minimize capture for restore) and opens its overlay.
    /// Returns `true` when the frame was unmapped here for the opaque backdrop snapshot.
    pub(super) fn open_overlay(&mut self, client: Window, effect: Effect) -> Result<bool, String> {
        let (frame, outer) = self
            .clients
            .get(&client)
            .map(|state| (state.frame, state.outer))
            .ok_or("transition: unknown client")?;
        let renderer = self.renderer.clone().ok_or("transition: no renderer")?;
        let (capture, mirrored, target) = match effect {
            Effect::Restore => {
                let capture = self
                    .minimized_captures
                    .take(client)
                    .ok_or("transition: no minimize capture")?;
                (capture, true, self.minimize_target_for(client, outer))
            }
            Effect::Maximize => {
                let capture = renderer.borrow().capture_window(u64::from(frame))?;
                (capture, false, anim_rect(self.work_area_for_rect(outer)))
            }
            Effect::Unmaximize => {
                let capture = renderer.borrow().capture_window(u64::from(frame))?;
                let restored = self
                    .clients
                    .get(&client)
                    .and_then(|state| unmaximize_target(&state.placement))
                    .ok_or("transition: no restored rect")?;
                let restored = crate::frame::geometry::fit_restore_rect(
                    restored,
                    to_root_rect(self.work_area_for_rect(outer)),
                );
                (
                    capture,
                    false,
                    anim_rect(crate::client::root_to_rect(restored)),
                )
            }
            Effect::Open => {
                let capture = renderer.borrow().capture_window(u64::from(frame))?;
                (capture, true, animation::open_start_rect(anim_rect(outer)))
            }
            Effect::Close => {
                let capture = renderer.borrow().capture_window(u64::from(frame))?;
                (capture, false, anim_rect(outer))
            }
            Effect::Minimize => {
                let capture = renderer.borrow().capture_window(u64::from(frame))?;
                (capture, false, self.minimize_target_for(client, outer))
            }
        };
        // The window pixels are captured above. Without ARGB the overlay is opaque: outside the
        // animated silhouette it shows live content, so the frame is unmapped and must not show
        // there. Its backdrop is the desktop frame, which never holds the frame, so nothing waits
        // for the unmap; the overlay is mapped above the frame anyway.
        // Restore needs no hide: its frame is already unmapped while minimized.
        // Only a frame the WM currently maps is unmapped here: an unmap of an unmapped frame
        // gets no UnmapNotify, so its ignore count would never be consumed.
        let hide = !renderer.borrow().warp_argb_usable()
            && matches!(
                effect,
                Effect::Minimize | Effect::Maximize | Effect::Unmaximize | Effect::Open
            )
            && self
                .clients
                .get(&client)
                .is_some_and(|state| state.frame_map.is_mapped());
        if hide {
            self.conn.unmap_window(frame).map_err(|e| e.to_string())?;
            if let Some(state) = self.clients.get_mut(&client) {
                set_frame_mapped(state, false, FrameMapReason::UnmapRequested);
            }
            self.conn.flush().map_err(|e| e.to_string())?;
        }
        // Fade keeps the window rect (minimize, restore, open) or moves it between the two rects
        // (maximize, unmaximize) while crossfading. Magic Lamp keeps the lamp warp; its panel edge is
        // derived inside the renderer from the same source and target rects.
        let style = self.animator.style(effect);
        let mirrored = mirrored && style != animation::Style::Fade;
        let source = warp_rect(anim_rect(outer));
        let opened = match (effect, style) {
            (
                Effect::Minimize | Effect::Restore | Effect::Open | Effect::Close,
                animation::Style::Fade,
            ) => {
                let direction = if matches!(effect, Effect::Minimize | Effect::Close) {
                    TransitionDirection::Out
                } else {
                    TransitionDirection::In
                };
                renderer.borrow().open_warp_overlay_styled(
                    capture,
                    source,
                    source,
                    PanelEdge::Bottom,
                    TransitionStyle::Fade,
                    direction,
                )
            }
            (Effect::Maximize | Effect::Unmaximize, animation::Style::Fade) => {
                renderer.borrow().open_warp_overlay_styled(
                    capture,
                    source,
                    warp_rect(target),
                    PanelEdge::Bottom,
                    TransitionStyle::Fade,
                    TransitionDirection::In,
                )
            }
            // Window-open Scale is a single affine scale of the complete frame. The old default
            // branch accidentally invoked the Magic Lamp band warp, dropping the upper content.
            (Effect::Open, animation::Style::Scale)
            | (
                Effect::Maximize | Effect::Unmaximize,
                animation::Style::Scale | animation::Style::MagicLamp,
            ) => renderer.borrow().open_warp_overlay_styled(
                capture,
                source,
                warp_rect(target),
                PanelEdge::Bottom,
                TransitionStyle::Stretch,
                TransitionDirection::In,
            ),
            _ => renderer
                .borrow()
                .open_warp_overlay(capture, source, warp_rect(target)),
        };
        let mut overlay = match opened {
            Ok(overlay) => overlay,
            Err(error) => {
                if hide
                    && self.conn.map_window(frame).is_ok()
                    && let Some(state) = self.clients.get_mut(&client)
                {
                    set_frame_mapped(state, true, FrameMapReason::MapRequested);
                }
                return Err(error);
            }
        };
        // Use the same skin-owned frame radius for all transition styles.
        // The renderer clips each painted frame instead of showing opaque,
        // stale root pixels or black capture corners outside this radius.
        overlay.set_corner_radius(self.transition_corner_radius(client));
        if matches!(effect, Effect::Maximize | Effect::Unmaximize) {
            overlay.set_linear_stretch(true);
        }
        // Map and paint the first frame before the caller hides the client, so the overlay
        // takes over the window's pixels with no empty frame in between.
        if let Err(error) = overlay.paint(animation::overlay_t(0.0, mirrored)) {
            if hide
                && self.conn.map_window(frame).is_ok()
                && let Some(state) = self.clients.get_mut(&client)
            {
                set_frame_mapped(state, true, FrameMapReason::MapRequested);
            }
            return Err(error);
        }
        // Same teardown as every other hold end: the damage watch and frozen anchor go with it (#203).
        self.release_linger(client, "new transition");
        self.overlays.insert(
            client,
            TransitionOverlay {
                overlay,
                mirrored,
                frame_hidden: hide,
            },
        );
        Ok(hide)
    }

    /// Starts the window-open effect for an armed client on an Expose. Starting only here
    /// means the capture sees painted contents; the map and focus are never waiting on it.
    pub(super) fn try_start_open(&mut self, client: Window) -> Result<(), ReplyError> {
        if !self.open_gate.is_armed(client) {
            return Ok(());
        }
        let eligible = self
            .clients
            .get(&client)
            .filter(|state| {
                state.is_floating() && !state.minimized && state.kind == WindowKind::Normal
            })
            .map(|state| (state.frame, state.outer));
        let (Some((frame, outer)), Some(renderer)) = (eligible, self.renderer.clone()) else {
            self.open_gate.clear(client);
            return Ok(());
        };
        let Ok(capture) = renderer.borrow().capture_window(u64::from(frame)) else {
            self.open_gate.clear(client);
            return Ok(());
        };
        // A blank capture is an unpainted window: keep the gate armed for a later Expose.
        let titlebar_height = u32::try_from(self.extents_for(client).titlebar_h).unwrap_or(0);
        let unpainted = animation::is_blank_capture(&capture.argb)
            || animation::is_unpainted_client_capture(
                &capture.argb,
                capture.width,
                capture.height,
                titlebar_height,
            );
        if !self.open_gate.attempt(client, unpainted) {
            return Ok(());
        }
        if self
            .animator
            .start(client, Effect::Open, std::time::Instant::now())
            != Begin::Started
        {
            return Ok(());
        }
        // Fade is a crossfade of the window rect, which works with or without a compositing manager.
        // Without one, a transparent fade would show black, so the open uses the opaque warp from a
        // smaller rect, the same backdrop path as minimize.
        if self.animator.style(Effect::Open) == animation::Style::Fade
            || !renderer.borrow().warp_argb_usable()
        {
            if self.open_overlay(client, Effect::Open).is_err() {
                self.animator.cancel(client);
            }
            return Ok(());
        }
        let opened = renderer
            .borrow()
            .open_fade_overlay(capture, outer.x, outer.y);
        match opened {
            Ok(mut overlay) => {
                // The direct ARGB open-fade path bypasses `open_overlay`; it
                // must still use the identical skin-derived rounded mask.
                overlay.set_corner_radius(self.transition_corner_radius(client));
                self.overlays.insert(
                    client,
                    TransitionOverlay {
                        overlay,
                        mirrored: false,
                        frame_hidden: false,
                    },
                );
            }
            Err(_) => {
                self.animator.cancel(client);
            }
        }
        Ok(())
    }

    /// Cancels a pending or running window-open effect for `client` on input to it or its
    /// unmap. A running open ends without completing and never delays anything.
    pub(super) fn cancel_open_for(&mut self, client: Window) -> Result<(), ReplyError> {
        self.open_gate.clear(client);
        if self.animator.running(client) == Some(Effect::Open)
            && let Some(effect) = self.animator.cancel(client)
        {
            self.finish_transition(client, effect)?;
        }
        Ok(())
    }

    pub(super) fn minimize_target_for(&self, client: Window, outer: Rect) -> animation::Rect {
        let output = self
            .output_for_rect(outer)
            .map_or(self.screen_rect, |output| output.geometry);
        let output = anim_rect(output);
        let icon = self
            .read_icon_geometry(client)
            .filter(|icon| animation::icon_target_matches_output(*icon, output));
        animation::minimize_target(icon, output)
    }

    /// `_NET_WM_ICON_GEOMETRY` as set by the client's taskbar entry, when present.
    pub(super) fn read_icon_geometry(&self, client: Window) -> Option<animation::Rect> {
        let reply = self
            .conn
            .get_property(
                false,
                client,
                self.atoms.net_wm_icon_geometry,
                AtomEnum::CARDINAL,
                0,
                4,
            )
            .ok()?
            .reply()
            .ok()?;
        let mut values = reply.value32()?;
        let (x, y, width, height) = (
            values.next()?,
            values.next()?,
            values.next()?,
            values.next()?,
        );
        if values.next().is_some() {
            return None;
        }
        // The values are client-controlled CARDINALs: a plain `as i32` wraps values above
        // i32::MAX to negative coordinates, so saturate instead.
        let saturate = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
        Some(animation::Rect {
            x: saturate(x),
            y: saturate(y),
            width: saturate(width),
            height: saturate(height),
        })
    }
}
