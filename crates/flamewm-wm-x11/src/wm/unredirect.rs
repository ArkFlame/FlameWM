//! Fullscreen unredirection, on by default (`FLAMEWM_UNREDIRECT_FULLSCREEN=0` turns it off).
//!
//! Every managed frame is redirected to off-screen storage with `Redirect::AUTOMATIC` at manage
//! time (`manage.rs`). No compositing manager runs, so the X server copies each redirected frame
//! to the root on every update. For a fullscreen game that copy is a whole output per frame.
//! `XCompositeUnredirectWindow` lets the server draw such a frame straight to the screen.
//!
//! The bypass applies only while every condition holds: the gate is on, the frame is mapped and
//! fullscreen, the frame covers the output it sits on, the client is opaque (24-bit visual, or a
//! `_NET_WM_OPAQUE_REGION` covering it, as browsers declare on ARGB windows, and
//! `_NET_WM_WINDOW_OPACITY` absent or full), and no Alt+Tab switcher is open (its thumbnails read
//! the redirected pixmap through `NameWindowPixmap`). Any other state re-redirects the frame with
//! `Redirect::AUTOMATIC`. Redirection is restored on unmanage and before the switcher reads
//! thumbnails.
//!
//! Windowed case: the topmost mapped managed frame is also bypassed while it is opaque, no
//! interaction or switcher is active, and no viewable root child above it overlaps it. Root
//! substructure events mark the stacking dirty; one pipelined probe runs per event batch.
//! With the flag off, nothing in this module issues an X request.

use super::*;
use crate::geometry::Rect;
use x11rb::connection::Connection;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::xproto::{AtomEnum, MapState, WindowClass};

/// Env gate. Read once at startup; only `0` turns the feature off.
pub(super) fn env_enabled() -> bool {
    std::env::var_os("FLAMEWM_UNREDIRECT_FULLSCREEN").is_none_or(|value| value != "0")
}

/// `_NET_WM_WINDOW_OPACITY` atom, interned only when the gate is on. Zero (`NONE`) otherwise, and
/// zero also when interning fails, which makes the opacity check treat the client as translucent.
pub(super) fn opacity_atom<C: Connection>(conn: &C) -> u32 {
    if !env_enabled() {
        return 0;
    }
    flamewm_x11_desktop::atoms::intern(conn, false, b"_NET_WM_WINDOW_OPACITY").unwrap_or(0)
}

/// `_NET_WM_OPAQUE_REGION` atom, interned like `opacity_atom`.
pub(super) fn opaque_region_atom<C: Connection>(conn: &C) -> u32 {
    if !env_enabled() {
        return 0;
    }
    flamewm_x11_desktop::atoms::intern(conn, false, b"_NET_WM_OPAQUE_REGION").unwrap_or(0)
}

/// Whether one rectangle of an opaque region (`x, y, width, height` quadruples) covers the whole
/// window.
pub(super) fn region_covers(region: &[u32], width: u16, height: u16) -> bool {
    region.as_chunks::<4>().0.iter().any(|rect| {
        rect[0] == 0 && rect[1] == 0 && rect[2] >= width.into() && rect[3] >= height.into()
    })
}

/// The opacity verdict from the replies `probe_opaque` reads. A zero atom means the opacity property
/// could not be named, so the client counts as translucent (see `opacity_atom`). An absent or empty
/// property is the default, which is opaque. A 32-bit (ARGB) visual is opaque only when the client
/// declares its whole window opaque.
pub(super) fn opaque_verdict(
    depth: u8,
    region_covers_window: bool,
    opacity_atom: u32,
    opacity: Option<u32>,
) -> bool {
    (depth != 32 || region_covers_window)
        && opacity_atom != 0
        && opacity.is_none_or(|value| value == u32::MAX)
}

/// Whether `frame` covers all of `output`. A fullscreen frame that leaves any edge of its output
/// uncovered keeps the redirection, because the exposed strip would otherwise show stale pixels.
pub(super) fn covers_output(frame: Rect, output: Rect) -> bool {
    frame.x <= output.x
        && frame.y <= output.y
        && frame.right() >= output.right()
        && frame.bottom() >= output.bottom()
}

