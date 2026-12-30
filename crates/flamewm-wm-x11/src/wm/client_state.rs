use super::*;

/// Pure dedup decision for synthetic `ConfigureNotify`: only a payload the client
/// has not already been sent is worth a `SendEvent` round trip and a client wakeup.
#[must_use]
pub(crate) fn notify_payload_changed(
    last: Option<(i16, i16, u16, u16)>,
    payload: (i16, i16, u16, u16),
) -> bool {
    last != Some(payload)
}

/// `_NET_FRAME_EXTENTS` answer for a window that is not managed yet. Client-drawn decorations
/// (Motif/GTK CSD, or no decoration) keep zero extents; a server-drawn frame reports `floating`.
#[must_use]
pub(crate) fn pre_map_frame_extents(decoration: Decoration, floating: [u32; 4]) -> [u32; 4] {
    match decoration {
        Decoration::Server => floating,
        Decoration::ClientSide | Decoration::None => [0; 4],
    }
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn set_wm_state(&self, client: Window, state: u32) -> Result<(), ReplyError> {
        self.conn.change_property32(
            PropMode::REPLACE,
            client,
            self.atoms.wm_state,
            self.atoms.wm_state,
            &[state, 0],
        )?;
        Ok(())
    }

    pub(super) fn publish_window_state(&self, client: Window) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        let mut values = Vec::with_capacity(3);
        if state.minimized {
            values.push(self.atoms.net_wm_state_hidden);
        }
        if state.is_maximized() {
            values.push(self.atoms.net_wm_state_maximized_vert);
            values.push(self.atoms.net_wm_state_maximized_horz);
        }
        if state.is_fullscreen() {
            values.push(self.atoms.net_wm_state_fullscreen);
        }
        if state.sticky {
            values.push(self.atoms.net_wm_state_sticky);
        }
        // The WM-owned stacking layer is part of the published state; a rewrite must not drop it.
        match self.stack_layers.get(&client) {
            Some(stack_layer::StackLayer::Above) => values.push(self.atoms.net_wm_state_above),
            Some(stack_layer::StackLayer::Below) => values.push(self.atoms.net_wm_state_below),
            None => {}
        }
        // Client-owned flags the WM reads back (`skip_taskbar`, `attention`) survive this rewrite.
        let current = self.cached_net_wm_state(client)?;
        for atom in current.iter().copied() {
            let kept = atom == self.atoms.net_wm_state_skip_taskbar
                || atom == self.atoms.net_wm_state_demands_attention
                || atom == self.atoms.net_wm_state_focused;
            if kept && !values.contains(&atom) {
                values.push(atom);
            }
        }
        // Same content already on the window: skip the write and its PropertyNotify.
        if values == current {
            return Ok(());
        }
        self.conn.change_property32(
            PropMode::REPLACE,
            client,
            self.atoms.net_wm_state,
            AtomEnum::ATOM,
            &values,
        )?;
        self.store_net_wm_state(client, values);
        Ok(())
    }

    /// Answers `_NET_REQUEST_FRAME_EXTENTS` for `window`. A managed client gets its current
    /// extents. An unmanaged one (asking before its map) gets the extents its frame will have
    /// when floating, so the client can size itself before the WM manages it.
    pub(super) fn answer_frame_extents_request(
        &mut self,
        window: Window,
    ) -> Result<(), ReplyError> {
        if self.clients.contains_key(&window) {
            return self.set_frame_extents(window);
        }
        let decoration = self.read_decoration(window, WindowKind::Normal);
        let floating = frame_extents_for_mode(
            PlacementMode::Floating,
            self.config.frame_border,
            self.titlebar_height(),
            self.outline_band(),
        );
        let extents = pre_map_frame_extents(decoration, floating);
        self.conn.change_property32(
            PropMode::REPLACE,
            window,
            self.atoms.net_frame_extents,
            AtomEnum::CARDINAL,
            &extents,
        )?;
        Ok(())
    }

    /// `_NET_WM_ALLOWED_ACTIONS`: the EWMH actions this WM honours. GTK (Firefox) reads it
    /// before offering maximize/resize affordances; it was never published, so those were hidden.
    pub(super) fn publish_allowed_actions(&self, client: Window) -> Result<(), ReplyError> {
        let values = [
            self.atoms.net_wm_action_move,
            self.atoms.net_wm_action_resize,
            self.atoms.net_wm_action_minimize,
            self.atoms.net_wm_action_maximize_horz,
            self.atoms.net_wm_action_maximize_vert,
            self.atoms.net_wm_action_fullscreen,
            self.atoms.net_wm_action_close,
            self.atoms.net_wm_action_change_desktop,
        ];
        self.conn.change_property32(
            PropMode::REPLACE,
            client,
            self.atoms.net_wm_allowed_actions,
            AtomEnum::ATOM,
            &values,
        )?;
        Ok(())
    }

    /// `_NET_FRAME_EXTENTS` (EWMH: left, right, top, bottom). Client-drawn
    /// frames publish zeros: Flame adds no frame, so the window is its own
    /// visible area and GTK's `_GTK_FRAME_EXTENTS` stays client-owned.
    /// Effective X border for `client`'s frame: the configured border only
    /// while floating, zero for snapped/maximized/fullscreen frames.
    pub(super) fn effective_frame_border(&self, client: Window) -> u16 {
        let configured = self.config.frame_border;
        self.clients.get(&client).map_or(configured, |state| {
            frame_border_for_mode(state.placement.mode, configured)
        })
    }

    pub(super) fn set_frame_extents(&mut self, client: Window) -> Result<(), ReplyError> {
        let mode = self
            .clients
            .get(&client)
            .map_or(PlacementMode::Floating, |state| state.placement.mode);
        let extents = match self.clients.get(&client).map(|state| state.decoration) {
            None | Some(Decoration::Server) => frame_extents_for_mode(
                mode,
                self.config.frame_border,
                self.titlebar_height(),
                self.outline_band(),
            ),
            Some(Decoration::ClientSide | Decoration::None) => [0; 4],
        };
        if !frame_extents_needs_publish(&self.frame_extents_published, client, extents) {
            return Ok(());
        }
        self.conn.change_property32(
            PropMode::REPLACE,
            client,
            self.atoms.net_frame_extents,
            AtomEnum::CARDINAL,
            &extents,
        )?;
        self.frame_extents_published.insert(client, extents);
        Ok(())
    }

    pub(super) fn send_configure_notify(&self, client: Window) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        // Synthetic contract owned by configure policy: current client-root
        // geometry; the frame is never moved by a notify.
        let notify = configure::synthetic_notify_for(
            state.outer.x,
            state.outer.y,
            state.outer.width.max(1) as i32,
            state.outer.height.max(1) as i32,
            self.extents_for(client),
        );
        let payload = (
            clamp_i16(notify.x),
            clamp_i16(notify.y),
            clamp_u16(notify.w),
            clamp_u16(notify.h),
        );
        // The client already holds exactly this geometry: a second identical event only
        // costs a server round trip and a client wakeup.
        if !notify_payload_changed(state.notified.get(), payload) {
            return Ok(());
        }
        configure_bump!(synthetic, synthetic_total);
        self.send_notify_event(client, payload.0, payload.1, payload.2, payload.3)?;
        Ok(())
    }

    pub(super) fn send_notify_event(
        &self,
        client: Window,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
    ) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        // The interactive executor also emits NotifyClientRoot directly; one cache
        // covers both paths so repeated drag frames cannot wake the client twice.
        let payload = (x, y, width, height);
        if !notify_payload_changed(state.notified.get(), payload) {
            return Ok(());
        }
        let event = ConfigureNotifyEvent {
            response_type: CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: client,
            window: client,
            above_sibling: 0,
            x,
            y,
            width,
            height,
            border_width: 0,
            override_redirect: false,
        };
        self.conn
            .send_event(false, client, EventMask::STRUCTURE_NOTIFY, event)?;
        // Recorded only after the event was accepted, so a failed send is retried.
        state.notified.set(Some(payload));
        Ok(())
    }

    pub(super) fn clear_frame_shape(
        &mut self,
        frame: Window,
        outer: crate::geometry::Rect,
        floating: bool,
    ) -> Result<(), ReplyError> {
        use x11rb::protocol::shape::{SK as ShapeSk, SO as ShapeOp};
        // One silhouette: whenever an outline is drawn the frame's bounding/clip regions and the
        // client mask use the exact arc the ring rasterises on, so the server cannot clip the
        // ring's outermost corner pixels. Only a frame with no outline keeps the +1 fallback mask.
        // `outline_tokens` also carries the INTERNAL live tune, so a tuned width/alpha is part of
        // the cache key and re-shapes on change.
        let tokens = self.outline_tokens();
        let outline = tokens.surface_outline_alpha > 0 && tokens.surface_outline_width > 0;
        // Every shape writer (ApplyShape, manage, decoration change) comes through
        // here, so this one check covers all emitters. Only the state of the
        // ManagedClient owning `frame` is consulted and updated.
        let key = crate::client::ShapeKey {
            frame,
            width: outer.width,
            height: outer.height,
            floating,
            tokens,
        };
        let owner = self
            .frame_to_client
            .get(&frame)
            .and_then(|client| self.clients.get(client));
        if owner.is_some_and(|c| c.shaped == Some(key)) {
            return Ok(());
        }
        let owner_client = owner.map(|c| c.client);
        let server_decoration = owner.is_some_and(|c| c.decoration == Decoration::Server);
        // One band owner: the extents carry the outline band the client window is placed inside,
        // so the frame band path needs no extra reserve in the mask. A compositing-manager overlay
        // draws over the client's own pixels instead (client keeps its full rect), and a
        // client-side frame *is* the client rect, so only the latter still reserves the band
        // inside its own mask.
        let band = owner_client.map_or(0, |client| {
            u16::try_from(self.extents_for(client).inset).unwrap_or(0)
        });
        let overlay_ring = server_decoration && self.outline_overlay_available && outline;
        let ring = if band > 0 || overlay_ring || !outline {
            0
        } else {
            tokens.surface_outline_width
        };
        let radius = u32::from(crate::frame::geometry_shape::scaled_corner_radius(
            floating,
            tokens.style,
            self.titlebar_height(),
        ));
        let rects = crate::frame::geometry_shape::bounding_rectangles_with_titlebar(
            outer,
            floating,
            tokens.style,
            self.titlebar_height(),
            outline,
        );
        self.conn.shape_rectangles(
            ShapeOp::SET,
            ShapeSk::BOUNDING,
            ClipOrdering::UNSORTED,
            frame,
            0,
            0,
            &rects,
        )?;
        // The child client is not clipped by the frame's bounding shape alone;
        // set the clip region to the same rounded spans so client pixels cannot
        // fill the transparent corner notches.
        self.conn.shape_rectangles(
            ShapeOp::SET,
            ShapeSk::CLIP,
            ClipOrdering::UNSORTED,
            frame,
            0,
            0,
            &rects,
        )?;
        // The client is a child window with its own square pixels. Intersect
        // its shape with the frame's bottom-corner arcs so the rounded corner
        // is actually visible. The client shape is
        // reset to the full client rect first, so a grown frame is not left with
        // the smaller shape from the previous mask; any app-set client shape is
        // replaced by this reset.
        let Some(client) = owner_client else {
            return Ok(());
        };
        // The client window is placed `band` px inside the frame (left, right and bottom), so the
        // ring band is geometrically outside it and no client shape can cover it. `ring` is the
        // band still inside the client rect (client-side frame only); both are 0 when a
        // compositing-manager overlay composites the ring over the client's own pixels.
        // The client's own titlebar band: zero for fullscreen (extents_for), where the client is
        // placed at the frame origin. Using the global titlebar height here shrinks the client mask
        // by that band at the bottom, so the bottom rows of a fullscreen client take no input.
        let titlebar_h = u16::try_from(self.extents_for(client).titlebar_h).unwrap_or(0);
        let (cw, ch) = crate::frame::geometry_shape::client_area_size(outer, titlebar_h, band);
        // Reset to the full client rect first: intersecting with the previous mask can only
        // shrink, so a grown frame would keep the old, smaller client shape. Also used to
        // restore an unshaped client below.
        let full = [x11rb::protocol::xproto::Rectangle {
            x: 0,
            y: 0,
            width: cw.min(u32::from(u16::MAX)) as u16,
            height: ch.min(u32::from(u16::MAX)) as u16,
        }];
        let mut applied = None;
        if (radius > 0 || ring > 0) && cw > 0 && ch > 0 {
            // Sampled from the frame's own mask so the bottom arcs coincide instead of drifting
            // one row above them. `titlebar_h == 0` also rounds the client's top corners.
            let mask = crate::frame::geometry_shape::client_rounded_rectangles(
                outer.width,
                outer.height,
                titlebar_h,
                radius,
                u32::from(band),
                ring,
                outline,
            );
            self.conn.shape_rectangles(
                ShapeOp::SET,
                ShapeSk::BOUNDING,
                ClipOrdering::UNSORTED,
                client,
                0,
                0,
                &full,
            )?;
            self.conn.shape_rectangles(
                ShapeOp::INTERSECT,
                ShapeSk::BOUNDING,
                ClipOrdering::UNSORTED,
                client,
                0,
                0,
                &mask,
            )?;
            self.rounded_clients.insert(client);
            applied = self.client_bounding_region(client);
        } else if self.rounded_clients.remove(&client) {
            // Restore the unshaped client when the decoration turns square.
            self.conn.shape_rectangles(
                ShapeOp::SET,
                ShapeSk::BOUNDING,
                ClipOrdering::UNSORTED,
                client,
                0,
                0,
                &full,
            )?;
            applied = self.client_bounding_region(client);
        }
        if let Some(client) = self.frame_to_client.get(&frame).copied()
            && let Some(state) = self.clients.get_mut(&client)
        {
            // Record the region the server actually stored: a `ShapeNotify` carrying it came from
            // this write, so `handle_client_shape` ignores it instead of re-applying in a loop.
            if applied.is_some() {
                state.client_shape = applied;
            }
            state.shaped = Some(key);
        }
        Ok(())
    }

    /// A managed client replaced its own `XShape` bounding region after the WM installed the corner
    /// mask. The mask is the WM's: a shape-backed client (one that shapes its own top-level window
    /// on its first draw) would otherwise silently cover the frame's bottom arc, and the
    /// `ManagedClient::shaped` cache would keep every later apply from restoring it. A region that
    /// is not the one the WM wrote is therefore re-asserted.
    pub(super) fn handle_client_shape(&mut self, window: Window) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&window) else {
            // Frame windows and unmanaged clients are not observed.
            return Ok(());
        };
        let (frame, outer, rounded) = (state.frame, state.outer, state.has_rounded_frame());
        let Some(live) = self.client_bounding_region(window) else {
            return Ok(());
        };
        if !crate::frame::geometry_shape::client_shape_needs_reassert(
            state.client_shape.as_deref(),
            &live,
        ) {
            return Ok(());
        }
        if let Some(state) = self.clients.get_mut(&window) {
            state.shaped = None;
        }
        self.clear_frame_shape(frame, outer, rounded)
    }

    /// The client's live bounding region as the server normalised it. `None` when the window is
    /// gone or the request fails, so a destroyed client never fails an event dispatch.
    fn client_bounding_region(
        &self,
        window: Window,
    ) -> Option<Vec<x11rb::protocol::xproto::Rectangle>> {
        use x11rb::protocol::shape::SK as ShapeSk;
        let reply = self
            .conn
            .shape_get_rectangles(window, ShapeSk::BOUNDING)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.rectangles)
    }

    /// Native EWMH icon only. A missing/invalid native property leaves an
    /// empty slot while the catalog fallback is resolved asynchronously.
    pub(super) fn read_native_frame_icon(
        &self,
        client: Window,
    ) -> (Option<chrome::IconImage>, Option<String>) {
        native_frame_icon(finish_net_wm_icon(self.request_net_wm_icon(client)))
    }

    pub(super) fn request_net_wm_icon(&self, client: Window) -> PropertyRequest<'_, C> {
        self.conn.get_property(
            false,
            client,
            self.atoms.net_wm_icon,
            AtomEnum::CARDINAL,
            0,
            chrome::MAX_ICON_CARDINALS,
        )
    }

    /// Parsed `WM_CLASS` identity (instance, class) for one client. The raw
    /// property holds two NUL-separated Latin-1 strings: instance first,
    /// class second. Cached on the owner at manage time; paint never reads
    /// the property.
    pub(super) fn wm_identity(&self, client: Window) -> (String, String) {
        self.finish_wm_identity(client, self.request_wm_class(client))
    }

    pub(super) fn request_wm_class(&self, client: Window) -> PropertyRequest<'_, C> {
        request_property_page(
            self.conn,
            client,
            AtomEnum::WM_CLASS.into(),
            AtomEnum::STRING.into(),
            0,
        )
    }

    pub(super) fn finish_wm_identity(
        &self,
        client: Window,
        first: PropertyRequest<'_, C>,
    ) -> (String, String) {
        let raw = finish_full_property(
            self.conn,
            first,
            client,
            AtomEnum::WM_CLASS.into(),
            AtomEnum::STRING.into(),
        )
        .unwrap_or_default();
        let (instance, class) = parse_wm_class(&raw);
        (instance.into_owned(), class.into_owned())
    }

    pub(super) fn read_title(&self, client: Window) -> Result<String, ReplyError> {
        // The legacy WM_NAME is requested only when _NET_WM_NAME is empty. Modern clients set the
        // UTF-8 name, so a title notify costs one GetProperty instead of two; the fallback then
        // adds one round trip only for the clients that need it.
        self.finish_title(client, self.request_net_wm_name(client), || {
            wm_name_bytes(self.request_wm_name(client))
        })
    }

    pub(super) fn request_net_wm_name(&self, client: Window) -> PropertyRequest<'_, C> {
        request_property_page(
            self.conn,
            client,
            self.atoms.net_wm_name,
            self.atoms.utf8_string,
            0,
        )
    }

    pub(super) fn request_wm_name(&self, client: Window) -> PropertyRequest<'_, C> {
        self.conn
            .get_property(false, client, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 1024)
    }

    pub(super) fn finish_title(
        &self,
        client: Window,
        first: PropertyRequest<'_, C>,
        wm_name: impl FnOnce() -> Result<Vec<u8>, ReplyError>,
    ) -> Result<String, ReplyError> {
        let utf8 = finish_full_property(
            self.conn,
            first,
            client,
            self.atoms.net_wm_name,
            self.atoms.utf8_string,
        )?;
        let value = title_bytes_or_fallback(utf8, wm_name)?;
        Ok(title_text(&value))
    }

    pub(super) fn read_transient_for(&self, client: Window) -> Result<Option<Window>, ReplyError> {
        self.finish_transient_for(self.request_transient_for(client))
    }

    pub(super) fn request_transient_for(&self, client: Window) -> PropertyRequest<'_, C> {
        self.conn.get_property(
            false,
            client,
            AtomEnum::WM_TRANSIENT_FOR,
            AtomEnum::WINDOW,
            0,
            1,
        )
    }

    pub(super) fn finish_transient_for(
        &self,
        request: PropertyRequest<'_, C>,
    ) -> Result<Option<Window>, ReplyError> {
        let reply = request?.reply()?;
        Ok(reply
            .value32()
            .and_then(|mut values| values.next())
            .and_then(|window| specific_transient_parent(window, self.screen().root)))
    }

    pub(super) fn client_for(&self, window: Window) -> Option<Window> {
        if self.clients.contains_key(&window) {
            Some(window)
        } else if let Some(client) = self.frame_to_client.get(&window).copied() {
            Some(client)
        } else {
            self.registry
                .lookup_by_xid(window)
                .map(|target| target.client)
        }
    }

    pub(super) fn live_pointer_grab_target(&self, requested: Window) -> Option<Window> {
        let client = self.frame_to_client.get(&requested).copied()?;
        let state = self.clients.get(&client)?;
        let resources = self.registry.lookup_by_client(client)?;
        (state.frame == resources.frame && pointer_grab_target(requested, resources))
            .then_some(requested)
    }

    pub(super) fn read_hints(&self, client: Window) -> ClientSizeHints {
        finish_hints(self.request_hints(client))
    }

    pub(super) fn request_hints(&self, client: Window) -> PropertyRequest<'_, C> {
        self.conn.get_property(
            false,
            client,
            AtomEnum::WM_NORMAL_HINTS,
            AtomEnum::ANY,
            0,
            18,
        )
    }
}

