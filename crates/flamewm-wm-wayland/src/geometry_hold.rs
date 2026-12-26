//! Keeps a window's frame at its old geometry until the client has drawn the new size, so frame and
//! content change in one frame (`KWin` applies a resize on the client's commit, not on the request).
//! The same module holds a window's first presentation until the backdrop its frame blurs is current
//! (`ShowGate`), so a window never appears over a stale or missing blur.

use crate::model::{Managed, Mode, WindowId};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Longest a client that does not answer can keep the old frame on screen.
pub(crate) const HOLD_TIMEOUT: Duration = Duration::from_millis(250);

/// Longest a window's first presentation waits for its backdrop. A capture costs a few frames, so
/// this bounds a missed or throttled capture without leaving the window invisible.
pub(crate) const SHOW_HOLD_TIMEOUT: Duration = Duration::from_millis(100);

/// First-presentation gate per window. A window stays hidden only while its backdrop is pending and
/// it has never been shown with a current one.
#[derive(Default)]
pub(crate) struct ShowGate {
    /// Held windows, with the instant they are shown whether or not the backdrop has landed.
    waiting: HashMap<WindowId, Instant>,
    /// Windows already presented once. Realtime updates to them are never gated.
    shown: HashSet<WindowId>,
    /// A timer that wakes the loop at the earliest hold's deadline is queued. One at a time: each
    /// wake repaints, and a window still held after it re-claims the wake for its remaining wait.
    wake_armed: bool,
}

impl ShowGate {
    /// Judges one frame of a window that has client pixels. `ready` is whether its backdrop is
    /// current. Returns how long to keep it hidden, or `None` when it is presented this frame.
    fn judge(&mut self, id: WindowId, ready: bool, now: Instant) -> Option<Duration> {
        if self.shown.contains(&id) {
            return None;
        }
        if ready {
            self.waiting.remove(&id);
            self.shown.insert(id);
            return None;
        }
        let deadline = *self.waiting.entry(id).or_insert(now + SHOW_HOLD_TIMEOUT);
        if now < deadline {
            return Some(deadline - now);
        }
        // Deadline reached: present with whatever backdrop exists rather than keep the window hidden.
        self.waiting.remove(&id);
        self.shown.insert(id);
        None
    }

    fn pending(&self, id: WindowId) -> bool {
        !self.shown.contains(&id)
    }

    fn forget(&mut self, id: WindowId) {
        self.waiting.remove(&id);
        self.shown.remove(&id);
    }
}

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
    /// First presentation of each window, judged while the frame is built (shared render path).
    shows: RefCell<ShowGate>,
}

impl GeometryHolds {
    pub(crate) fn note_drawn(&self, id: WindowId, geom: Geom) {
        self.drawn.borrow_mut().insert(id, geom);
    }

    /// Judges a window with client pixels for its first presentation. Returns how long to keep it
    /// hidden, or `None` to present it this frame. `ready` is whether its backdrop is current.
    pub(crate) fn gate_first_show(
        &self,
        id: WindowId,
        ready: bool,
        now: Instant,
    ) -> Option<Duration> {
        self.shows.borrow_mut().judge(id, ready, now)
    }

    /// Whether a window has not yet been presented with its backdrop. A cheap check that lets the
    /// paint path skip the gate for every window already on screen.
    pub(crate) fn first_show_pending(&self, id: WindowId) -> bool {
        self.shows.borrow().pending(id)
    }

    /// Claims the single deadline wake when a hold needs one. `true` means the caller must queue it
    /// and call [`GeometryHolds::show_wake_fired`] when it runs.
    pub(crate) fn claim_show_wake(&self) -> bool {
        !std::mem::replace(&mut self.shows.borrow_mut().wake_armed, true)
    }

