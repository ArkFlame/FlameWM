//! Mouse and touchpad settings as one value. The Wayland compositor (libinput and the click and
//! scroll handling) and the X11 WM (libinput driver properties) both read this type, so the two
//! sessions cannot disagree on a default or a range.

use crate::settings::{
    DEFAULT_DOUBLE_CLICK_MS, DEFAULT_POINTER_RAW_INPUT, DEFAULT_POINTER_SCROLL_SPEED,
    DEFAULT_POINTER_SPEED, DOUBLE_CLICK_MS_MAX, DOUBLE_CLICK_MS_MIN, POINTER_SCROLL_SPEED_MAX,
    POINTER_SCROLL_SPEED_MIN, POINTER_SPEED_MAX, POINTER_SPEED_MIN, SettingValue, SettingsSnapshot,
};
use crate::settings_groups::effective_value;

/// The pointer and touchpad settings. Every field holds a validated value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerControls {
    /// `pointerSpeed`: percent of libinput's `[-1, 1]` acceleration range; `0` is the device default.
    pub speed: i8,
    /// `pointerRawInput`: `true` selects libinput's flat acceleration profile.
    pub raw_input: bool,
    /// `pointerNaturalScroll`: invert the scroll direction.
    pub natural_scroll: bool,
    /// `pointerLeftHanded`: swap the primary and secondary buttons.
    pub left_handed: bool,
    /// `pointerMiddleEmulation`: a simultaneous left and right press is a middle click.
    pub middle_emulation: bool,
    /// `pointerTapToClick`: a touchpad tap clicks.
    pub tap_to_click: bool,
    /// `pointerTwoFingerScroll`: two fingers scroll a touchpad.
    pub two_finger_scroll: bool,
    /// `pointerDisableWhileTyping`: ignore touchpad motion while keys are pressed.
    pub disable_while_typing: bool,
    /// `pointerScrollSpeed`: scroll multiplier in percent; `100` is one times.
    pub scroll_speed: u16,
    /// `pointerDoubleClickMs`: longest gap in milliseconds between two clicks that still double-click.
    pub double_click_ms: u16,
}

impl Default for PointerControls {
    /// The shipped defaults, the same values the settings schema defaults to.
    fn default() -> Self {
        Self {
            speed: DEFAULT_POINTER_SPEED,
            raw_input: DEFAULT_POINTER_RAW_INPUT,
            natural_scroll: false,
            left_handed: false,
            middle_emulation: false,
            tap_to_click: true,
            two_finger_scroll: true,
            disable_while_typing: false,
            scroll_speed: DEFAULT_POINTER_SCROLL_SPEED,
            double_click_ms: DEFAULT_DOUBLE_CLICK_MS,
        }
    }
}

impl PointerControls {
    /// Reads the controls from a settings snapshot. Group members resolve through their switch
    /// (`cursorCustom`), as every other reader does, so a default shows whenever the switch is off.
    /// An absent or mistyped key reads as its default, and an out-of-range number is clamped.
    #[must_use]
    pub fn from_snapshot(snapshot: &SettingsSnapshot) -> Self {
        let defaults = Self::default();
        Self {
            speed: clamp_speed(integer(snapshot, "pointerSpeed", i64::from(defaults.speed))),
            raw_input: boolean(snapshot, "pointerRawInput", defaults.raw_input),
            natural_scroll: boolean(snapshot, "pointerNaturalScroll", defaults.natural_scroll),
            left_handed: boolean(snapshot, "pointerLeftHanded", defaults.left_handed),
            middle_emulation: boolean(
                snapshot,
                "pointerMiddleEmulation",
                defaults.middle_emulation,
            ),
            tap_to_click: boolean(snapshot, "pointerTapToClick", defaults.tap_to_click),
            two_finger_scroll: boolean(
                snapshot,
                "pointerTwoFingerScroll",
                defaults.two_finger_scroll,
            ),
            disable_while_typing: boolean(
                snapshot,
                "pointerDisableWhileTyping",
                defaults.disable_while_typing,
            ),
            scroll_speed: clamp_u16(
                integer(
                    snapshot,
                    "pointerScrollSpeed",
                    i64::from(defaults.scroll_speed),
                ),
                POINTER_SCROLL_SPEED_MIN,
                POINTER_SCROLL_SPEED_MAX,
            ),
            double_click_ms: clamp_u16(
                integer(
                    snapshot,
                    "pointerDoubleClickMs",
                    i64::from(defaults.double_click_ms),
                ),
                DOUBLE_CLICK_MS_MIN,
                DOUBLE_CLICK_MS_MAX,
            ),
        }
    }
}

/// The double-click window in milliseconds from `pointerDoubleClickMs`. Every surface that times a
/// second press reads it here, so the Mouse setting applies to the desktop, finder and explorer alike.
#[must_use]
pub fn double_click_ms(snapshot: &SettingsSnapshot) -> u64 {
    u64::from(PointerControls::from_snapshot(snapshot).double_click_ms)
}

fn integer(snapshot: &SettingsSnapshot, key: &str, default: i64) -> i64 {
    match effective_value(snapshot, key) {
        Some(SettingValue::Integer(value)) => value,
        _ => default,
    }
}

fn boolean(snapshot: &SettingsSnapshot, key: &str, default: bool) -> bool {
    match effective_value(snapshot, key) {
        Some(SettingValue::Boolean(value)) => value,
        _ => default,
    }
}

fn clamp_speed(value: i64) -> i8 {
    // The bounds are `i8` constants, so the clamped value always fits.
    value.clamp(i64::from(POINTER_SPEED_MIN), i64::from(POINTER_SPEED_MAX)) as i8
}

fn clamp_u16(value: i64, min: u16, max: u16) -> u16 {
    // The bounds are `u16` constants, so the clamped value always fits.
    value.clamp(i64::from(min), i64::from(max)) as u16
}

#[cfg(test)]
mod default_tests {
    use super::*;

    #[test]
    fn pointer_defaults_match_the_plasma_reference_session() {
        let defaults = PointerControls::default();
        assert_eq!(defaults.speed, -20);
        assert!(defaults.raw_input);
        assert_eq!(
            PointerControls::from_snapshot(&SettingsSnapshot::new(1)),
            defaults
        );
    }
}