/// A sent `GetProperty`, or the error that kept it from being sent.
pub(super) type PropertyRequest<'c, C> = Result<
    x11rb::cookie::Cookie<'c, C, x11rb::protocol::xproto::GetPropertyReply>,
    x11rb::errors::ConnectionError,
>;

pub(super) fn finish_hints<C: Connection>(request: PropertyRequest<'_, C>) -> ClientSizeHints {
    request
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .and_then(|reply| reply.value32().map(std::iter::Iterator::collect::<Vec<_>>))
        .map_or_else(ClientSizeHints::default, |values| {
            ClientSizeHints::parse(&values)
        })
}

pub(super) fn wm_name_bytes<C: Connection>(
    request: PropertyRequest<'_, C>,
) -> Result<Vec<u8>, ReplyError> {
    Ok(request?.reply()?.value)
}

pub(super) fn finish_net_wm_icon<C: Connection>(
    request: PropertyRequest<'_, C>,
) -> Result<Option<chrome::IconImage>, &'static str> {
    let reply = request
        .map_err(|_| "get-property-failed")?
        .reply()
        .map_err(|_| "get-property-reply-failed")?;
    let cardinals = reply.value32().map_or_else(Vec::new, Iterator::collect);
    if cardinals.is_empty() {
        return Ok(None);
    }
    chrome::parse_net_wm_icon(&cardinals)
        .map(Some)
        .ok_or("invalid-payload")
}

