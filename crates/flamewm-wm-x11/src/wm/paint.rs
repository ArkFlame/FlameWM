use super::*;
use flamewm_skin::recipes::decoration::ChromeTokens;
use std::rc::Rc;
use x11rb::protocol::xproto::ImageFormat;

/// INTERNAL dev-only tune file variable. The tune state owner (`crate::outline_tune`) parses the
/// file; this module only caches whether the gate is configured at all.
const OUTLINE_TUNE_ENV: &str = "FLAMEWM_OUTLINE_TUNE";

/// Everything `outline_strips` reads, so an equal key means an equal strip set.
type OutlineStripKey = (u32, u32, u32, u32, u32, u8);

thread_local! {
    /// Last ring strip set, keyed by every input `outline_strips` reads. Chrome paints of one
    /// frame (hover, focus, title) repeat the same ring, so a hit skips the geometry walk and
    /// one allocation per strip.
    static OUTLINE_STRIPS: std::cell::RefCell<
        Option<(OutlineStripKey, Vec<flamewm_render_core::outline::OutlineStrip>)>,
    > = const { std::cell::RefCell::new(None) };
}

/// Pure gate over a cached environment value: a tune is configured only for a non-empty path.
#[must_use]
pub(crate) fn outline_tune_configured(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

/// Process-wide gate for the dev-only tune. The environment cannot change after exec, so an
/// unset variable costs one lookup per session instead of a `getenv` on every chrome paint (and
/// on every loop turn, which polls the tune file).
fn outline_tune_gate() -> bool {
    static CONFIGURED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CONFIGURED
        .get_or_init(|| outline_tune_configured(std::env::var_os(OUTLINE_TUNE_ENV).as_deref()))
}

/// Titlebar repaint cadence during an interactive move (about 60 Hz). The frame still follows
/// every motion; only the chrome repaint is paced.
pub(super) const MOVE_CHROME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

/// Pure pacing decision: a paint is due when none ran yet or the interval has elapsed.
#[must_use]
pub(crate) fn chrome_paint_due(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= MOVE_CHROME_INTERVAL)
}

/// Caps `wait` at the time left until the next chrome paint is due.
/// Returns `wait` untouched when no paint is pending, so an idle loop never spins.
#[must_use]
pub(crate) fn chrome_wait_cap(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
    wait: Option<std::time::Duration>,
) -> Option<std::time::Duration> {
    let Some(last) = last else {
        return wait;
    };
    let remaining = (last + MOVE_CHROME_INTERVAL).saturating_duration_since(now);
    Some(wait.map_or(remaining, |wait| wait.min(remaining)))
}

