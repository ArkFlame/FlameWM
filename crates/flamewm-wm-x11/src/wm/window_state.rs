//! Per-window decoration, extents, and move/resize state reads.
use super::client_state::PropertyRequest;
use super::*;

/// `_NET_WM_MOVERESIZE` direction that asks the WM to cancel the move or resize in progress.
pub(super) const NET_MOVERESIZE_CANCEL: u32 = 11;

/// Result of comparing a fresh decoration hint property with the cached raw payload.
pub(super) enum DecorationHintChange {
    /// Fresh payload equals the cached one.
    Unchanged,
    /// Fresh payload differs; carries the payload read for the notified property.
    Changed(Option<Vec<u32>>),
}

/// Chrome a frame carries for `decoration` in the given fullscreen state. `server` is the Flame
/// titlebar and border band. Fullscreen has no chrome whichever owner drew it, so the client is
/// placed at the full frame size.
pub(super) fn chrome_extents(
    fullscreen: bool,
    decoration: Decoration,
    server: FrameExtents,
) -> FrameExtents {
    match (fullscreen, decoration) {
        (false, Decoration::Server) => server,
        (true, _) | (false, Decoration::ClientSide | Decoration::None) => FrameExtents::new(0, 0),
    }
}

/// Frame rect after its chrome changes from `old` to `new` extents. The client area stays put;
/// the titlebar growth or shrink moves the top edge and resizes the frame height by the same amount.
pub(super) fn refreshed_frame_rect(outer: Rect, old: FrameExtents, new: FrameExtents) -> Rect {
    let y = outer.y + old.titlebar_h - new.titlebar_h;
    let height = (outer.height as i32 - old.titlebar_h + new.titlebar_h).max(1);
    Rect::new(outer.x, y, outer.width, height as u32)
}

/// `refreshed_frame_rect` for a saved placement rect, so the rect that leaving fullscreen or
/// maximize returns to keeps the client area it had under the new chrome.
pub(super) fn refreshed_saved_rect(
    saved: RootRect,
    old: FrameExtents,
    new: FrameExtents,
) -> RootRect {
    RootRect::from_legacy(refreshed_frame_rect(saved.to_legacy(), old, new))
}