/// The frame icon and, when there is none, why.
pub(super) fn native_frame_icon(
    icon: Result<Option<chrome::IconImage>, &'static str>,
) -> (Option<chrome::IconImage>, Option<String>) {
    match icon {
        Ok(Some(icon)) => (Some(icon), None),
        Ok(None) => (None, Some("native-icon-absent".to_owned())),
        Err(reason) => (None, Some(reason.to_owned())),
    }
}

/// Pure: the title bytes to use. The UTF-8 `_NET_WM_NAME` value wins whenever it is non-empty;
/// the legacy `WM_NAME` reply is consulted only when it is empty. The fallback is lazy so a
/// failed legacy reply matters only when it is actually needed.
pub(super) fn title_bytes_or_fallback<E>(
    primary: Vec<u8>,
    fallback: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, E> {
    if primary.is_empty() {
        fallback()
    } else {
        Ok(primary)
    }
}

/// Largest window property read in full. A longer value is cut here, on a character boundary.
const PROPERTY_CAP_BYTES: usize = 64 * 1024;
/// CARD32 units requested per page: 4096 bytes, the single-request read this replaces.
const PROPERTY_PAGE_UNITS: u32 = 1024;

/// Reads a whole window property: the first page, then further pages while the server reports
/// bytes left, up to [`PROPERTY_CAP_BYTES`]. A short value still costs one round trip.
pub(super) fn read_full_property<C: Connection>(
    conn: &C,
    window: Window,
    property: Atom,
    property_type: Atom,
) -> Result<Vec<u8>, ReplyError> {
    let first = request_property_page(conn, window, property, property_type, 0);
    finish_full_property(conn, first, window, property, property_type)
}

fn request_property_page<C: Connection>(
    conn: &C,
    window: Window,
    property: Atom,
    property_type: Atom,
    offset: u32,
) -> PropertyRequest<'_, C> {
    conn.get_property(
        false,
        window,
        property,
        property_type,
        offset,
        PROPERTY_PAGE_UNITS,
    )
}