impl<C: Connection> Wm<'_, C> {
    /// True while `client` has an activated move; its titlebar repaints are paced.
    fn is_moving(&self, client: Window) -> bool {
        matches!(
            self.session_of(client),
            InteractionSession::Move(session) if session.anchor.is_activated()
        )
    }

    /// True while a resize session owns the client; its edge samples are cached for the drag.
    fn is_resizing(&self, client: Window) -> bool {
        matches!(self.session_of(client), InteractionSession::Resize(_))
    }

    /// `PaintChrome` executor. During a move, a repaint inside the interval is deferred to
    /// `flush_deferred_chrome`; resize and release paint immediately so no exposed titlebar stays
    /// unpainted.
    pub(super) fn paint_chrome_paced(
        &mut self,
        client: Window,
        now: std::time::Instant,
    ) -> Result<(), ReplyError> {
        if self.is_moving(client) && !chrome_paint_due(self.chrome_paint_at, now) {
            self.chrome_deferred = Some(client);
            return Ok(());
        }
        // Only this client's own pending paint is settled here; another client's deferred titlebar
        // stays queued for `flush_deferred_chrome`.
        if self.chrome_deferred == Some(client) {
            self.chrome_deferred = None;
        }
        self.paint_chrome(client)?;
        self.chrome_paint_at = Some(now);
        Ok(())
    }

    /// Paints a deferred titlebar once its interval elapsed, or at once when the move has ended.
    pub(super) fn flush_deferred_chrome(
        &mut self,
        now: std::time::Instant,
    ) -> Result<(), ReplyError> {
        let Some(client) = self.chrome_deferred else {
            return Ok(());
        };
        if self.is_moving(client) && !chrome_paint_due(self.chrome_paint_at, now) {
            return Ok(());
        }
        self.chrome_deferred = None;
        self.paint_chrome(client)?;
        self.chrome_paint_at = Some(now);
        Ok(())
    }

    /// Caps the reactor wait so a deferred titlebar paint runs on its frame tick.
    pub(super) fn deferred_chrome_wait(
        &self,
        wait: Option<std::time::Duration>,
    ) -> Option<std::time::Duration> {
        if self.chrome_deferred.is_none() {
            return wait;
        }
        chrome_wait_cap(self.chrome_paint_at, std::time::Instant::now(), wait)
    }

    /// Apply live chrome tokens from the settings sync point. A change
    /// repaints every frame and reapplies its shape (radius/glass).
    pub(crate) fn apply_decoration_tokens(
        &mut self,
        tokens: flamewm_skin::recipes::decoration::ChromeTokens,
    ) -> Result<(), ReplyError> {
        let titlebars = crate::live_settings::titlebars();
        let titlebars_changed = titlebars != self.titlebars_applied;
        let window_margin = crate::live_settings::window_margin();
        let margin_changed = window_margin != self.window_margin_applied;
        if tokens == self.decoration_tokens && !titlebars_changed && !margin_changed {
            return Ok(());
        }
        self.decoration_tokens = tokens;
        if titlebars_changed {
            self.titlebars_applied = titlebars;
            self.reflow_titlebars(titlebars)?;
        }
        if margin_changed {
            self.window_margin_applied = window_margin;
            self.reconcile_work_area()?;
        }
        let clients: Vec<Window> = self.clients.keys().copied().collect();
        for client in clients {
            let Some(frame) = self.clients.get(&client).map(|state| state.frame) else {
                continue;
            };
            self.conn.change_window_attributes(
                frame,
                &ChangeWindowAttributesAux::new()
                    .border_pixel(crate::chrome::frame_border_pixel(&tokens)),
            )?;
            // The ring host decides the client mask and the client inset: settle it before
            // re-placing the client, because a changed outline width moves the client window edge.
            let _ = self.refresh_outline_overlay(client);
            // A client destroyed after the snapshot above fails its frame requests with BadWindow.
            self.repaint_frame_chrome(client)?;
        }
        if let Some(renderer) = self.renderer.as_ref() {
            renderer
                .borrow()
                .flush()
                .map_err(|error| ReplyError::from(std::io::Error::other(error)))?;
        }
        Ok(())
    }

    /// Resize every Server frame by the titlebar delta when the setting flips. The frame's
    /// top edge moves so the client area keeps its on-screen position.
    fn reflow_titlebars(&mut self, show: bool) -> Result<(), ReplyError> {
        let h = i32::from(self.config.titlebar_height);
        if h == 0 {
            return Ok(());
        }
        let (old, new) = if show { (0, h) } else { (h, 0) };
        let clients: Vec<Window> = self
            .clients
            .iter()
            .filter(|(_, state)| state.decoration == Decoration::Server)
            .map(|(client, _)| *client)
            .collect();
        for client in clients {
            let Some(state) = self.clients.get_mut(&client) else {
                continue;
            };
            let outer = state.outer;
            let y = outer.y + old - new;
            let height = (i32::try_from(outer.height).unwrap_or(i32::MAX) - old + new).max(1);
            state.set_outer(crate::geometry::Rect::new(
                outer.x,
                y,
                outer.width,
                u32::try_from(height).unwrap_or(1),
            ));
            if let Some(resources) = self.registry.lookup_by_client(client) {
                for xid in resources.children() {
                    if input_child_mapped(
                        state.decoration,
                        resources.region_of(xid),
                        show,
                        state.is_fullscreen(),
                        state.is_maximized(),
                    ) {
                        self.conn.map_window(xid)?;
                    } else {
                        self.conn.unmap_window(xid)?;
                    }
                }
            }
            super::ignore_destroyed_window_race(
                self.apply_frame_geometry(client)
                    .and_then(|()| self.layout_input_children(client))
                    .and_then(|()| self.set_frame_extents(client))
                    .and_then(|()| self.paint_chrome(client)),
            )?;
        }
        self.mark_windows();
        Ok(())
    }

    /// Re-places the frame and repaints its chrome. A client destroyed meanwhile is not an error.
    fn repaint_frame_chrome(&mut self, client: Window) -> Result<(), ReplyError> {
        super::ignore_destroyed_window_race(
            self.apply_frame_geometry(client)
                .and_then(|()| self.paint_chrome(client)),
        )
    }

    pub(super) fn paint_chrome(&mut self, client: Window) -> Result<(), ReplyError> {
        self.paint_chrome_inner(client, false)
    }

    /// Batch variant: the partial paint path defers its flush to the caller,
    /// which flushes the renderer once at batch end. Synchronous callers keep
    /// [`Self::paint_chrome`] (immediate flush).
    pub(super) fn paint_chrome_deferred(&mut self, client: Window) -> Result<(), ReplyError> {
        self.paint_chrome_inner(client, true)
    }

    fn paint_chrome_inner(&mut self, client: Window, defer_flush: bool) -> Result<(), ReplyError> {
        // The ARGB ring (when a compositor can blend it) owns the outline for this frame; the
        // frame band ring is suppressed below so the two never stack.
        self.paint_outline_overlay(client);
        if self
            .clients
            .get(&client)
            .is_some_and(|state| state.decoration != Decoration::Server)
        {
            return Ok(());
        }
        // Single chrome paint path: delegate scene build to chrome_runtime
        // (J08 paint_plan seam); this owner only bridges cached rasters.
        let titlebar_height =
            u16::try_from(self.extents_for(client).titlebar_h).unwrap_or(self.titlebar_height());
        if titlebar_height == 0 {
            // No band to paint; the frame keeps its flat background and the client covers it.
            return Ok(());
        }
        // A compositing-manager overlay owns the ring; the frame band stays clear of it. Read the
        // client's own edge pixels BEFORE borrowing the clients map (the cache is mutable).
        let paint_ring = !self.outline_overlays.contains_key(&client);
        let interactive = self.is_moving(client) || self.is_resizing(client);
        let client_edges = if paint_ring {
            self.client_edge_pixels(client, interactive)
        } else {
            None
        };
        let Some((chrome_state, identity, icon, frame, outer)) =
            self.clients.get(&client).map(|state| {
                (
                    chrome_runtime::ChromeState {
                        frame_w: state.outer.width.max(1),
                        frame_h: state.outer.height.max(1),
                        titlebar_height,
                        active: self.active.is_none_or(|current| current == client),
                        hover: state.hover_control,
                        pressed: self.pressed_control(client),
                        maximized: state.is_maximized(),
                        fullscreen: state.is_fullscreen(),
                        floating: state.has_rounded_frame(),
                        tokens: self.outline_tokens(),
                    },
                    chrome_runtime::ChromeIdentity {
                        title: state.title.clone(),
                        wm_instance: state.wm_instance.clone(),
                        wm_class: state.wm_class.clone(),
                    },
                    state.icon.as_ref(),
                    state.frame,
                    state.outer,
                )
            })
        else {
            return Ok(());
        };
        let _paint_guard = flamewm_profiler::start("wm.chrome.paint");
        // The WM already knows the frame's root origin; pass it instead of syncing this
        // connection and querying the frame geometry on the renderer's connection.
        let screen = self.screen();
        let root = (
            u32::from(screen.width_in_pixels),
            u32::from(screen.height_in_pixels),
        );
        let runtime = self.chrome_runtimes.entry(client).or_default();
        runtime.scene_for(&identity, chrome_state, icon);
        if let Some(renderer) = self.renderer.as_ref() {
            let mut renderer = renderer.borrow_mut();
            let painted = if defer_flush {
                runtime.paint_cached_deferred_typed(
                    &mut renderer,
                    u64::from(frame),
                    (outer.x, outer.y),
                    root,
                    paint_ring,
                    client_edges.as_ref(),
                )
            } else {
                runtime.paint_cached_typed(
                    &mut renderer,
                    u64::from(frame),
                    (outer.x, outer.y),
                    root,
                    paint_ring,
                    client_edges.as_ref(),
                )
            };
            if let Err(error) = painted {
                // Propagate the typed error instead of reporting success:
                // the destroyed-drawable race arrives as `X11Error(Drawable)`
                // for `ignore_destroyed_window_race` sites to filter, and
                // every synchronous caller already `?`s this error (the
                // icon-completion caller discards it, which is its resilience
                // intent), so a failed paint — including the renderer's
                // internal flush — ends the turn like the other flush sites
                // instead of leaving a dark, apparently-painted titlebar. The
                // painted marker stays unstamped, so a retry rebuilds. Log here only
                // on this synchronous path: the deferred path's caller
                // (`flush_pending_chrome_paints`) records the same error through its
                // keyed log-once, and logging here too would double-log and spam per
                // retry; synchronous callers discard or exit on the error, so this
                // line plus the error text is their only record.
                if !defer_flush {
                    eprintln!(
                        "FLAMEWM_CHROME_PAINT_FAILED frame={frame} client={client} reason={error}"
                    );
                }
                return Err(error);
            }
        }
        Ok(())
    }

    /// INTERNAL: dev-only live outline tuning; remove or keep behind the env gate.
    ///
    /// Re-applies a changed `FLAMEWM_OUTLINE_TUNE` file to every managed frame: the scene cache is
    /// dropped (the radius is not a settings token), the shape is forced (a radius change must
    /// re-shape the frame and the client, not just repaint) and the chrome is repainted. Unset is
    /// decided once per session, so a normal session does no env lookup or stat per turn.
    pub(super) fn poll_outline_tune(&mut self) -> Result<(), ReplyError> {
        if !outline_tune_gate() {
            return Ok(());
        }
        if crate::outline_tune::poll().is_none() {
            return Ok(());
        }
        let clients: Vec<Window> = self.clients.keys().copied().collect();
        for client in clients {
            let Some(state) = self.clients.get_mut(&client) else {
                continue;
            };
            state.shaped = None;
            self.chrome_runtimes.entry(client).or_default().invalidate();
            let _ = self.refresh_outline_overlay(client);
            // A tuned width moves the client window edge as well as the ring band.
            self.repaint_frame_chrome(client)?;
        }
        if let Some(renderer) = self.renderer.as_ref() {
            renderer
                .borrow()
                .flush()
                .map_err(|error| ReplyError::from(std::io::Error::other(error)))?;
        }
        Ok(())
    }

    /// Repaint every frame once a titlebar backdrop canvas has been built off the loop. The
    /// titlebars painted flat while it built; this is a single atomic check per turn otherwise.
    pub(super) fn refresh_titlebar_backdrop(&mut self) -> Result<(), ReplyError> {
        if !crate::frame::titlebar_backdrop::take_canvas_ready() {
            return Ok(());
        }
        let clients: Vec<Window> = self.clients.keys().copied().collect();
        for client in clients {
            self.chrome_runtimes.entry(client).or_default().invalidate();
            super::ignore_destroyed_window_race(self.paint_chrome(client))?;
        }
        if let Some(renderer) = self.renderer.as_ref() {
            renderer
                .borrow()
                .flush()
                .map_err(|error| ReplyError::from(std::io::Error::other(error)))?;
        }
        Ok(())
    }

    /// The client's own edge pixels, read back so the outline ring composites over the colour the
    /// window actually drew. The client window is placed inside the ring band, so its outermost
    /// painted column/row is its own first/last pixel. `None` when the client cannot be read
    /// (unmapped, obscured, or a driver that refuses `GetImage`); the ring then falls back to the
    /// frame's material.
    fn client_edge_pixels(
        &mut self,
        client: Window,
        interactive: bool,
    ) -> Option<Rc<crate::frame::chrome::ClientEdges>> {
        let state = self.clients.get(&client)?;
        // A fullscreen unredirected frame has no ring to sample; a windowed one is uncovered.
        if state.unredirected && state.is_fullscreen() {
            return None;
        }
        let band = u16::try_from(self.extents_for(client).inset).unwrap_or(0);
        let (width, height) = crate::frame::geometry_shape::client_area_size(
            state.outer,
            self.titlebar_height(),
            band,
        );
        if width == 0 || height == 0 {
            return None;
        }
        // Labwc-style decoration cache: a pure move keeps the client rect, so one
        // sample serves every paced repaint instead of three `GetImage` round trips.
        let key = crate::frame::chrome::ClientEdgesKey {
            width,
            height,
            band,
        };
        // One map lookup: the reusable key and the edges it guards come from the
        // same entry, so probing with `get` and then reading again hashed twice.
        if let Some((cached, edges)) = self.client_edges.get(&client)
            && crate::frame::chrome::client_edges_reusable(Some(*cached), key, interactive)
        {
            return Some(Rc::clone(edges));
        }
        // One pixel inside the ring band, i.e. the client's outermost painted column/row.
        // All three samples are sent before any reply is awaited: one round trip, not three.
        let conn = self.conn;
        let column = |x: u16| -> Option<_> {
            conn.get_image(
                ImageFormat::Z_PIXMAP,
                client,
                i16::try_from(x).ok()?,
                0,
                1,
                u16::try_from(height).ok()?,
                !0,
            )
            .ok()
        };
        let row = |y: u16| -> Option<_> {
            conn.get_image(
                ImageFormat::Z_PIXMAP,
                client,
                0,
                i16::try_from(y).ok()?,
                u16::try_from(width).ok()?,
                1,
                !0,
            )
            .ok()
        };
        let left_sample = column(0)?;
        let right_sample = column(u16::try_from(width.saturating_sub(1)).ok()?)?;
        let bottom_sample = row(u16::try_from(height.saturating_sub(1)).ok()?)?;
        let edges = Rc::new(crate::frame::chrome::ClientEdges {
            left: bgrx_to_rgb(&left_sample.reply().ok()?.data),
            right: bgrx_to_rgb(&right_sample.reply().ok()?.data),
            bottom: bgrx_to_rgb(&bottom_sample.reply().ok()?.data),
        });
        if interactive {
            self.client_edges.insert(client, (key, Rc::clone(&edges)));
        }
        Some(edges)
    }

    /// Chrome tokens for the outline: the settings-derived tokens with the INTERNAL live tune
    /// applied. One owner, so the frame band, the shape and the overlay see the same numbers.
    ///
    /// INTERNAL: dev-only live outline tuning; unset is cached for the session, so the paint hot
    /// path never pays an env lookup or a tune-file `stat`.
    pub(super) fn outline_tokens(&self) -> ChromeTokens {
        if !outline_tune_gate() {
            return self.decoration_tokens;
        }
        let tune = crate::outline_tune::current();
        let mut tokens = self.decoration_tokens;
        tokens.surface_outline_alpha = tune.alpha.unwrap_or(tokens.surface_outline_alpha);
        tokens.surface_outline_width = tune.width.unwrap_or(tokens.surface_outline_width);
        tokens
    }

    /// Ring parameters for a client's frame: `(physical radius, rgb, alpha, width)`, or `None`
    /// when the client has no server frame. The radius already carries the live tune.
    fn outline_spec(&self, client: Window) -> Option<(u32, u32, u8, u32)> {
        let state = self.clients.get(&client)?;
        if state.decoration != Decoration::Server {
            return None;
        }
        let tokens = self.outline_tokens();
        let radius = u32::from(crate::frame::geometry_shape::scaled_corner_radius(
            state.has_rounded_frame(),
            tokens.style,
            self.titlebar_height(),
        ));
        Some((
            radius,
            tokens.surface_outline_rgb.0,
            tokens.surface_outline_alpha,
            tokens.surface_outline_width,
        ))
    }

    /// Creates the ARGB ring window for `client` when the session can blend one, and drops it when
    /// the outline is off. Only a compositing manager with a 32-bit visual gets an overlay; every
    /// other session keeps the ring painted into the frame's own pixels. Returns the ring spec the
    /// caller must paint with, so the paint path computes it once instead of twice.
    pub(super) fn refresh_outline_overlay(
        &mut self,
        client: Window,
    ) -> Option<(u32, u32, u8, u32)> {
        let spec = self.outline_spec(client);
        let wanted = self.outline_overlay_available
            && spec.is_some_and(|(_, _, alpha, _)| outline_overlay_wanted(alpha));
        if !wanted {
            self.outline_overlays.remove(&client);
            return None;
        }
        let spec = spec?;
        if self.outline_overlays.contains_key(&client) {
            return Some(spec);
        }
        let state = self.clients.get(&client)?;
        let (frame, outer) = (state.frame, state.outer);
        let renderer = self.renderer.as_ref()?;
        let opened = renderer.borrow().open_outline_overlay(
            u64::from(frame),
            (0, 0),
            (outer.width.max(1), outer.height.max(1)),
            0,
        );
        match opened {
            Ok(overlay) => {
                self.outline_overlays.insert(client, overlay);
                Some(spec)
            }
            Err(error) => {
                // Fail open: no overlay, the frame band ring stays the owner.
                eprintln!("FLAMEWM_OUTLINE_OVERLAY_FAILED client={client} reason={error}");
                None
            }
        }
    }

    /// Paints the ring over the client's final pixels. Errors drop the overlay so the next paint
    /// falls back to the frame band instead of leaving a stale or misplaced ring on screen.
    pub(super) fn paint_outline_overlay(&mut self, client: Window) {
        // No compositor: the chrome paints the frame-band ring instead, so this costs one bool
        // check per paint.
        if !self.outline_overlay_available {
            return;
        }
        let Some((radius, rgb, alpha, thickness)) = self.refresh_outline_overlay(client) else {
            return;
        };
        let Some(state) = self.clients.get(&client) else {
            return;
        };
        let (width, height) = (state.outer.width.max(1), state.outer.height.max(1));
        // Hover, focus and title paints of one frame repeat the same ring. Memoise the last
        // strip set: the key is everything the strips derive from, and a hit skips both the
        // geometry walk and one allocation per strip.
        let key = (width, height, radius, thickness, rgb, alpha);
        OUTLINE_STRIPS.with(|memo| {
            let mut memo = memo.borrow_mut();
            if memo.as_ref().is_none_or(|(cached, _)| *cached != key) {
                *memo = Some((
                    key,
                    flamewm_render_core::outline::outline_strips(
                        width, height, radius, thickness, rgb, alpha,
                    ),
                ));
            }
            let Some((_, strips)) = memo.as_ref() else {
                return;
            };
            let Some(overlay) = self.outline_overlays.get_mut(&client) else {
                return;
            };
            let painted = match overlay.configure((0, 0), (width, height), radius) {
                Ok(()) => overlay.present(strips),
                Err(error) => Err(error),
            };
            if let Err(error) = painted {
                eprintln!("FLAMEWM_OUTLINE_OVERLAY_PAINT_FAILED client={client} reason={error}");
                self.outline_overlays.remove(&client);
            }
        });
    }

    pub(super) fn pressed_control(&self, client: Window) -> Option<FrameControl> {
        match self.sessions.get(&client).map(|session| session.session) {
            Some(InteractionSession::ControlPress(session)) if session.armed => {
                Some(session.control)
            }
            _ => None,
        }
    }

    pub(super) fn layout_input_children(&mut self, client: Window) -> Result<(), ReplyError> {
        let Some(res) = self.registry.lookup_by_client(client) else {
            return Ok(());
        };
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        // Single input-child layout owner: lifecycle placements (J19 wiring).
        let ids = lifecycle::LifecycleIds::new(client, state.frame, res.children());
        let placements = lifecycle::input_child_placements(
            state.outer.width.max(1) as i32,
            state.outer.height.max(1) as i32,
            // Handle thickness follows the effective band; a hidden titlebar keeps the
            // base resize thickness so edges stay grabbable.
            self.extents().titlebar_h,
            ids,
        );
        let previous = state.input_layout;
        if previous == Some(placements) {
            return Ok(());
        }
        // Only children whose rect changed are re-sent: a resize moves the edge and right-anchored
        // controls but leaves the rest alone. A child whose XID changed compares unequal too.
        for (index, placement) in placements.iter().enumerate() {
            if previous.is_some_and(|previous| previous[index] == *placement) {
                continue;
            }
            let result = self.conn.configure_window(
                placement.xid,
                &ConfigureWindowAux::new()
                    .x(placement.x)
                    .y(placement.y)
                    .width(placement.w)
                    .height(placement.h),
            );
            emit_native_configure(
                flamewm_debug::WM_FRAME_GEOMETRY_RESIZE_NATIVE,
                client,
                placement.xid,
                || {
                    format!(
                        "effect=LayoutInput rect=({},{},{},{})",
                        placement.x, placement.y, placement.w, placement.h
                    )
                },
                &result,
            );
            result?;
        }
        if let Some(state) = self.clients.get_mut(&client) {
            state.input_layout = Some(placements);
        }
        Ok(())
    }

    pub(super) fn bind_child_cursors(&mut self, client: Window) {
        let Some(res) = self.registry.lookup_by_client(client) else {
            return;
        };
        for xid in res.children() {
            let region = self.registry.lookup_by_xid(xid).map(|target| target.region);
            if let Some(region) = region {
                let kind = cursor_for_region(region);
                if let Some(renderer) = self.renderer.as_ref() {
                    let _ = renderer.borrow_mut().define_cursor(u64::from(xid), kind);
                }
            }
        }
    }
}