    /// The deadline wake ran or could not be queued: the next held frame may claim one again.
    pub(crate) fn show_wake_fired(&self) {
        self.shows.borrow_mut().wake_armed = false;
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

    /// A window leaves the model (closed or minimized): its holds, last drawn frame and first-show
    /// state go with it, so the maps stay bounded by the windows that exist.
    pub(crate) fn forget(&mut self, id: WindowId) {
        self.holds.remove(&id);
        self.drawn.get_mut().remove(&id);
        self.shows.get_mut().forget(id);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.holds.is_empty()
    }

    pub(crate) fn is_held(&self, id: WindowId) -> bool {
        self.holds.contains_key(&id)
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
    fn first_show_waits_for_the_backdrop_then_presents_once() {
        let mut gate = ShowGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.judge(1, false, t0), Some(SHOW_HOLD_TIMEOUT));
        // The backdrop lands 16 ms later: the same frame that sees it presents the window.
        assert_eq!(gate.judge(1, true, t0 + Duration::from_millis(16)), None);
        // Realtime updates after that are never gated, even if a later capture is pending.
        assert_eq!(gate.judge(1, false, t0 + Duration::from_millis(32)), None);
        assert!(gate.waiting.is_empty());
    }

    #[test]
    fn a_ready_backdrop_on_the_first_frame_is_never_held() {
        let mut gate = ShowGate::default();
        assert_eq!(gate.judge(7, true, Instant::now()), None);
        assert!(gate.waiting.is_empty());
    }

    /// One second at 60 Hz of a first show whose backdrop lands at frame `landing` (`None`: never).
    /// Returns `(hidden, stale)`: frames the window was held, and frames it was shown without its
    /// current backdrop. Without the gate every frame before the landing is stale.
    fn one_second_of_first_show(landing: Option<u32>) -> (usize, usize) {
        let mut gate = ShowGate::default();
        let t0 = Instant::now();
        let frame = Duration::from_micros(16_667);
        let (mut hidden, mut stale) = (0, 0);
        for step in 0..60u32 {
            let ready = landing.is_some_and(|at| step >= at);
            if gate.judge(1, ready, t0 + frame * step).is_some() {
                hidden += 1;
            } else if !ready {
                stale += 1;
            }
        }
        (hidden, stale)
    }

    #[test]
    fn one_second_of_first_shows_hides_at_most_the_deadline() {
        // (hidden, stale) per backdrop landing frame; the stale count before the gate is `landing`.
        assert_eq!(one_second_of_first_show(Some(1)), (1, 0));
        assert_eq!(one_second_of_first_show(Some(3)), (3, 0));
        assert_eq!(one_second_of_first_show(Some(6)), (6, 0));
        assert_eq!(one_second_of_first_show(Some(20)), (6, 14));
        assert_eq!(one_second_of_first_show(None), (6, 54));
    }

    #[test]
    fn a_shown_window_is_never_judged_again() {
        let mut gate = ShowGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.judge(1, true, t0), None);
        assert_eq!(gate.judge(1, false, t0 + SHOW_HOLD_TIMEOUT * 10), None);
        assert!(gate.waiting.is_empty());
    }

    #[test]
    fn the_remaining_hold_counts_down_to_the_deadline() {
        let mut gate = ShowGate::default();
        let t0 = Instant::now();
        assert_eq!(gate.judge(1, false, t0), Some(SHOW_HOLD_TIMEOUT));
        assert_eq!(
            gate.judge(1, false, t0 + Duration::from_millis(40)),
            Some(Duration::from_millis(60))
        );
    }

    #[test]
    fn a_restored_window_is_gated_again_until_its_backdrop_is_current() {
        let mut holds = GeometryHolds::default();
        let t0 = Instant::now();
        assert_eq!(holds.gate_first_show(1, true, t0), None);
        holds.forget(1);
        assert_eq!(holds.gate_first_show(1, false, t0), Some(SHOW_HOLD_TIMEOUT));
        assert_eq!(holds.gate_first_show(1, true, t0), None);
    }

    #[test]
    fn windows_are_gated_independently() {
        let mut gate = ShowGate::default();
        let t0 = Instant::now();
        assert!(gate.judge(1, false, t0).is_some());
        assert_eq!(gate.judge(2, true, t0), None);
        assert!(
            gate.judge(1, false, t0 + Duration::from_millis(8))
                .is_some()
        );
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