/// `read_full_property` whose first page was already requested.
fn finish_full_property<C: Connection>(
    conn: &C,
    first: PropertyRequest<'_, C>,
    window: Window,
    property: Atom,
    property_type: Atom,
) -> Result<Vec<u8>, ReplyError> {
    let mut first = Some(first);
    assemble_property_pages(
        PROPERTY_CAP_BYTES,
        |offset| -> Result<(Vec<u8>, u32), ReplyError> {
            let request = first.take().unwrap_or_else(|| {
                request_property_page(conn, window, property, property_type, offset)
            });
            let reply = request?.reply()?;
            Ok((reply.value, reply.bytes_after))
        },
    )
}

/// Pure: assembles a property from its pages. `fetch(offset_units)` returns the page that starts at
/// that offset (in CARD32 units) and the bytes the server still holds after it. Stops at the last
/// page, or at `cap_bytes`, where the cut is moved back to a character boundary.
pub(super) fn assemble_property_pages<E>(
    cap_bytes: usize,
    mut fetch: impl FnMut(u32) -> Result<(Vec<u8>, u32), E>,
) -> Result<Vec<u8>, E> {
    let mut out = Vec::new();
    loop {
        // Every page before the last is a whole number of CARD32 units, so this offset is exact.
        let offset = u32::try_from(out.len() / 4).unwrap_or(u32::MAX);
        let (page, bytes_after) = fetch(offset)?;
        out.extend_from_slice(&page);
        if bytes_after == 0 || page.is_empty() || out.len() >= cap_bytes {
            break;
        }
    }
    // A complete value that ends exactly on a character is left whole by `utf8_cut`.
    if out.len() >= cap_bytes {
        out.truncate(utf8_cut(&out, cap_bytes));
    }
    Ok(out)
}

