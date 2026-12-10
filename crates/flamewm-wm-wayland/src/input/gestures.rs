//! Pointer-gesture forwarding: libinput swipe, pinch and hold gestures to the focused client.
//!
//! Clients receive these through the `zwp_pointer_gestures_v1` global, which `protocols/compat.rs`
//! advertises. The window manager's own multi-finger swipe actions read the same stream through
//! `swipe.rs`; forwarding does not depend on that classification.
//!
//! A pointer-gestures client expects a begin before any update or end of the same kind. Updates and
//! ends that do not belong to the open gesture are dropped rather than forwarded as orphans.

use smithay::backend::input::{
    GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent,
    InputBackend,
};
use smithay::input::pointer as ptr;
use smithay::utils::SERIAL_COUNTER;

use crate::state::State;

/// The gesture family a pointer gesture belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GestureKind {
    Swipe,
    Pinch,
    Hold,
}

/// Tracks the one pointer gesture that is open, so orphan updates and ends are never forwarded.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GestureOpen(Option<GestureKind>);

impl GestureOpen {
    /// A begin opens its kind, replacing any gesture still open.
    pub(crate) fn begin(&mut self, kind: GestureKind) {
        self.0 = Some(kind);
    }

    /// Whether an update of `kind` belongs to the open gesture.
    pub(crate) fn updates(&self, kind: GestureKind) -> bool {
        self.0 == Some(kind)
    }

    /// Closes the open gesture when it is of `kind`. Returns whether it was, so only a matching end
    /// is forwarded.
    pub(crate) fn end(&mut self, kind: GestureKind) -> bool {
        let matched = self.updates(kind);
        if matched {
            self.0 = None;
        }
        matched
    }
}

/// True when every value is finite. A non-finite gesture value is dropped, never forwarded.
pub(crate) fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite())
}

impl State {
    pub(super) fn on_swipe_begin<I: InputBackend>(&mut self, event: &impl GestureBeginEvent<I>) {
        self.gesture_open.begin(GestureKind::Swipe);
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.gesture_swipe_begin(
            self,
            &ptr::GestureSwipeBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }

    pub(super) fn on_swipe_update<I: InputBackend>(
        &mut self,
        event: &impl GestureSwipeUpdateEvent<I>,
    ) {
        if !self.gesture_open.updates(GestureKind::Swipe) {
            return;
        }
        let (dx, dy) = (event.delta_x(), event.delta_y());
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        if !all_finite(&[dx, dy]) {
            return;
        }
        pointer.gesture_swipe_update(
            self,
            &ptr::GestureSwipeUpdateEvent {
                time: event.time_msec(),
                delta: (dx, dy).into(),
            },
        );
    }

    pub(super) fn on_swipe_end<I: InputBackend>(&mut self, event: &impl GestureEndEvent<I>) {
        if !self.gesture_open.end(GestureKind::Swipe) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.gesture_swipe_end(
            self,
            &ptr::GestureSwipeEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }

    pub(super) fn on_pinch_begin<I: InputBackend>(&mut self, event: &impl GestureBeginEvent<I>) {
        self.gesture_open.begin(GestureKind::Pinch);
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.gesture_pinch_begin(
            self,
            &ptr::GesturePinchBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }

    pub(super) fn on_pinch_update<I: InputBackend>(
        &mut self,
        event: &impl GesturePinchUpdateEvent<I>,
    ) {
        if !self.gesture_open.updates(GestureKind::Pinch) {
            return;
        }
        let (dx, dy) = (event.delta_x(), event.delta_y());
        let (scale, rotation) = (event.scale(), event.rotation());
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        if !all_finite(&[dx, dy, scale, rotation]) {
            return;
        }
        pointer.gesture_pinch_update(
            self,
            &ptr::GesturePinchUpdateEvent {
                time: event.time_msec(),
                delta: (dx, dy).into(),
                scale,
                rotation,
            },
        );
    }

    pub(super) fn on_pinch_end<I: InputBackend>(&mut self, event: &impl GestureEndEvent<I>) {
        if !self.gesture_open.end(GestureKind::Pinch) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.gesture_pinch_end(
            self,
            &ptr::GesturePinchEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }

    pub(super) fn on_hold_begin<I: InputBackend>(&mut self, event: &impl GestureBeginEvent<I>) {
        self.gesture_open.begin(GestureKind::Hold);
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.gesture_hold_begin(
            self,
            &ptr::GestureHoldBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }

    pub(super) fn on_hold_end<I: InputBackend>(&mut self, event: &impl GestureEndEvent<I>) {
        if !self.gesture_open.end(GestureKind::Hold) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        pointer.gesture_hold_end(
            self,
            &ptr::GestureHoldEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_without_a_begin_is_not_part_of_any_gesture() {
        let open = GestureOpen::default();
        assert!(!open.updates(GestureKind::Swipe));
    }

    #[test]
    fn begin_opens_exactly_its_kind() {
        let mut open = GestureOpen::default();
        open.begin(GestureKind::Pinch);
        assert!(open.updates(GestureKind::Pinch));
        assert!(!open.updates(GestureKind::Swipe));
        assert!(!open.updates(GestureKind::Hold));
    }

    #[test]
    fn a_new_begin_replaces_an_unfinished_gesture() {
        let mut open = GestureOpen::default();
        open.begin(GestureKind::Swipe);
        open.begin(GestureKind::Hold);
        assert!(!open.updates(GestureKind::Swipe));
        assert!(open.updates(GestureKind::Hold));
    }

    #[test]
    fn end_closes_only_a_matching_gesture() {
        let mut open = GestureOpen::default();
        open.begin(GestureKind::Swipe);
        assert!(!open.end(GestureKind::Pinch));
        assert!(open.updates(GestureKind::Swipe));
        assert!(open.end(GestureKind::Swipe));
        assert!(!open.end(GestureKind::Swipe));
    }

    #[test]
    fn non_finite_values_are_rejected() {
        assert!(all_finite(&[0.0, -3.5, 1.0e6]));
        assert!(!all_finite(&[1.0, f64::NAN]));
        assert!(!all_finite(&[f64::INFINITY, 0.0]));
        assert!(!all_finite(&[1.0, 1.0, f64::NEG_INFINITY, 1.0]));
    }
}