pub(super) fn finish_decoration_hints<C: Connection>(
    (motif, gtk): (PropertyRequest<'_, C>, PropertyRequest<'_, C>),
) -> (Option<Vec<u32>>, Option<Vec<u32>>) {
    let values = |request: PropertyRequest<'_, C>| {
        request
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| {
                reply
                    .value32()
                    .map(std::iter::Iterator::collect::<Vec<u32>>)
            })
    };
    (values(motif), values(gtk))
}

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
            Some(state) => chrome_extents(state.is_fullscreen(), state.decoration, self.extents()),
            None => self.extents_for_decoration(Decoration::Server),
        }
    }

    /// Reads `_MOTIF_WM_HINTS` and `_GTK_FRAME_EXTENTS` and decides who draws
    /// the frame. Conventions: Motif (Qt frameless, `OnlyOffice`, Electron) and
    /// GTK3/4 CSD (Firefox, GNOME apps) report client-drawn frames; Flame adds
    /// no titlebar, border or resize handles for them.
    pub(super) fn read_decoration(&self, window: Window, kind: WindowKind) -> Decoration {
        let (motif, gtk) = finish_decoration_hints(self.request_decoration_hints(window));
        self.adopt_decoration_hints(window, kind, motif, gtk)
    }

    /// The decision half of `read_decoration`, for hints that are already read.
    pub(super) fn adopt_decoration_hints(
        &self,
        window: Window,
        kind: WindowKind,
        motif: Option<Vec<u32>>,
        gtk: Option<Vec<u32>>,
    ) -> Decoration {
        let decoration = Self::decoration_from_hints(kind, motif.as_deref(), gtk.as_deref());
        // Seed/refresh the raw-hint cache from this authoritative read. The
        // manage-time call is the seed, so a later unchanged `PropertyNotify`
        // compares against it without any extra X request.
        self.decoration_hints_cache
            .borrow_mut()
            .insert(window, (motif, gtk));
        decoration
    }

    fn decoration_from_hints(
        kind: WindowKind,
        motif: Option<&[u32]>,
        gtk: Option<&[u32]>,
    ) -> Decoration {
        decoration_policy(&DecorationHints {
            override_redirect: false,
            kind,
            motif_decorations: motif.and_then(motif_decorations_field),
            gtk_frame_extents: gtk.and_then(gtk_frame_extents),
        })
    }

    /// Like `read_decoration`, but reuses the payload the notify path already
    /// read for the notified property, so a changed hint costs one request
    /// for that property plus one for the other instead of re-reading the
    /// notified property a second time in the pipelined pair.
    fn read_decoration_with_hint(
        &self,
        window: Window,
        kind: WindowKind,
        atom: Atom,
        fresh: Option<Vec<u32>>,
    ) -> Decoration {
        let is_motif = atom == self.atoms.motif_wm_hints;
        let other = self.read_cardinals(
            window,
            if is_motif {
                self.atoms.gtk_frame_extents
            } else {
                self.atoms.motif_wm_hints
            },
            if is_motif { 4 } else { 5 },
        );
        let (motif, gtk) = if is_motif {
            (fresh, other)
        } else {
            (other, fresh)
        };
        let decoration = Self::decoration_from_hints(kind, motif.as_deref(), gtk.as_deref());
        self.decoration_hints_cache
            .borrow_mut()
            .insert(window, (motif, gtk));
        decoration
    }

    /// Fresh raw payload of the notified hint property vs the cached one:
    /// `None` when unchanged, `Some(fresh)` when changed. Reads only that
    /// one property (not the pipelined pair), so an unchanged notification
    /// costs one request instead of two plus the policy derivation, and a
    /// changed one hands its payload to the refresh so the notified
    /// property is not read a second time. A missing cache entry counts
    /// as changed: the refresh seeds it. `read_cardinals` swallows reply
    /// errors as `None`, matching the `None` an absent property yields in
    /// `finish_decoration_hints`.
    pub(super) fn decoration_hint_changed_value(
        &self,
        client: Window,
        atom: Atom,
    ) -> DecorationHintChange {
        let is_motif = atom == self.atoms.motif_wm_hints;
        let fresh = self.read_cardinals(client, atom, if is_motif { 5 } else { 4 });
        // Compared in place: a cached entry is never cloned just to be tested. A missing entry
        // is not equal to anything, so it reads as changed.
        let unchanged = self
            .decoration_hints_cache
            .borrow()
            .get(&client)
            .is_some_and(|(motif, gtk)| {
                if is_motif {
                    *motif == fresh
                } else {
                    *gtk == fresh
                }
            });
        if unchanged {
            DecorationHintChange::Unchanged
        } else {
            DecorationHintChange::Changed(fresh)
        }
    }

    /// The `_MOTIF_WM_HINTS` and `_GTK_FRAME_EXTENTS` requests. Both are sent before either
    /// reply is awaited: one round trip, not two.
    pub(super) fn request_decoration_hints(
        &self,
        window: Window,
    ) -> (PropertyRequest<'_, C>, PropertyRequest<'_, C>) {
        let motif = self.conn.get_property(
            false,
            window,
            self.atoms.motif_wm_hints,
            AtomEnum::ANY,
            0,
            5,
        );
        let gtk = self.conn.get_property(
            false,
            window,
            self.atoms.gtk_frame_extents,
            AtomEnum::ANY,
            0,
            4,
        );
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
    /// titlebar, so nothing is unmapped or remapped. The changed payload
    /// was already read by the notify path, so only the other hint
    /// property is fetched fresh.
    pub(super) fn refresh_decoration_with_hint(
        &mut self,
        client: Window,
        atom: Atom,
        fresh: Option<Vec<u32>>,
    ) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        let (old, kind) = (state.decoration, state.kind);
        let new = self.read_decoration_with_hint(client, kind, atom, fresh);
        self.apply_refreshed_decoration(client, old, new)
    }

    fn apply_refreshed_decoration(
        &mut self,
        client: Window,
        old: Decoration,
        new: Decoration,
    ) -> Result<(), ReplyError> {
        if new == old {
            return Ok(());
        }
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        // Fullscreen `outer` spans the output with no titlebar, so a decoration owner change must
        // not move it: both sides are zero-chrome, which keeps the frame at the output rect.
        let fullscreen = state.is_fullscreen();
        let server = self.extents();
        let old_ext = chrome_extents(fullscreen, old, server);
        let new_ext = chrome_extents(fullscreen, new, server);
        let outer = refreshed_frame_rect(state.outer, old_ext, new_ext);
        let windowed_old = chrome_extents(false, old, server);
        let windowed_new = chrome_extents(false, new, server);
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        state.decoration = new;
        state.set_outer(outer);
        // Saved windowed rects (what leaving fullscreen or maximize returns to) were framed under
        // the old chrome. Move them as a windowed change would, so the client area they restore to
        // is unchanged. `set_outer` already follows `floating_restore` while floating, and a
        // Fullscreen resume holds the output rect, so neither is adjusted here.
        if state.placement.mode != PlacementMode::Floating {
            state.placement.floating_restore =
                refreshed_saved_rect(state.placement.floating_restore, windowed_old, windowed_new);
        }
        if let Some(resume) = state
            .placement
            .resume
            .as_mut()
            .filter(|resume| resume.mode != PlacementMode::Fullscreen)
        {
            resume.rect = refreshed_saved_rect(resume.rect, windowed_old, windowed_new);
        }
        if let Some(resources) = self.registry.lookup_by_client(client) {
            for xid in resources.children() {
                if input_child_mapped(
                    new,
                    resources.region_of(xid),
                    crate::live_settings::titlebars(),
                    state.is_fullscreen(),
                    state.is_maximized(),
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

    /// The lowest-numbered core pointer button that is physically down, if any. A client's
    /// `_NET_WM_MOVERESIZE` is honoured only then: the grab it starts ends on that button's release,
    /// so a request with no button down would own the pointer until the next click. A real press
    /// (the modifier drag) needs no such check.
    pub(super) fn held_pointer_button(&self) -> Result<Option<u8>, ReplyError> {
        let held = self.conn.query_pointer(self.screen().root)?.reply()?.mask;
        Ok([
            (KeyButMask::BUTTON1, 1),
            (KeyButMask::BUTTON2, 2),
            (KeyButMask::BUTTON3, 3),
            (KeyButMask::BUTTON4, 4),
            (KeyButMask::BUTTON5, 5),
        ]
        .into_iter()
        .find(|(mask, _)| held.contains(*mask))
        .map(|(_, button)| button))
    }

    /// `_NET_WM_MOVERESIZE` cancel from the client that owns the live session. Ends the session
    /// through the reducer's Cancel, which undoes an activated move and releases the grab. Matches
    /// `KWin`'s `NET::MoveResizeCancel` (`events.cpp`, `finishInteractiveMoveResize(true)`).
    /// Needs no held button: the client may cancel after its own release.
    pub(super) fn cancel_client_moveresize(&mut self, client: Window) -> Result<(), ReplyError> {
        if self.session_client() != Some(client) {
            return Ok(());
        }
        self.edge_drag = None;
        self.reduce_and_execute(client, FrameEvent::Cancel)
    }

    /// `_NET_WM_MOVERESIZE` from the client's own header bar or edges.
    /// Directions 0-7 are the edges/corners, 8 is move; keyboard (9-10) is not
    /// honoured, and cancel (11) is routed to `cancel_client_moveresize`. Starts the same frame
    /// reducer press that a real button press would, so the existing pointer grab drives it.
    /// `button` is the held button that the session ends on.
    pub(super) fn begin_client_moveresize(
        &mut self,
        client: Window,
        pointer: RootPoint,
        direction: u32,
        button: u8,
    ) -> Result<(), ReplyError> {
        const MOVERESIZE_MOVE: u32 = 8;
        let want = match direction {
            MOVERESIZE_MOVE => FrameRegion::TitleDrag,
            0..=7 => FrameRegion::Resize(resize_edges_for_direction(direction)),
            _ => return Ok(()),
        };
        // One pointer grab serves one session. A request from any client while a session runs must
        // not replace it or overwrite `session_button`, which decides which release ends it.
        if self.session_client().is_some() {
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
        self.session_button = button;
        self.focus(client)?;
        self.reduce_and_execute(client, FrameEvent::Press { source, pointer })
    }
}