/// Pure: the length of the longest prefix of `bytes`, at most `cut` long, that does not end inside a
/// UTF-8 sequence. The data past `cut` is treated as missing, so a character that `cut` splits is
/// dropped even when `cut` is exactly the end of `bytes`.
pub(super) fn utf8_cut(bytes: &[u8], cut: usize) -> usize {
    let cut = cut.min(bytes.len());
    // A UTF-8 character is at most 4 bytes, so its lead byte is among the 4 bytes before `cut`.
    let lead = (cut.saturating_sub(4)..cut)
        .rev()
        .find(|&index| (bytes[index] & 0xC0) != 0x80);
    match lead {
        Some(start) => {
            let width = match bytes[start] {
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF7 => 4,
                _ => 1,
            };
            if start + width > cut { start } else { cut }
        }
        None => cut,
    }
}

/// Pure: window title text from raw property bytes (lossy UTF-8, NUL padding removed).
pub(super) fn title_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_matches('\0').to_owned()
}

/// Pure: the parent a `WM_TRANSIENT_FOR` value names. `0` and the root window name no parent: ICCCM
/// 4.1.2.6 reads the root as a group transient, so such a window places and takes rules like any
/// top-level window. `KWin` keeps the root as a group transient too
/// (`.vendor/kwin-master/src/x11window.cpp`, `verifyTransientFor`); `placement.cpp` places an X11
/// window by its type and policy, not by that group state.
pub(super) fn specific_transient_parent(window: Window, root: Window) -> Option<Window> {
    (window != 0 && window != root).then_some(window)
}

