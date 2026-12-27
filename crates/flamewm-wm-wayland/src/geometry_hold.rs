//! Keeps a window's frame at its old geometry until the client has drawn the new size, so frame and
//! content change in one frame (`KWin` applies a resize on the client's commit, not on the request).
//! A window's first presentation is never held: it shows at once, and the backdrop its frame blurs
//! lands in a later frame.

use crate::model::{Managed, Mode, WindowId};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Longest a client that does not answer can keep the old frame on screen.
pub(crate) const HOLD_TIMEOUT: Duration = Duration::from_millis(250);

/// The fields of [`Managed`] that decide what a window's frame looks like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Geom {
    pub rect: crate::model::Rect,
    pub mode: Mode,
    pub client_side: bool,
    pub titlebars: bool,
    pub detached_borderless: bool,
}

impl Geom {
    pub(crate) fn of(managed: &Managed) -> Self {
        Self {
            rect: managed.rect,
            mode: managed.mode,
            client_side: managed.client_side,
            titlebars: managed.titlebars,
            detached_borderless: managed.detached_borderless,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Hold {
    shown: Geom,
    /// The geometry the client was asked for and has not drawn yet.
    sent: Geom,
    /// Surface size when `sent` went out; X11 has no ack, so a different size is its answer.
    buffer: Option<(i32, i32)>,
    deadline: Instant,
}

#[derive(Default)]
pub(crate) struct GeometryHolds {
    holds: HashMap<WindowId, Hold>,
    /// What the last painted frame showed for each window.
    drawn: RefCell<HashMap<WindowId, Geom>>,
}

impl GeometryHolds {
    pub(crate) fn note_drawn(&self, id: WindowId, geom: Geom) {
        self.drawn.borrow_mut().insert(id, geom);
    }

    /// The client is being asked for `target`. Returns `true` when the window is now held.
    /// Fullscreen is left alone: its stretch placement follows the model.
    pub(crate) fn request(
        &mut self,
        id: WindowId,
        target: Geom,
        buffer: Option<(i32, i32)>,
        now: Instant,
    ) -> bool {
        let shown = self
            .holds
            .get(&id)
            .map(|hold| hold.shown)
            .or_else(|| self.drawn.borrow().get(&id).copied());
        let Some(shown) = shown.filter(|shown| {
            (shown.rect.w, shown.rect.h) != (target.rect.w, target.rect.h)
                && shown.mode != Mode::Fullscreen
                && target.mode != Mode::Fullscreen
        }) else {
            self.holds.remove(&id);
            return false;
        };
        // A repeated request for the same target (focus change) must not extend the deadline.
        if self.holds.get(&id).is_some_and(|hold| hold.sent == target) {
            return true;
        }
        self.holds.insert(
            id,
            Hold {
                shown,
                sent: target,
                buffer,
                deadline: now + HOLD_TIMEOUT,
            },
        );
        true
    }

    /// The client committed. `acked` is the xdg answer, `None` for X11. Returns `true` when the
    /// frame on screen changes. A drag that already moved past `sent` stays held at `sent`.
    pub(crate) fn committed(
        &mut self,
        id: WindowId,
        acked: Option<bool>,
        buffer: Option<(i32, i32)>,
        current: Geom,
    ) -> bool {
        let Some(hold) = self.holds.get_mut(&id) else {
            return false;
        };
        if !acked.unwrap_or_else(|| buffer.is_some() && buffer != hold.buffer) {
            return false;
        }
        if hold.sent == current {
            self.holds.remove(&id);
        } else {
            hold.shown = hold.sent;
            hold.buffer = buffer;
        }
        true
    }

    /// Drops overdue holds; `true` when any window's frame changes.
    pub(crate) fn expire(&mut self, now: Instant) -> bool {
        let before = self.holds.len();
        self.holds.retain(|_, hold| now < hold.deadline);
        before != self.holds.len()
    }

    /// A window leaves the model (closed or minimized): its holds and last drawn frame go with it, so
    /// the maps stay bounded by the windows that exist.
    pub(crate) fn forget(&mut self, id: WindowId) {
        self.holds.remove(&id);
        self.drawn.get_mut().remove(&id);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.holds.is_empty()
    }

    pub(crate) fn is_held(&self, id: WindowId) -> bool {
        self.holds.contains_key(&id)
    }

    /// Whether `id` is already held for exactly `target`. A repeat `request` for it keeps the deadline
    /// (and the timer) it already has.
    pub(crate) fn is_sent(&self, id: WindowId, target: Geom) -> bool {
        self.holds.get(&id).is_some_and(|hold| hold.sent == target)
    }

    /// `managed` as the screen should show it now.
    pub(crate) fn presented<'a>(&self, managed: &'a Managed) -> Cow<'a, Managed> {
        let Some(hold) = self.holds.get(&managed.id) else {
            return Cow::Borrowed(managed);
        };
        let mut shown = managed.clone();
        shown.rect = hold.shown.rect;
        shown.mode = hold.shown.mode;
        shown.client_side = hold.shown.client_side;
        shown.titlebars = hold.shown.titlebars;
        shown.detached_borderless = hold.shown.detached_borderless;
        Cow::Owned(shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Rect;

    fn geom(w: i32, mode: Mode) -> Geom {
        Geom {
            rect: Rect::new(0, 0, w, 100),
            mode,
            client_side: false,
            titlebars: true,
            detached_borderless: false,
        }
    }

    fn held(holds: &mut GeometryHolds, now: Instant) -> bool {
        holds.note_drawn(1, geom(200, Mode::Normal));
        holds.request(1, geom(800, Mode::Maximized), Some((200, 100)), now)
    }

    #[test]
    fn held_until_the_ack_commit() {
        let mut holds = GeometryHolds::default();
        assert!(held(&mut holds, Instant::now()));
        let target = geom(800, Mode::Maximized);
        assert!(!holds.committed(1, Some(false), Some((200, 100)), target));
        assert!(holds.is_held(1));
        assert!(holds.committed(1, Some(true), Some((800, 100)), target));
        assert!(!holds.is_held(1));
    }

    #[test]
    fn x11_is_released_by_a_new_buffer_size() {
        let mut holds = GeometryHolds::default();
        held(&mut holds, Instant::now());
        let target = geom(800, Mode::Maximized);
        assert!(!holds.committed(1, None, Some((200, 100)), target));
        assert!(holds.committed(1, None, Some((796, 100)), target));
        assert!(holds.is_empty());
    }

    #[test]
    fn a_drag_past_the_sent_size_shows_the_size_the_client_drew() {
        let mut holds = GeometryHolds::default();
        held(&mut holds, Instant::now());
        assert!(holds.committed(1, Some(true), None, geom(900, Mode::Maximized)));
        assert!(holds.is_held(1));
        assert_eq!(holds.holds[&1].shown, geom(800, Mode::Maximized));
    }

    #[test]
    fn a_silent_client_is_released_at_the_deadline() {
        let mut holds = GeometryHolds::default();
        let now = Instant::now();
        held(&mut holds, now);
        assert!(!holds.expire(now));
        assert!(holds.expire(now + HOLD_TIMEOUT));
        assert!(holds.is_empty());
    }

    #[test]
    fn a_repeat_of_the_held_target_is_recognised_without_a_new_deadline() {
        let mut holds = GeometryHolds::default();
        let now = Instant::now();
        holds.note_drawn(1, geom(200, Mode::Normal));
        let target = geom(800, Mode::Maximized);
        assert!(!holds.is_sent(1, target));
        assert!(holds.request(1, target, Some((200, 100)), now));
        assert!(holds.is_sent(1, target));
        assert!(holds.request(1, target, Some((200, 100)), now + Duration::from_millis(5)));
        assert_eq!(holds.holds[&1].deadline, now + HOLD_TIMEOUT);
        assert!(!holds.is_sent(1, geom(900, Mode::Maximized)));
    }

    #[test]
    fn moves_and_fullscreen_are_not_held() {
        let mut holds = GeometryHolds::default();
        let now = Instant::now();
        holds.note_drawn(1, geom(200, Mode::Normal));
        assert!(!holds.request(1, geom(200, Mode::Normal), None, now));
        assert!(!holds.request(1, geom(800, Mode::Fullscreen), None, now));
    }
}
