//! Multi-finger swipe recognition over libinput gesture deltas.
//!
//! libinput reports one swipe as a begin (finger count), a stream of update deltas of the finger
//! centre, and an end (cancelled or not). This module owns only the arithmetic: it accumulates one
//! gesture's displacement and classifies it on a clean end. It has no libinput or smithay types,
//! so the rules are testable on the host, and the seat wiring stays in `State::process_input`
//! (see `docs/fusion/hunks/input-swipe-wire.md`).

/// Fewest fingers that count as a window-manager swipe. Two fingers belong to scrolling clients.
pub const MIN_FINGERS: u32 = 3;
/// Most fingers that count as a window-manager swipe.
pub const MAX_FINGERS: u32 = 4;
/// Centre displacement, in libinput's touchpad units, a swipe must cover before it counts.
pub const MIN_DISTANCE: f64 = 50.0;
/// The major axis must exceed the minor axis by this factor. A diagonal swipe is ignored.
pub const DOMINANCE: f64 = 2.0;

/// The direction of a recognised swipe, in screen space (`Down` is towards positive y).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Accumulates one swipe gesture at a time. Gestures with a finger count outside
/// `MIN_FINGERS..=MAX_FINGERS` are tracked as absent and never classify.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SwipeTracker {
    /// `Some` while a gesture with an accepted finger count is in progress.
    fingers: Option<u32>,
    dx: f64,
    dy: f64,
}

impl SwipeTracker {
    /// Starts a gesture, discarding any unfinished one. Deltas from an earlier gesture never carry
    /// over into this one.
    pub fn begin(&mut self, fingers: u32) {
        *self = Self {
            fingers: (MIN_FINGERS..=MAX_FINGERS)
                .contains(&fingers)
                .then_some(fingers),
            dx: 0.0,
            dy: 0.0,
        };
    }

    /// Adds one update's centre delta. Ignored outside an accepted gesture.
    pub fn update(&mut self, dx: f64, dy: f64) {
        if self.fingers.is_some() {
            self.dx += dx;
            self.dy += dy;
        }
    }

    /// Ends the gesture and returns its direction when it was accepted, not cancelled, and covered
    /// enough distance along one axis. The tracker is reset either way.
    pub fn end(&mut self, cancelled: bool) -> Option<SwipeDirection> {
        let tracked = *self;
        *self = Self::default();
        if cancelled || tracked.fingers.is_none() {
            return None;
        }
        classify(tracked.dx, tracked.dy)
    }
}

/// Classifies a total centre displacement. `None` when it is too short, non-finite, or diagonal
/// (neither axis dominates by `DOMINANCE`).
pub fn classify(dx: f64, dy: f64) -> Option<SwipeDirection> {
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let (ax, ay) = (dx.abs(), dy.abs());
    if ax.hypot(ay) < MIN_DISTANCE {
        return None;
    }
    if ax >= DOMINANCE * ay {
        Some(if dx < 0.0 {
            SwipeDirection::Left
        } else {
            SwipeDirection::Right
        })
    } else if ay >= DOMINANCE * ax {
        Some(if dy < 0.0 {
            SwipeDirection::Up
        } else {
            SwipeDirection::Down
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_finger_swipe_left_is_recognised_across_updates() {
        let mut tracker = SwipeTracker::default();
        tracker.begin(3);
        tracker.update(-80.0, 2.0);
        tracker.update(-10.0, -1.0);
        assert_eq!(tracker.end(false), Some(SwipeDirection::Left));
    }

    #[test]
    fn vertical_swipes_map_up_and_down_with_screen_y() {
        assert_eq!(classify(0.0, -60.0), Some(SwipeDirection::Up));
        assert_eq!(classify(0.0, 60.0), Some(SwipeDirection::Down));
        assert_eq!(classify(60.0, 0.0), Some(SwipeDirection::Right));
    }

    #[test]
    fn short_swipe_is_ignored() {
        let mut tracker = SwipeTracker::default();
        tracker.begin(3);
        tracker.update(-20.0, 0.0);
        assert_eq!(tracker.end(false), None);
    }

    #[test]
    fn diagonal_swipe_is_ignored() {
        assert_eq!(classify(60.0, 50.0), None);
        assert_eq!(classify(-50.0, 60.0), None);
    }

    #[test]
    fn two_and_five_finger_gestures_never_classify() {
        for fingers in [2, 5] {
            let mut tracker = SwipeTracker::default();
            tracker.begin(fingers);
            tracker.update(-200.0, 0.0);
            assert_eq!(tracker.end(false), None, "{fingers} fingers");
        }
    }

    #[test]
    fn cancelled_gesture_never_classifies() {
        let mut tracker = SwipeTracker::default();
        tracker.begin(4);
        tracker.update(0.0, -200.0);
        assert_eq!(tracker.end(true), None);
    }

    #[test]
    fn begin_discards_an_unfinished_gesture() {
        let mut tracker = SwipeTracker::default();
        tracker.begin(3);
        tracker.update(-100.0, 0.0);
        tracker.begin(4);
        assert_eq!(tracker.end(false), None);
    }

    #[test]
    fn updates_and_end_without_begin_are_ignored() {
        let mut tracker = SwipeTracker::default();
        tracker.update(-100.0, 0.0);
        assert_eq!(tracker.end(false), None);
        tracker.begin(3);
        assert_eq!(tracker.end(false), None);
    }

    #[test]
    fn non_finite_deltas_never_classify() {
        assert_eq!(classify(f64::NAN, 100.0), None);
        assert_eq!(classify(f64::INFINITY, 0.0), None);
    }
}