#[cfg(test)]
mod transient_parent_tests {
    use super::specific_transient_parent;

    #[test]
    fn zero_and_root_name_no_parent() {
        assert_eq!(specific_transient_parent(0, 1), None);
        assert_eq!(specific_transient_parent(1, 1), None);
        assert_eq!(specific_transient_parent(42, 1), Some(42));
    }
}

#[cfg(test)]
mod title_read_tests {
    use super::{title_bytes_or_fallback, title_text};

    #[test]
    fn utf8_name_wins_and_legacy_is_not_consulted() {
        let mut consulted = false;
        let picked = title_bytes_or_fallback::<&str>(b"Editor".to_vec(), || {
            consulted = true;
            Ok(b"legacy".to_vec())
        });
        assert_eq!(picked, Ok(b"Editor".to_vec()));
        assert!(!consulted);
    }

    #[test]
    fn empty_utf8_name_falls_back_to_legacy_name() {
        let picked = title_bytes_or_fallback::<&str>(Vec::new(), || Ok(b"Legacy".to_vec()));
        assert_eq!(picked, Ok(b"Legacy".to_vec()));
    }

    #[test]
    fn failed_legacy_reply_surfaces_only_when_needed() {
        let failed = title_bytes_or_fallback::<&str>(Vec::new(), || Err("reply failed"));
        assert_eq!(failed, Err("reply failed"));
        let unused = title_bytes_or_fallback::<&str>(b"Kept".to_vec(), || Err("reply failed"));
        assert_eq!(unused, Ok(b"Kept".to_vec()));
    }