/// Server `ZPixmap` bytes (BGRX on a little-endian server) to straight RGB triples kept in RGBA
/// stride so the frame-band ring can index a pixel uniformly.
fn bgrx_to_rgb(data: &[u8]) -> Vec<u8> {
    data.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|px| [px[2], px[1], px[0], 255])
        .collect()
}

/// Whether the outline should live in its own ARGB window: only a session that can blend it (the
/// probe already passed) and only while the ring is actually visible.
pub(super) fn outline_overlay_wanted(alpha: u8) -> bool {
    alpha > 0
}

#[cfg(test)]
mod outline_overlay_tests {
    use super::outline_overlay_wanted;

    /// The ring host is a per-session probe plus the live token: no compositor means the frame
    /// band keeps the ring, and `outlines=false` (alpha 0) means no ring at all.
    #[test]
    fn the_overlay_hosts_the_ring_only_when_it_is_visible() {
        assert!(outline_overlay_wanted(127));
        assert!(outline_overlay_wanted(255));
        assert!(!outline_overlay_wanted(0));
    }
}

#[cfg(test)]
mod outline_tune_gate_tests {
    use super::outline_tune_configured;
    use std::ffi::OsStr;

    /// The gate is the whole polling decision: unset or empty means no env lookup, no stat and no
    /// repaint per turn; a named path keeps the live tuning behaviour.
    #[test]
    fn only_a_non_empty_env_path_enables_the_tune() {
        assert!(!outline_tune_configured(None));
        assert!(!outline_tune_configured(Some(OsStr::new(""))));
        assert!(outline_tune_configured(Some(OsStr::new(
            "/tmp/flamewm-outline"
        ))));
    }
}