/// Whether no window stacked above `frame` overlaps it. Touching edges do not overlap.
pub(super) fn uncovered(frame: Rect, above: impl IntoIterator<Item = Rect>) -> bool {
    above.into_iter().all(|other| {
        other.x >= frame.right()
            || other.right() <= frame.x
            || other.y >= frame.bottom()
            || other.bottom() <= frame.y
    })
}

impl<C: Connection> Wm<'_, C> {
    /// A root child may have been mapped, unmapped, moved or restacked.
    pub(super) fn note_stacking_event(&mut self, event: &Event) {
        if !self.unredirect_fullscreen || self.stacking_dirty {
            return;
        }
        let root = self.screen().root;
        self.stacking_dirty = match event {
            Event::MapNotify(event) => event.event == root,
            Event::UnmapNotify(event) => event.event == root,
            Event::ConfigureNotify(event) => event.event == root,
            Event::DestroyNotify(event) => event.event == root,
            Event::ReparentNotify(event) => event.event == root,
            Event::CirculateNotify(event) => event.event == root,
            // Drag start and end change eligibility without moving anything.
            Event::ButtonPress(_) | Event::ButtonRelease(_) => true,
            _ => false,
        };
    }

    /// Once per event batch: picks the windowed bypass target after a stacking change.
    pub(super) fn reconcile_windowed_bypass(&mut self) -> Result<(), ReplyError> {
        if !self.unredirect_fullscreen || !self.redirect_frames || !self.stacking_dirty {
            return Ok(());
        }
        self.stacking_dirty = false;
        let previous = self.windowed_bypass;
        self.windowed_bypass = self.probe_windowed_bypass()?;
        for client in [previous, self.windowed_bypass].into_iter().flatten() {
            self.reconcile_frame_redirect(client);
        }
        Ok(())
    }

    fn probe_windowed_bypass(&self) -> Result<Option<Window>, ReplyError> {
        if self.clients.is_empty()
            || self.switcher.is_open()
            || self.sessions.values().any(|drag| !drag.session.is_idle())
        {
            return Ok(None);
        }
        let tree = self.query_root_tree()?;
        let top = tree
            .children
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, frame)| {
                let client = *self.frame_to_client.get(frame)?;
                let state = self.clients.get(&client)?;
                state
                    .frame_map
                    .is_mapped()
                    .then_some((index, client, state.outer))
            });
        let Some((index, client, outer)) = top else {
            return Ok(None);
        };
        // Every request is sent before the first reply is awaited.
        let mut cookies = Vec::new();
        for &window in &tree.children[index + 1..] {
            cookies.push((
                self.conn.get_window_attributes(window)?,
                self.conn.get_geometry(window)?,
            ));
        }
        let above = cookies.into_iter().filter_map(|(attributes, geometry)| {
            // A window destroyed since the tree read covers nothing.
            let (attributes, geometry) = (attributes.reply().ok(), geometry.reply().ok());
            let (attributes, geometry) = (attributes?, geometry?);
            let border = u32::from(geometry.border_width) * 2;
            (attributes.map_state == MapState::VIEWABLE
                && attributes.class == WindowClass::INPUT_OUTPUT)
                .then(|| {
                    Rect::new(
                        geometry.x.into(),
                        geometry.y.into(),
                        u32::from(geometry.width) + border,
                        u32::from(geometry.height) + border,
                    )
                })
        });
        Ok(uncovered(outer, above).then_some(client))
    }

    /// Re-evaluates the frame redirection of every client. A no-op unless the gate is on and the
    /// frames are redirected at all (`redirect_frames`).
    pub(super) fn reconcile_frame_redirects(&mut self) {
        if !self.unredirect_fullscreen || !self.redirect_frames {
            return;
        }
        // A client that is neither fullscreen nor unredirected computes `want == false` and
        // `unredirected == false`, so it needs no request and no visit. Most events have no such
        // client, and then the filter collects nothing and allocates nothing.
        let candidates: Vec<Window> = self
            .clients
            .iter()
            .filter(|(_, state)| state.is_fullscreen() || state.unredirected)
            .map(|(client, _)| *client)
            .collect();
        for client in candidates {
            self.reconcile_frame_redirect(client);
        }
    }

    fn reconcile_frame_redirect(&mut self, client: Window) {
        let Some(state) = self.clients.get(&client) else {
            return;
        };
        let outer = state.outer;
        let geometry_ok = state.frame_map.is_mapped()
            && !self.switcher.is_open()
            && if state.is_fullscreen() {
                self.output_covered_by(outer)
            } else {
                self.windowed_bypass == Some(client)
            };
        let want = geometry_ok && self.client_is_opaque(client);
        let unredirected = self
            .clients
            .get(&client)
            .is_some_and(|state| state.unredirected);
        if want != unredirected {
            self.set_frame_bypass(client, want);
        }
    }

    /// Whether `frame` covers the whole output containing its centre point.
    fn output_covered_by(&self, frame: Rect) -> bool {
        let centre_x = frame.x + (frame.width / 2) as i32;
        let centre_y = frame.y + (frame.height / 2) as i32;
        self.output_for_point(centre_x, centre_y, frame)
            .is_some_and(|output| covers_output(frame, output.geometry))
    }

    /// Cached opacity verdict. A probe runs once per client until its `PropertyNotify` clears it.
    fn client_is_opaque(&mut self, client: Window) -> bool {
        if let Some(verdict) = self
            .clients
            .get(&client)
            .and_then(|state| state.opaque_verdict)
        {
            return verdict;
        }
        let verdict = self.probe_opaque(client);
        if let Some(state) = self.clients.get_mut(&client) {
            state.opaque_verdict = Some(verdict);
        }
        verdict
    }

    /// Opaque means a 24-bit visual or a covering opaque region, and no `_NET_WM_WINDOW_OPACITY` below
    /// full. Any X error counts as translucent, so the frame stays redirected.
    fn probe_opaque(&self, client: Window) -> bool {
        // Both requests are sent before either reply is awaited: one round trip, not two.
        let atom = self.unredirect_opacity_atom;
        let Ok(geometry_cookie) = self.conn.get_geometry(client) else {
            return false;
        };
        let property_cookie = if atom == 0 {
            None
        } else {
            let Ok(cookie) = self
                .conn
                .get_property(false, client, atom, AtomEnum::CARDINAL, 0, 1)
            else {
                return false;
            };
            Some(cookie)
        };
        let Ok(geometry) = geometry_cookie.reply() else {
            return false;
        };
        let opacity = match property_cookie {
            None => None,
            Some(cookie) => {
                let Ok(property) = cookie.reply() else {
                    return false;
                };
                property.value32().and_then(|mut values| values.next())
            }
        };
        let covered =
            geometry.depth == 32 && self.declares_opaque(client, geometry.width, geometry.height);
        opaque_verdict(geometry.depth, covered, atom, opacity)
    }

    fn declares_opaque(&self, client: Window, width: u16, height: u16) -> bool {
        let atom = self.unredirect_opaque_region_atom;
        if atom == 0 {
            return false;
        }
        let Some(reply) = self
            .conn
            .get_property(false, client, atom, AtomEnum::CARDINAL, 0, 256)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        else {
            return false;
        };
        reply
            .value32()
            .is_some_and(|values| region_covers(&values.collect::<Vec<_>>(), width, height))
    }

    /// Issues the unredirect (`bypass = true`) or the redirect (`bypass = false`) for one frame and
    /// records the result. A failed unredirect leaves the frame redirected. A failed redirect is
    /// treated as redirected too, since the server state is unknown.
    fn set_frame_bypass(&mut self, client: Window, bypass: bool) {
        let Some(frame) = self.clients.get(&client).map(|state| state.frame) else {
            return;
        };
        let unredirected = if bypass {
            match self
                .conn
                .composite_unredirect_window(frame, Redirect::AUTOMATIC)
            {
                Ok(cookie) => cookie.check().is_ok(),
                Err(_) => false,
            }
        } else {
            if let Ok(cookie) = self
                .conn
                .composite_redirect_window(frame, Redirect::AUTOMATIC)
            {
                let _ = cookie.check();
            }
            false
        };
        if let Some(state) = self.clients.get_mut(&client) {
            state.unredirected = unredirected;
        }
        // The published frame list leaves unredirected frames out, so backdrops do not read them.
        self.client_list_published = None;
        self.client_list_dirty = true;
    }

    /// Re-redirects one frame if it is unredirected. Idempotent. Used on unmanage.
    pub(super) fn restore_frame_redirect(&mut self, client: Window) {
        if self
            .clients
            .get(&client)
            .is_some_and(|state| state.unredirected)
        {
            self.set_frame_bypass(client, false);
        }
    }

    /// Re-redirects every unredirected frame. Used before the switcher reads thumbnails.
    pub(super) fn restore_all_frame_redirects(&mut self) {
        self.windowed_bypass = None;
        self.stacking_dirty = true;
        let unredirected: Vec<Window> = self
            .clients
            .iter()
            .filter(|(_, state)| state.unredirected)
            .map(|(client, _)| *client)
            .collect();
        for client in unredirected {
            self.set_frame_bypass(client, false);
        }
    }

    /// `PropertyNotify` on the opacity or opaque-region property: the cached verdict is stale, so the frame is
    /// redirected again and the next reconcile re-probes it.
    pub(super) fn forget_opacity_verdict(&mut self, client: Window, atom: u32) {
        if !self.unredirect_fullscreen
            || atom == 0
            || (atom != self.unredirect_opacity_atom && atom != self.unredirect_opaque_region_atom)
        {
            return;
        }
        if let Some(state) = self.clients.get_mut(&client) {
            state.opaque_verdict = None;
        }
        self.restore_frame_redirect(client);
        self.stacking_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{covers_output, opaque_verdict, region_covers, uncovered};
    use crate::geometry::Rect;

    #[test]
    fn unknown_opacity_atom_counts_as_translucent() {
        // The atom doc promises that a failed intern keeps the frame redirected.
        assert!(!opaque_verdict(24, false, 0, None));
        assert!(!opaque_verdict(24, false, 0, Some(u32::MAX)));
    }

    #[test]
    fn opacity_property_decides_when_the_atom_is_known() {
        assert!(opaque_verdict(24, false, 7, None));
        assert!(opaque_verdict(24, false, 7, Some(u32::MAX)));
        assert!(!opaque_verdict(24, false, 7, Some(0xE666_6666)));
        assert!(!opaque_verdict(24, false, 7, Some(0)));
    }

    #[test]
    fn argb_visual_needs_a_covering_opaque_region() {
        assert!(!opaque_verdict(32, false, 7, None));
        assert!(!opaque_verdict(32, false, 7, Some(u32::MAX)));
        assert!(opaque_verdict(32, true, 7, None));
        assert!(region_covers(&[0, 0, 1920, 1080], 1920, 1080));
        assert!(!region_covers(&[0, 32, 1920, 1048], 1920, 1080));
        assert!(!region_covers(&[], 1920, 1080));
    }

    #[test]
    fn fullscreen_frame_covers_its_output() {
        let output = Rect::new(0, 0, 1920, 1080);
        assert!(covers_output(Rect::new(0, 0, 1920, 1080), output));
        assert!(covers_output(Rect::new(-4, -4, 1928, 1088), output));
    }

    #[test]
    fn frame_leaving_an_edge_does_not_cover_its_output() {
        let output = Rect::new(0, 0, 1920, 1080);
        assert!(!covers_output(Rect::new(0, 0, 1920, 1079), output));
        assert!(!covers_output(Rect::new(40, 0, 1880, 1080), output));
        assert!(!covers_output(Rect::new(0, 32, 1920, 1048), output));
    }

    #[test]
    fn any_overlap_above_covers_the_frame() {
        let frame = Rect::new(100, 100, 200, 100);
        assert!(uncovered(frame, []));
        // A panel below and a window touching the right edge do not overlap.
        assert!(uncovered(
            frame,
            [Rect::new(0, 200, 1920, 40), Rect::new(300, 100, 50, 50)]
        ));
        assert!(!uncovered(frame, [Rect::new(299, 199, 10, 10)]));
        assert!(!uncovered(frame, [Rect::new(0, 0, 1920, 1080)]));
    }
}