    #[test]
    fn title_text_strips_nul_padding_and_is_lossy() {
        assert_eq!(title_text(b"Notes\0\0"), "Notes");
        assert_eq!(title_text(&[0x61, 0xff, 0x62]), "a\u{fffd}b");
    }
}

#[cfg(test)]
mod property_page_tests {
    use super::{assemble_property_pages, utf8_cut};

    /// Serves `bytes` the way a server does: pages of at most 4096 bytes, and `bytes_after` for the
    /// rest. `offset` is in CARD32 units, as the protocol has it.
    fn serve(bytes: &[u8]) -> impl FnMut(u32) -> Result<(Vec<u8>, u32), ()> + '_ {
        move |offset| {
            let start = offset as usize * 4;
            let end = (start + 4096).min(bytes.len());
            let after = u32::try_from(bytes.len() - end).expect("test property fits in u32");
            Ok((bytes[start..end].to_vec(), after))
        }
    }

    #[test]
    fn title_longer_than_one_page_is_returned_whole() {
        let title = "x".repeat(5000);
        let got: Vec<u8> = assemble_property_pages(65_536, serve(title.as_bytes())).unwrap();
        assert_eq!(got, title.as_bytes());
    }

    #[test]
    fn multibyte_title_longer_than_one_page_is_returned_whole() {
        let title = "é".repeat(2500);
        let got: Vec<u8> = assemble_property_pages(65_536, serve(title.as_bytes())).unwrap();
        assert_eq!(String::from_utf8(got).unwrap(), title);
    }

    #[test]
    fn cut_at_the_cap_falls_on_a_character_boundary() {
        // "a" then two-byte characters: byte 65 536 is the second byte of a character.
        let title = format!("a{}", "é".repeat(40_000));
        let got: Vec<u8> = assemble_property_pages(65_536, serve(title.as_bytes())).unwrap();
        assert_eq!(got.len(), 65_535);
        assert!(std::str::from_utf8(&got).is_ok());
    }

    #[test]
    fn cut_at_the_cap_keeps_a_whole_character_that_ends_on_it() {
        // A plain ASCII title cut exactly at the cap keeps all of its bytes.
        let title = "b".repeat(70_000);
        let got: Vec<u8> = assemble_property_pages(65_536, serve(title.as_bytes())).unwrap();
        assert_eq!(got.len(), 65_536);
    }

    #[test]
    fn error_from_a_page_is_returned_as_is() {
        let result = assemble_property_pages(65_536, |_| Err::<(Vec<u8>, u32), _>("reply failed"));
        assert_eq!(result, Err("reply failed"));
    }

    #[test]
    fn utf8_cut_backs_up_over_a_split_character() {
        // "a" then "é" (C3 A9): a cut after the lead byte drops the whole "é".
        assert_eq!(utf8_cut("aé".as_bytes(), 2), 1);
        assert_eq!(utf8_cut("aé".as_bytes(), 3), 3);
        // A four-byte character ("😀") cut after its first byte drops it entirely.
        assert_eq!(utf8_cut("😀".as_bytes(), 1), 0);
        assert_eq!(utf8_cut("😀".as_bytes(), 4), 4);
    }

    #[test]
    fn utf8_cut_is_the_identity_away_from_a_split() {
        assert_eq!(utf8_cut(b"abc", 2), 2);
        assert_eq!(utf8_cut(b"abc", 0), 0);
        assert_eq!(utf8_cut(b"ab", 10), 2);
    }
}

#[cfg(test)]
mod notify_dedup_tests {
    use super::notify_payload_changed;

    #[test]
    fn identical_notify_payload_is_not_sent_twice() {
        let payload = (10, 20, 300, 200);
        assert!(notify_payload_changed(None, payload));
        assert!(!notify_payload_changed(Some(payload), payload));
        assert!(notify_payload_changed(Some((10, 21, 300, 200)), payload));
        assert!(notify_payload_changed(Some((10, 20, 301, 200)), payload));
    }
}

#[cfg(test)]
mod frame_extents_request_tests {
    use super::*;

    #[test]
    fn server_frame_reports_floating_extents_before_map() {
        assert_eq!(
            pre_map_frame_extents(Decoration::Server, [4, 4, 30, 4]),
            [4, 4, 30, 4]
        );
    }

    #[test]
    fn client_drawn_frame_reports_zero_extents_before_map() {
        assert_eq!(
            pre_map_frame_extents(Decoration::ClientSide, [4, 4, 30, 4]),
            [0; 4]
        );
        assert_eq!(
            pre_map_frame_extents(Decoration::None, [4, 4, 30, 4]),
            [0; 4]
        );
    }
}
