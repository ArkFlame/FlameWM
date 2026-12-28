//! Opt-in fullscreen unredirection, gated by `FLAMEWM_UNREDIRECT_FULLSCREEN=1` (default off).
//!
//! Every managed frame is redirected to off-screen storage with `Redirect::AUTOMATIC` at manage
//! time (`manage.rs`). No compositing manager runs, so the X server copies each redirected frame
//! to the root on every update. For a fullscreen game that copy is a whole output per frame.
//! `XCompositeUnredirectWindow` lets the server draw such a frame straight to the screen.
//!
//! The bypass applies only while every condition holds: the gate is on, the frame is mapped and
//! fullscreen, the frame covers the output it sits on, the client is opaque (24-bit visual and
//! `_NET_WM_WINDOW_OPACITY` absent or full), and no Alt+Tab switcher is open (its thumbnails read
//! the redirected pixmap through `NameWindowPixmap`). Any other state re-redirects the frame with
//! `Redirect::AUTOMATIC`. Redirection is restored on unmanage and before the switcher reads
//! thumbnails. The flag is off by default because the frame-time gain is not yet measured on
//! hardware. With the flag off, nothing in this module issues an X request.

use super::*;
use crate::geometry::Rect;
use x11rb::connection::Connection;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::xproto::AtomEnum;

/// Env gate. Read once at startup; any value other than `1` leaves the feature off.
pub(super) fn env_enabled() -> bool {
    std::env::var("FLAMEWM_UNREDIRECT_FULLSCREEN").is_ok_and(|value| value == "1")
}

/// `_NET_WM_WINDOW_OPACITY` atom, interned only when the gate is on. Zero (`NONE`) otherwise, and
/// zero also when interning fails, which makes the opacity check treat the client as translucent.
pub(super) fn opacity_atom<C: Connection>(conn: &C) -> u32 {
    if !env_enabled() {
        return 0;
    }
    conn.intern_atom(false, b"_NET_WM_WINDOW_OPACITY")
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map_or(0, |reply| reply.atom)
}

/// The opacity verdict from the replies `probe_opaque` reads. A zero atom means the opacity property
/// could not be named, so the client counts as translucent (see `opacity_atom`). An absent or empty
/// property is the default, which is opaque. A 32-bit (ARGB) visual is never opaque.
pub(super) fn opaque_verdict(depth: u8, opacity_atom: u32, opacity: Option<u32>) -> bool {
    depth != 32 && opacity_atom != 0 && opacity.is_none_or(|value| value == u32::MAX)
}

/// Whether `frame` covers all of `output`. A fullscreen frame that leaves any edge of its output
/// uncovered keeps the redirection, because the exposed strip would otherwise show stale pixels.
pub(super) fn covers_output(frame: Rect, output: Rect) -> bool {
    frame.x <= output.x
        && frame.y <= output.y
        && frame.right() >= output.right()
        && frame.bottom() >= output.bottom()
}

impl<C: Connection> Wm<'_, C> {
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
        let geometry_ok = state.is_fullscreen()
            && state.frame_map.is_mapped()
            && !self.switcher.is_open()
            && self.output_covered_by(outer);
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

    /// Opaque means a 24-bit visual (not ARGB depth 32) and no `_NET_WM_WINDOW_OPACITY` below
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
        opaque_verdict(geometry.depth, atom, opacity)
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

    /// `PropertyNotify` on `_NET_WM_WINDOW_OPACITY`: the cached verdict is stale, so the frame is
    /// redirected again and the next reconcile re-probes it.
    pub(super) fn forget_opacity_verdict(&mut self, client: Window, atom: u32) {
        if !self.unredirect_fullscreen || atom == 0 || atom != self.unredirect_opacity_atom {
            return;
        }
        if let Some(state) = self.clients.get_mut(&client) {
            state.opaque_verdict = None;
        }
        self.restore_frame_redirect(client);
    }
}

#[cfg(test)]
mod tests {
    use super::{covers_output, opaque_verdict};
    use crate::geometry::Rect;

    #[test]
    fn unknown_opacity_atom_counts_as_translucent() {
        // The atom doc promises that a failed intern keeps the frame redirected.
        assert!(!opaque_verdict(24, 0, None));
        assert!(!opaque_verdict(24, 0, Some(u32::MAX)));
    }

    #[test]
    fn opacity_property_decides_when_the_atom_is_known() {
        assert!(opaque_verdict(24, 7, None));
        assert!(opaque_verdict(24, 7, Some(u32::MAX)));
        assert!(!opaque_verdict(24, 7, Some(0xE666_6666)));
        assert!(!opaque_verdict(24, 7, Some(0)));
    }

    #[test]
    fn argb_visual_is_never_opaque() {
        assert!(!opaque_verdict(32, 7, None));
        assert!(!opaque_verdict(32, 7, Some(u32::MAX)));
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
}
