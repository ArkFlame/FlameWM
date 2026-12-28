//! Which physical input counts as user activity for the idle clocks (ext-idle-notify and the DPMS
//! idle-off timer). One shared entry point, [`State::note_input_activity`], is called from every
//! input path; the classification is pure so the rule is testable without a seat.

use std::cell::Cell;
use std::time::{Duration, Instant};

use smithay::backend::input::{InputBackend, InputEvent, PointerMotionEvent};

use crate::state::State;

/// Relative motion reports arrive at device rate (up to 1 kHz). The idle clocks are second-scale,
/// so one activity note per window is enough while the pointer moves.
const RELATIVE_NOTE_WINDOW: Duration = Duration::from_millis(50);

thread_local! {
    /// When the idle clocks were last noted from a relative pointer report. The compositor's input
    /// runs on one thread, so a thread-local keeps `State` free of a new field.
    static LAST_RELATIVE_NOTE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Whether a relative-motion report must note activity now. Due when no note was made in the window,
/// and always when an output is off for idle: the first input after idle must wake it at once.
pub(crate) fn relative_note_due(last: Option<Instant>, now: Instant, wakes: bool) -> bool {
    wakes || last.is_none_or(|last| now.saturating_duration_since(last) >= RELATIVE_NOTE_WINDOW)
}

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
    /// Touch down, up or cancel. A touch frame is only a sync marker and never counts.
    Touch,
    /// Touch motion. Continuous, so it shares the coalesced motion window.
    TouchMotion,
    /// Touchpad swipe, pinch or hold gesture.
    Gesture,
    /// Tablet tool proximity, tip or button.
    Tablet,
    /// Tablet tool axis report (position, pressure, tilt). Coalesced like motion.
    TabletMotion,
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
        InputEvent::TouchMotion { .. } => ActivityClass::TouchMotion,
        InputEvent::TouchDown { .. }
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
        InputEvent::TabletToolAxis { .. } => ActivityClass::TabletMotion,
        InputEvent::TabletToolProximity { .. }
        | InputEvent::TabletToolTip { .. }
        | InputEvent::TabletToolButton { .. } => ActivityClass::Tablet,
        _ => return None,
    })
}

/// Whether a class is continuous motion. Such reports share one coalesced note per window, while
/// every other class (presses, releases, scrolls, gestures, proximity) notes at once.
pub(crate) fn is_coalesced_motion(class: ActivityClass) -> bool {
    matches!(
        class,
        ActivityClass::PointerMotion { .. }
            | ActivityClass::PointerMotionAbsolute
            | ActivityClass::TouchMotion
            | ActivityClass::TabletMotion
    )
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
        // After the idle clock restarts, so the timer re-armed here sees the new last-input time.
        self.restore_idle_dim();
    }

    /// Activity from one motion report (relative, absolute, touch or tablet axis). Reports within
    /// the window share one note, so the notify timers and the DPMS clock are not re-armed per
    /// report. A report while an output is idle-off always notes at once, so the wake is not late.
    pub(crate) fn note_relative_input_activity(&mut self) {
        let now = Instant::now();
        let last = LAST_RELATIVE_NOTE.with(Cell::get);
        // A dimmed output takes the first movement at once, as an output that is off does.
        let wakes = self.output_power.wakes_on_input() || self.output_brightness.idle_dimmed();
        if !relative_note_due(last, now, wakes) {
            return;
        }
        LAST_RELATIVE_NOTE.with(|cell| cell.set(Some(now)));
        self.note_input_activity();
    }

    /// Activity from an already-classified event. Continuous motion goes through the coalescer;
    /// every other class notes at once. Call only once the class passed [`counts_as_activity`].
    pub(crate) fn note_class_activity(&mut self, class: ActivityClass) {
        if is_coalesced_motion(class) {
            self.note_relative_input_activity();
        } else {
            self.note_input_activity();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityClass, counts_as_activity, is_coalesced_motion, relative_note_due,
        should_swallow_wake,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn relative_notes_coalesce_inside_the_window_but_never_while_outputs_are_off() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_millis(10);
        let later = t0 + Duration::from_millis(60);
        assert!(relative_note_due(None, t0, false), "first report notes");
        assert!(
            !relative_note_due(Some(t0), soon, false),
            "inside the window"
        );
        assert!(relative_note_due(Some(t0), later, false), "window elapsed");
        assert!(
            relative_note_due(Some(t0), soon, true),
            "outputs off: wake now"
        );
    }

    #[test]
    fn only_continuous_motion_shares_the_coalesced_window() {
        for class in [
            ActivityClass::PointerMotion { dx: 1.0, dy: 0.0 },
            ActivityClass::PointerMotionAbsolute,
            ActivityClass::TouchMotion,
            ActivityClass::TabletMotion,
        ] {
            assert!(is_coalesced_motion(class), "{class:?} coalesces");
        }
        for class in [
            ActivityClass::Key,
            ActivityClass::PointerButton,
            ActivityClass::PointerAxis,
            ActivityClass::Touch,
            ActivityClass::Gesture,
            ActivityClass::Tablet,
        ] {
            assert!(!is_coalesced_motion(class), "{class:?} always notes");
        }
    }

    #[test]
    fn every_real_input_class_counts() {
        for class in [
            ActivityClass::Key,
            ActivityClass::PointerMotionAbsolute,
            ActivityClass::PointerButton,
            ActivityClass::PointerAxis,
            ActivityClass::Touch,
            ActivityClass::TouchMotion,
            ActivityClass::Gesture,
            ActivityClass::Tablet,
            ActivityClass::TabletMotion,
        ] {
            assert!(counts_as_activity(class), "{class:?} must count");
        }
    }

    #[test]
    fn relative_motion_counts_only_with_movement() {
        assert!(counts_as_activity(ActivityClass::PointerMotion {
            dx: 1.5,
            dy: 0.0
        }));
        assert!(counts_as_activity(ActivityClass::PointerMotion {
            dx: 0.0,
            dy: -2.0
        }));
        assert!(!counts_as_activity(ActivityClass::PointerMotion {
            dx: 0.0,
            dy: 0.0
        }));
        assert!(!counts_as_activity(ActivityClass::PointerMotion {
            dx: -0.0,
            dy: -0.0
        }));
    }

    #[test]
    fn wake_swallows_a_key_or_button_only_while_off() {
        assert!(should_swallow_wake(true, ActivityClass::Key, false));
        assert!(should_swallow_wake(
            true,
            ActivityClass::PointerButton,
            false
        ));
        assert!(!should_swallow_wake(false, ActivityClass::Key, false));
        assert!(!should_swallow_wake(
            false,
            ActivityClass::PointerButton,
            false
        ));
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
