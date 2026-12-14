//! Per-window decoration, extents, and move/resize state reads.
use super::*;

impl<C: Connection> Wm<'_, C> {
    pub(super) fn extents(&self) -> FrameExtents {
        FrameExtents::new(i32::from(self.titlebar_height()), 1)
            .with_inset(i32::from(self.outline_band()))
    }

    /// Outline band the frame paints into its own outermost pixels (`windowOutlineWidth`). The
    /// client window is placed this far inside the frame on the left, right and bottom edges, so
    /// the ring is geometrically outside the client and an application cannot cover it with its
    /// own shape. Zero when no ring is drawn, or when a compositing manager hosts the ring as an
    /// ARGB overlay over the client's own pixels.
    pub(super) fn outline_band(&self) -> u16 {
        let tokens = self.outline_tokens();
        if self.outline_overlay_available || tokens.surface_outline_alpha == 0 {
            return 0;
        }
        u16::try_from(tokens.surface_outline_width).unwrap_or(u16::MAX)
    }

    /// Effective Server titlebar band. The `titlebars` setting is the only authority;
    /// every geometry, shape and chrome read goes through it.
    pub(super) fn titlebar_height(&self) -> u16 {
        if crate::live_settings::titlebars() {
            self.config.titlebar_height
        } else {
            0
        }
    }

    /// Frame extents for a decoration owner. Only `Server` gets a Flame
    /// titlebar and border; `ClientSide`/`None` frames equal the client.
    pub(super) fn extents_for_decoration(&self, decoration: Decoration) -> FrameExtents {
        match decoration {
            Decoration::Server => self.extents(),
            Decoration::ClientSide | Decoration::None => FrameExtents::new(0, 0),
        }
    }

    pub(super) fn extents_for(&self, client: Window) -> FrameExtents {
        match self.clients.get(&client) {
            // Fullscreen has no chrome: the client is placed at the full frame size.
            Some(state) if state.is_fullscreen() => FrameExtents::new(0, 0),
            Some(state) => self.extents_for_decoration(state.decoration),
            None => self.extents_for_decoration(Decoration::Server),
        }
    }

    /// Reads `_MOTIF_WM_HINTS` and `_GTK_FRAME_EXTENTS` and decides who draws
    /// the frame. Conventions: Motif (Qt frameless, `OnlyOffice`, Electron) and
    /// GTK3/4 CSD (Firefox, GNOME apps) report client-drawn frames; Flame adds
    /// no titlebar, border or resize handles for them.
    pub(super) fn read_decoration(&self, window: Window, kind: WindowKind) -> Decoration {
        let (motif, gtk) = self.read_raw_decoration_hints(window);
        // Seed/refresh the raw-hint cache from this authoritative read. The
        // manage-time call is the seed, so a later unchanged `PropertyNotify`
        // compares against it without any extra X request.
        self.decoration_hints_cache
            .borrow_mut()
            .insert(window, (motif.clone(), gtk.clone()));
        decoration_policy(&DecorationHints {
            override_redirect: false,
            kind,
            motif_decorations: motif.as_deref().and_then(motif_decorations_field),
            gtk_frame_extents: gtk.as_deref().and_then(gtk_frame_extents),
        })
    }

    /// Fresh raw payloads of the notified hint property vs the cached ones.
    /// Reads only that one property (not the pipelined pair), so an unchanged
    /// notification costs one request instead of two plus the policy
    /// derivation. A missing cache entry counts as changed: the refresh
    /// seeds it. `read_cardinals` swallows reply errors as `None`, matching
    /// the `None` an absent property yields in `read_raw_decoration_hints`.
    pub(super) fn decoration_hints_changed(&self, client: Window, atom: Atom) -> bool {
        let is_motif = atom == self.atoms.motif_wm_hints;
        let fresh = self.read_cardinals(client, atom, if is_motif { 5 } else { 4 });
        let cached = self
            .decoration_hints_cache
            .borrow()
            .get(&client)
            .map(|(motif, gtk)| if is_motif { motif } else { gtk })
            .cloned();
        cached.as_ref() != Some(&fresh)
    }

    fn read_raw_decoration_hints(&self, window: Window) -> (Option<Vec<u32>>, Option<Vec<u32>>) {
        // Both hint requests are sent before either reply is awaited: one round trip, not two.
        let motif_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atoms.motif_wm_hints,
                AtomEnum::ANY,
                0,
                5,
            )
            .ok();
        let gtk_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atoms.gtk_frame_extents,
                AtomEnum::ANY,
                0,
                4,
            )
            .ok();
        let motif = motif_cookie
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| {
                reply
                    .value32()
                    .map(std::iter::Iterator::collect::<Vec<u32>>)
            });
        let gtk = gtk_cookie
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| {
                reply
                    .value32()
                    .map(std::iter::Iterator::collect::<Vec<u32>>)
            });
        (motif, gtk)
    }

    pub(super) fn read_cardinals(&self, window: Window, atom: Atom, len: u32) -> Option<Vec<u32>> {
        self.conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, len)
            .ok()?
            .reply()
            .ok()?
            .value32()
            .map(std::iter::Iterator::collect)
    }

    /// `PropertyNotify` on Motif/GTK hints: re-evaluate and rebuild in place.
    /// The client area stays fixed; the frame grows or shrinks by the
    /// titlebar, so nothing is unmapped or remapped.
    pub(super) fn refresh_decoration(&mut self, client: Window) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        let (old, kind) = (state.decoration, state.kind);
        let new = self.read_decoration(client, kind);
        if new == old {
            return Ok(());
        }
        let old_ext = self.extents_for_decoration(old);
        let new_ext = self.extents_for_decoration(new);
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        let outer = state.outer;
        let y = outer.y + old_ext.titlebar_h - new_ext.titlebar_h;
        let height = (outer.height as i32 - old_ext.titlebar_h + new_ext.titlebar_h).max(1);
        state.decoration = new;
        state.set_outer(Rect::new(outer.x, y, outer.width, height as u32));
        if let Some(resources) = self.registry.lookup_by_client(client) {
            for xid in resources.children() {
                if input_child_mapped(
                    new,
                    resources.region_of(xid),
                    crate::live_settings::titlebars(),
                    state.is_fullscreen(),
                ) {
                    self.conn.map_window(xid)?;
                } else {
                    self.conn.unmap_window(xid)?;
                }
            }
        }
        self.apply_frame_geometry(client)?;
        self.layout_input_children(client)?;
        self.set_frame_extents(client)?;
        self.paint_chrome(client)?;
        self.mark_windows();
        Ok(())
    }

    /// `_NET_WM_MOVERESIZE` from the client's own header bar or edges.
    /// Directions 0-7 are the edges/corners, 8 is move; keyboard (9-10) and
    /// cancel (11) are not honoured. Starts the same frame reducer press that
    /// a real button press would, so the existing pointer grab drives it.
    pub(super) fn begin_client_moveresize(
        &mut self,
        client: Window,
        pointer: RootPoint,
        direction: u32,
    ) -> Result<(), ReplyError> {
        const MOVERESIZE_MOVE: u32 = 8;
        let want = match direction {
            MOVERESIZE_MOVE => FrameRegion::TitleDrag,
            0..=7 => FrameRegion::Resize(resize_edges_for_direction(direction)),
            _ => return Ok(()),
        };
        if self
            .sessions
            .get(&client)
            .is_some_and(|session| !session.session.is_idle())
        {
            return Ok(());
        }
        let Some(resources) = self.registry.lookup_by_client(client) else {
            return Ok(());
        };
        let Some(source) = resources.children().into_iter().find(|xid| {
            self.registry
                .lookup_by_xid(*xid)
                .is_some_and(|target| target.region == want)
        }) else {
            return Ok(());
        };
        self.focus(client)?;
        self.reduce_and_execute(client, FrameEvent::Press { source, pointer })
    }
}
