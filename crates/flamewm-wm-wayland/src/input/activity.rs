//! Which physical input counts as user activity for the idle clocks (ext-idle-notify and the DPMS
//! idle-off timer). One shared entry point, [`State::note_input_activity`], is called from every
//! input path; the classification is pure so the rule is testable without a seat.

use smithay::backend::input::{InputBackend, InputEvent, PointerMotionEvent};

use crate::state::State;

/// The physical input classes the idle clocks distinguish.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ActivityClass {
    /// Key press or release (keyboard, virtual keyboard).
    Key,
    /// Relative pointer motion in device units. Zero-delta reports carry no movement.
    PointerMotion { dx: f64, dy: f64 },
    /// Absolute pointer motion (nested winit, touch-screen or tablet mapped to the pointer).
    PointerMotionAbsolute,
    /// Pointer button press or release.
    PointerButton,
    /// Pointer scroll or axis.
    PointerAxis,
    /// Touch down, motion, up or cancel. A touch frame is only a sync marker and never counts.
    Touch,
    /// Touchpad swipe, pinch or hold gesture.
    Gesture,
    /// Tablet tool proximity, axis, tip or button.
    Tablet,
}

/// Whether one class of physical input resets the idle clocks.
///
/// Every class counts except a zero-delta relative motion report, which is device jitter and not
/// a user moving the pointer. Hotplug, frame markers and switches are not user activity.
pub(crate) fn counts_as_activity(class: ActivityClass) -> bool {
    match class {
        ActivityClass::PointerMotion { dx, dy } => dx != 0.0 || dy != 0.0,
        _ => true,
    }
}

/// Maps a smithay input event to its activity class, or `None` when the event is not activity.
pub(crate) fn activity_class<I: InputBackend>(event: &InputEvent<I>) -> Option<ActivityClass> {
    Some(match event {
        InputEvent::Keyboard { .. } => ActivityClass::Key,
        InputEvent::PointerMotion { event } => ActivityClass::PointerMotion {
            dx: event.delta_x(),
            dy: event.delta_y(),
        },
        InputEvent::PointerMotionAbsolute { .. } => ActivityClass::PointerMotionAbsolute,
        InputEvent::PointerButton { .. } => ActivityClass::PointerButton,
        InputEvent::PointerAxis { .. } => ActivityClass::PointerAxis,
        InputEvent::TouchDown { .. }
        | InputEvent::TouchMotion { .. }
        | InputEvent::TouchUp { .. }
        | InputEvent::TouchCancel { .. } => ActivityClass::Touch,
        InputEvent::GestureSwipeBegin { .. }
        | InputEvent::GestureSwipeUpdate { .. }
        | InputEvent::GestureSwipeEnd { .. }
        | InputEvent::GesturePinchBegin { .. }
        | InputEvent::GesturePinchUpdate { .. }
        | InputEvent::GesturePinchEnd { .. }
        | InputEvent::GestureHoldBegin { .. }
        | InputEvent::GestureHoldEnd { .. } => ActivityClass::Gesture,
        InputEvent::TabletToolProximity { .. }
        | InputEvent::TabletToolAxis { .. }
        | InputEvent::TabletToolTip { .. }
        | InputEvent::TabletToolButton { .. } => ActivityClass::Tablet,
        _ => return None,
    })
}

/// Whether one smithay input event resets the idle clocks.
pub(crate) fn counts_as_activity_event<I: InputBackend>(event: &InputEvent<I>) -> bool {
    activity_class(event).is_some_and(counts_as_activity)
}

/// Whether an input event only wakes a dark output and must not also reach the client.
///
/// The first key press while outputs are off wakes them and is swallowed (its release is consumed by `swallowed_keys`).
/// A pointer button press is swallowed here too, but its caller only asks when the opt-in
/// `FLAMEWM_SWALLOW_WAKE_BUTTON` gate is on (see `pointer::wake_swallows_button_press`); its release is consumed by `SWALLOWED_BUTTONS`.
/// `power_off` is sampled before the wake is requested: the wake flips the target on, so any
/// later event is forwarded. Media keys belong to the platform service and neither wake nor
/// are swallowed; the caller must skip [`State::note_input_activity`] for them. Motion and every
/// other class wake without being swallowed.
pub(crate) fn should_swallow_wake(
    power_off: bool,
    class: ActivityClass,
    is_media_key: bool,
) -> bool {
    power_off && !is_media_key && matches!(class, ActivityClass::Key | ActivityClass::PointerButton)
}

impl State {
    /// Records user activity: resumes ext-idle-notify notifications and wakes idle-off outputs.
    /// Call exactly once per physical input event, from the common entry for that path.
    pub(crate) fn note_input_activity(&mut self) {
        crate::idle_notify::note_activity(self);
        #[cfg(feature = "drm")]
        self.on_input_for_power();
    }
}

#[cfg(test)]
mod tests {
    use super::{ActivityClass, counts_as_activity, should_swallow_wake};

    #[test]
    fn every_real_input_class_counts() {
        for class in [
            ActivityClass::Key,
            ActivityClass::PointerMotionAbsolute,
            ActivityClass::PointerButton,
            ActivityClass::PointerAxis,
            ActivityClass::Touch,
            ActivityClass::Gesture,
            ActivityClass::Tablet,
        ] {
            assert!(counts_as_activity(class), "{class:?} must count");
        }
    }

    #[test]
    fn relative_motion_counts_only_with_movement() {
        assert!(counts_as_activity(ActivityClass::PointerMotion { dx: 1.5, dy: 0.0 }));
        assert!(counts_as_activity(ActivityClass::PointerMotion { dx: 0.0, dy: -2.0 }));
        assert!(!counts_as_activity(ActivityClass::PointerMotion { dx: 0.0, dy: 0.0 }));
        assert!(!counts_as_activity(ActivityClass::PointerMotion { dx: -0.0, dy: -0.0 }));
    }

    #[test]
    fn wake_swallows_a_key_or_button_only_while_off() {
        assert!(should_swallow_wake(true, ActivityClass::Key, false));
        assert!(should_swallow_wake(true, ActivityClass::PointerButton, false));
        assert!(!should_swallow_wake(false, ActivityClass::Key, false));
        assert!(!should_swallow_wake(false, ActivityClass::PointerButton, false));
    }

    #[test]
    fn media_keys_neither_wake_nor_swallow() {
        assert!(!should_swallow_wake(true, ActivityClass::Key, true));
        assert!(!should_swallow_wake(false, ActivityClass::Key, true));
    }

    #[test]
    fn wake_does_not_swallow_motion_or_non_button_classes() {
        for class in [
            ActivityClass::PointerMotion { dx: 1.0, dy: 1.0 },
            ActivityClass::PointerMotionAbsolute,
            ActivityClass::PointerAxis,
            ActivityClass::Touch,
            ActivityClass::Gesture,
            ActivityClass::Tablet,
        ] {
            assert!(
                !should_swallow_wake(true, class, false),
                "{class:?} wakes without being swallowed"
            );
        }
    }
}