#[cfg(test)]
mod chrome_pacing_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn first_paint_is_always_due_and_later_ones_wait_one_interval() {
        let t0 = Instant::now();
        assert!(chrome_paint_due(None, t0));
        assert!(!chrome_paint_due(Some(t0), t0 + Duration::from_millis(15)));
        assert!(chrome_paint_due(Some(t0), t0 + MOVE_CHROME_INTERVAL));
    }

    #[test]
    fn a_burst_of_motions_paints_once_per_interval() {
        // 1000 motions at 1 kHz over one second: only ~60 paints fall due.
        let t0 = Instant::now();
        let mut last = None;
        let mut paints = 0;
        for step in 0..1000u64 {
            let now = t0 + Duration::from_millis(step);
            if chrome_paint_due(last, now) {
                last = Some(now);
                paints += 1;
            }
        }
        assert!((60..=63).contains(&paints), "paints={paints}");
    }

    #[test]
    fn wait_is_capped_to_the_next_tick_and_never_extended() {
        let t0 = Instant::now();
        let now = t0 + Duration::from_millis(5);
        assert_eq!(
            chrome_wait_cap(Some(t0), now, None),
            Some(Duration::from_millis(11))
        );
        assert_eq!(
            chrome_wait_cap(Some(t0), now, Some(Duration::from_millis(2))),
            Some(Duration::from_millis(2))
        );
        assert_eq!(
            chrome_wait_cap(Some(t0), t0 + Duration::from_millis(40), None),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn wait_is_none_without_a_pending_tick() {
        let now = Instant::now();
        assert_eq!(chrome_wait_cap(None, now, None), None);
        let held = Duration::from_millis(50);
        assert_eq!(chrome_wait_cap(None, now, Some(held)), Some(held));
    }
}
