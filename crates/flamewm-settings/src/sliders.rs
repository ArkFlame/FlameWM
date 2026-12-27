//! Split from `lib.rs` (`sliders`); see crate docs.

use std::fmt::Write as _;

use crate::tables::ValueUnit;
use flamewm_settings_core::{DISPLAY_SCALE_MIN, DISPLAY_SCALE_STEP};
use flamewm_ui_x11::{UiColor, UiDocumentAccess};

pub(crate) const ANIMATION_SPEED_SLIDER: &str = "slider.animation-speed";

/// One range slider: its drag action, the integer-valued key it writes, the unit its value pill
/// shows, its inclusive range, and the HTML slug of its value text, fill and thumb nodes.
pub(crate) struct GlassSlider {
    pub(crate) action: &'static str,
    pub(crate) key: &'static str,
    pub(crate) unit: ValueUnit,
    pub(crate) minimum: i64,
    pub(crate) maximum: i64,
    pub(crate) slug: &'static str,
}

pub(crate) static GLASS_SLIDERS: [GlassSlider; 16] = [
    GlassSlider {
        action: "slider.glass-opacity",
        key: "glassOpacityPercent",
        unit: ValueUnit::Percent,
        minimum: 4,
        maximum: 100,
        slug: "glass-opacity",
    },
    GlassSlider {
        action: "slider.glass-blur",
        key: "glassBlurPx",
        unit: ValueUnit::Pixels,
        minimum: 0,
        maximum: 54,
        slug: "glass-blur",
    },
    GlassSlider {
        action: "slider.taskbar-opacity",
        key: "taskbarOpacityPercent",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 75,
        slug: "taskbar-opacity",
    },
    GlassSlider {
        action: "slider.surface-opacity",
        key: "surfaceOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "surface-opacity",
    },
    GlassSlider {
        action: "slider.surface-outline-opacity",
        key: "surfaceOutlineOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "surface-outline-opacity",
    },
    GlassSlider {
        action: "slider.surface-blur",
        key: "surfaceBlurPercent",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "surface-blur",
    },
    GlassSlider {
        action: "slider.dock-surface-opacity",
        key: "dock.surfaceOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "dock-surface-opacity",
    },
    GlassSlider {
        action: "slider.dock-surface-blur",
        key: "dock.surfaceBlurPercent",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "dock-surface-blur",
    },
    GlassSlider {
        action: "slider.accent-opacity",
        key: "accentOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "accent-opacity",
    },
    GlassSlider {
        action: "slider.window-outline-opacity",
        key: "windowOutlineOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "window-outline-opacity",
    },
    GlassSlider {
        action: "slider.widget-opacity",
        key: "widgetOpacityPercent",
        unit: ValueUnit::Percent,
        minimum: 20,
        maximum: 100,
        slug: "widget-opacity",
    },
    GlassSlider {
        action: "slider.lock-bg-blur",
        key: "lockBackgroundBlurPercent",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "lock-bg-blur",
    },
    GlassSlider {
        action: "slider.lock-bg-dim",
        key: "lockBackgroundDimPercent",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 80,
        slug: "lock-bg-dim",
    },
    GlassSlider {
        action: "slider.selection-opacity",
        key: "DesktopSelectionFillOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 60,
        slug: "selection-opacity",
    },
    GlassSlider {
        action: "slider.snap-opacity",
        key: "WindowSnapPreviewFillOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 60,
        slug: "snap-opacity",
    },
    GlassSlider {
        action: "slider.dock-outline-opacity",
        key: "dock.surfaceOutlineOpacity",
        unit: ValueUnit::Percent,
        minimum: 0,
        maximum: 100,
        slug: "dock-outline-opacity",
    },
];

/// Must match `.slider-track` / `.slider-thumb` / `.slider-fill` in ui/settings.css.
pub(crate) const GLASS_SLIDER_TRACK_WIDTH: f64 = 180.0;
pub(crate) const GLASS_SLIDER_THUMB: f64 = 14.0;
/// Fill height and thumb top from `.slider-fill` / `.slider-thumb` in ui/settings.css.
pub(crate) const GLASS_SLIDER_TRACK_HEIGHT: f64 = 4.0;
pub(crate) const GLASS_SLIDER_THUMB_TOP: f64 = 0.5;
pub(crate) const GLASS_SLIDER_TRAVEL: f64 = GLASS_SLIDER_TRACK_WIDTH - GLASS_SLIDER_THUMB;

/// Target of a WAI-ARIA slider key: arrows step by one unit, PageUp/PageDown by ten, Home and End
/// jump to the bounds. `None` for keys a slider does not handle.
pub(crate) fn slider_key_target(
    key: &str,
    current: i64,
    minimum: i64,
    maximum: i64,
) -> Option<i64> {
    stepped_slider_key_target(key, current, minimum, maximum, 1)
}

/// Target of a WAI-ARIA slider key on a stepped range anchored at `minimum`: arrows move to the
/// next grid point, PageUp/PageDown ten grid points away, Home and End jump to the bounds. Off-grid
/// values snap to the next step, as the display-scale slider always did. `None` for other keys.
pub(crate) fn stepped_slider_key_target(
    key: &str,
    current: i64,
    minimum: i64,
    maximum: i64,
    step: i64,
) -> Option<i64> {
    if minimum > maximum {
        return None;
    }

    let step = step.max(1);
    let offset = i128::from(current) - i128::from(minimum);
    let minimum_wide = i128::from(minimum);
    let maximum_wide = i128::from(maximum);
    let step_wide = i128::from(step);
    let target = match key {
        "Right" | "Up" => minimum_wide + (offset.div_euclid(step_wide) + 1) * step_wide,
        "Left" | "Down" => minimum_wide + (offset - 1).div_euclid(step_wide) * step_wide,
        "PageUp" => minimum_wide + (offset.div_euclid(step_wide) + 10) * step_wide,
        "PageDown" => minimum_wide + (offset.div_euclid(step_wide) - 10) * step_wide,
        "Home" => minimum_wide,
        "End" => maximum_wide,
        _ => return None,
    };
    Some(target.clamp(minimum_wide, maximum_wide) as i64)
}

/// Projects one slider's value pill, fill, thumb and accessibility value. Shared by the glass and
/// integer sliders: both lay out the same track, so the geometry lives in one place.
pub(crate) fn project_slider(
    document: &mut impl UiDocumentAccess,
    slug: &str,
    minimum: i64,
    maximum: i64,
    unit: ValueUnit,
    value: i64,
) -> Result<(), String> {
    // Equal or inverted bounds have no travel: show the thumb at the start instead of 0/0 NaN.
    let span = maximum.saturating_sub(minimum) as f64;
    let ratio = if span > 0.0 {
        value.saturating_sub(minimum) as f64 / span
    } else {
        0.0
    };
    let ratio = if matches!(unit, ValueUnit::Kelvin) {
        1.0 - ratio
    } else {
        ratio
    };
    let fill = ratio.clamp(0.0, 1.0) * GLASS_SLIDER_TRAVEL;
    let fill_width = (fill + GLASS_SLIDER_THUMB / 2.0).min(GLASS_SLIDER_TRACK_WIDTH);
    let label = unit.label(value);
    // One reused id buffer for the four nodes of this slider instead of four `format!`s per
    // pointer sample (a drag projects this slider on every motion event).
    let mut id = String::new();
    let _ = write!(id, "{slug}-value");
    document.text_ref(&id, &label)?;
    id.clear();
    let _ = write!(id, "{slug}-track");
    document.attribute(&id, "aria-valuemin", &minimum.to_string())?;
    document.attribute(&id, "aria-valuemax", &maximum.to_string())?;
    document.attribute(&id, "aria-valuenow", &value.to_string())?;
    document.attribute(&id, "aria-valuetext", &label)?;
    set_control_available(document, &id, true)?;
    if matches!(unit, ValueUnit::Kelvin) {
        let kelvin = u16::try_from(value).unwrap_or(flamewm_api::blue_light::DEFAULT_KELVIN);
        let [r, g, b] = flamewm_api::blue_light::temperature_gains(kelvin);
        let byte = |gain: f64| (gain * 255.0).round() as u8;
        document.background(
            "blue-light-sample",
            UiColor {
                r: byte(r),
                g: byte(g),
                b: byte(b),
                a: 255,
            },
        )?;
    }
    id.clear();
    let _ = write!(id, "{slug}-fill");
    document.size(&id, fill_width as f32, GLASS_SLIDER_TRACK_HEIGHT as f32)?;
    id.clear();
    let _ = write!(id, "{slug}-thumb");
    document.position(&id, fill as f32, GLASS_SLIDER_THUMB_TOP as f32)
}

/// Marks a control available or unavailable: `aria-disabled` for assistive tech, and the
/// `.is-disabled` dimming (opacity 0.5) for sight. Its action handlers refuse writes while unavailable.
pub(crate) fn set_control_available(
    document: &mut impl UiDocumentAccess,
    id: &str,
    available: bool,
) -> Result<(), String> {
    document.attribute(
        id,
        "aria-disabled",
        if available { "false" } else { "true" },
    )?;
    document.opacity(id, if available { 1.0 } else { 0.5 })
}

/// Projects a slider whose value is unread: a blank value pill, an empty fill and thumb, and a
/// dimmed track that says `Unavailable`, the same shape as the display sliders without a target.
pub(crate) fn project_unavailable_slider(
    document: &mut impl UiDocumentAccess,
    slug: &str,
) -> Result<(), String> {
    document.text(&format!("{slug}-value"), "\u{200b}".to_owned())?;
    let track = format!("{slug}-track");
    set_control_available(document, &track, false)?;
    document.attribute(&track, "aria-valuetext", "Unavailable")?;
    document.size(
        &format!("{slug}-fill"),
        0.0,
        GLASS_SLIDER_TRACK_HEIGHT as f32,
    )?;
    document.position(&format!("{slug}-thumb"), 0.0, GLASS_SLIDER_THUMB_TOP as f32)
}

pub(crate) fn glass_slider(action: &str) -> Option<&'static GlassSlider> {
    GLASS_SLIDERS.iter().find(|slider| slider.action == action)
}

/// Maps a native track percent (0..=100) into `minimum..=maximum`, rounded to the nearest unit.
pub(crate) fn glass_slider_value(text: &str, slider: &GlassSlider) -> Result<i64, String> {
    if slider.minimum > slider.maximum {
        return Err(format!("invalid {} slider range", slider.key));
    }
    let percent: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("invalid {} slider value '{text}'", slider.key))?;
    if !percent.is_finite() {
        return Err(format!("invalid {} slider value '{text}'", slider.key));
    }
    let span = (i128::from(slider.maximum) - i128::from(slider.minimum)) as f64;
    // Round the offset, then add it in i128. Adding to `minimum as f64` first loses the low bit
    // above 2^53, so 100% fell short of `maximum` for a narrow range at a large magnitude
    // (minimum 2^53, maximum 2^53 + 1, text "100" returned the minimum).
    let offset = (percent.clamp(0.0, 100.0) / 100.0 * span).round();
    let raw = i128::from(slider.minimum) + offset as i128;
    Ok(raw.clamp(i128::from(slider.minimum), i128::from(slider.maximum)) as i64)
}
/// A slider whose value is a whole setting on a stepped grid anchored at `minimum`, written as an
/// integer (the glass table writes percent bytes and cannot carry negative or wide ranges).
pub(crate) struct IntegerSlider {
    pub(crate) action: &'static str,
    pub(crate) key: &'static str,
    pub(crate) unit: ValueUnit,
    pub(crate) minimum: i64,
    pub(crate) maximum: i64,
    pub(crate) step: i64,
    pub(crate) slug: &'static str,
}

/// Mouse & Touchpad sliders: pointer speed `-100..100` in steps of 5, scroll speed `10%..1000%` in
/// steps of 10. Plasma's own scroll range runs to 2000%; the setting still accepts that.
pub(crate) static INTEGER_SLIDERS: [IntegerSlider; 3] = [
    IntegerSlider {
        action: "slider.blue-light",
        key: "blueLightTemperatureK",
        unit: ValueUnit::Kelvin,
        minimum: 1000,
        maximum: 6500,
        step: 100,
        slug: "blue-light",
    },
    IntegerSlider {
        action: "slider.pointer-speed",
        key: "pointerSpeed",
        unit: ValueUnit::Count,
        minimum: -100,
        maximum: 100,
        step: 5,
        slug: "pointer-speed",
    },
    IntegerSlider {
        action: "slider.pointer-scroll",
        key: "pointerScrollSpeed",
        unit: ValueUnit::Percent,
        minimum: 10,
        maximum: 1000,
        step: 10,
        slug: "pointer-scroll",
    },
];

pub(crate) fn integer_slider(action: &str) -> Option<&'static IntegerSlider> {
    INTEGER_SLIDERS
        .iter()
        .find(|slider| slider.action == action)
}

/// Maps a native track percent (0..=100) onto the slider's stepped grid, snapped to the nearest step.
pub(crate) fn integer_slider_from_text(text: &str, slider: &IntegerSlider) -> Result<i64, String> {
    let percent: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("invalid {} slider value '{text}'", slider.key))?;
    if !percent.is_finite() {
        return Err(format!("invalid {} slider value '{text}'", slider.key));
    }
    let span = (slider.maximum - slider.minimum) as f64;
    let percent = if matches!(slider.unit, ValueUnit::Kelvin) {
        100.0 - percent
    } else {
        percent
    };
    let steps = (percent.clamp(0.0, 100.0) / 100.0 * span / slider.step as f64).round() as i64;
    let raw = slider.minimum + steps * slider.step;
    Ok(raw.clamp(slider.minimum, slider.maximum))
}

pub(crate) const DISPLAY_SCALE_SLIDER: &str = "slider.display-scale";
/// Thumb top for the taller scale track, from `#display-scale-thumb` in ui/settings.css.
pub(crate) const DISPLAY_SCALE_THUMB_TOP: f32 = 9.0;

pub(crate) fn display_scale_from_slider(text: &str) -> Result<u16, String> {
    let fraction: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("invalid display scale slider value '{text}'"))?;
    if !fraction.is_finite() {
        return Err("display scale slider requires a finite number".to_owned());
    }
    let ticks = (fraction.clamp(0.0, 100.0) / f64::from(DISPLAY_SCALE_STEP)).round() as u16;
    Ok(DISPLAY_SCALE_MIN + ticks * DISPLAY_SCALE_STEP)
}

pub(crate) const DISPLAY_BRIGHTNESS_SLIDER: &str = "slider.display-brightness";

/// Maps the brightness track percent (0..=100) to an output level. The floor is the policy's, so a
/// drag to the far left never asks for a fully black monitor.
pub(crate) fn display_brightness_from_slider(text: &str) -> Result<u8, String> {
    let fraction: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("invalid display brightness slider value '{text}'"))?;
    if !fraction.is_finite() {
        return Err("display brightness slider requires a finite number".to_owned());
    }
    Ok(flamewm_api::output_brightness::clamp_percent(
        fraction.clamp(0.0, 100.0).round() as u8,
    ))
}

// One authority for the speed bounds: the motion policy that consumes the value.
pub(crate) const ANIMATION_SPEED_MIN: i64 = flamewm_api::motion::MIN_SPEED;
pub(crate) const ANIMATION_SPEED_MAX: i64 = flamewm_api::motion::MAX_SPEED;
pub(crate) const ANIMATION_SPEED_STEP: f64 = 5.0;
/// The slider track is the shared `.slider-track` in ui/settings.css.
pub(crate) const ANIMATION_SPEED_TRACK_WIDTH: f64 = GLASS_SLIDER_TRACK_WIDTH;
pub(crate) const ANIMATION_SPEED_THUMB: f64 = GLASS_SLIDER_THUMB;
pub(crate) const ANIMATION_SPEED_TRACK_TRAVEL: f64 =
    ANIMATION_SPEED_TRACK_WIDTH - ANIMATION_SPEED_THUMB;

/// Maps a native slider value (track percent 0..=100) to `animationSpeed`
/// hundredths in 25..=200, snapped to 5.
pub(crate) fn animation_speed_from_slider(text: &str) -> Result<i64, String> {
    let percent: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("invalid animation speed value '{text}'"))?;
    if !percent.is_finite() {
        return Err(format!("invalid animation speed value '{text}'"));
    }
    let span = (ANIMATION_SPEED_MAX - ANIMATION_SPEED_MIN) as f64;
    let raw = ANIMATION_SPEED_MIN as f64 + percent.clamp(0.0, 100.0) / 100.0 * span;
    let steps = ((raw - ANIMATION_SPEED_MIN as f64) / ANIMATION_SPEED_STEP).round();
    let snapped = ANIMATION_SPEED_MIN + (steps * ANIMATION_SPEED_STEP) as i64;
    Ok(snapped.clamp(ANIMATION_SPEED_MIN, ANIMATION_SPEED_MAX))
}

/// Surface glass steppers: action prefix and the percent key each one moves. The dock surface
/// overrides (`dock.surface*`) use the same stepper pattern.
pub(crate) const GLASS_STEP_KEYS: [(&str, &str); 4] = [
    ("settings.surface-saturation.", "surfaceSaturationPercent"),
    ("settings.dock-surface-opacity.", "dock.surfaceOpacity"),
    ("settings.dock-surface-blur.", "dock.surfaceBlurPercent"),
    (
        "settings.dock-outline-opacity.",
        "dock.surfaceOutlineOpacity",
    ),
];

pub(crate) fn step(value: &str) -> Option<i8> {
    match value {
        "down" => Some(-1),
        "up" => Some(1),
        _ => None,
    }
}

#[cfg(test)]
mod key_target_tests {
    use super::slider_key_target;

    #[test]
    fn arrows_step_one_unit_and_clamp_to_the_range() {
        assert_eq!(slider_key_target("Right", 50, 0, 100), Some(51));
        assert_eq!(slider_key_target("Up", 50, 0, 100), Some(51));
        assert_eq!(slider_key_target("Left", 50, 0, 100), Some(49));
        assert_eq!(slider_key_target("Down", 50, 0, 100), Some(49));
        assert_eq!(slider_key_target("Right", 100, 0, 100), Some(100));
        assert_eq!(slider_key_target("Left", 0, 0, 100), Some(0));
    }

    #[test]
    fn page_keys_step_ten_and_home_end_jump_to_the_bounds() {
        assert_eq!(slider_key_target("PageUp", 95, 4, 100), Some(100));
        assert_eq!(slider_key_target("PageDown", 10, 4, 100), Some(4));
        assert_eq!(slider_key_target("Home", 50, 4, 100), Some(4));
        assert_eq!(slider_key_target("End", 50, 4, 100), Some(100));
    }

    #[test]
    fn other_keys_are_not_slider_keys() {
        assert_eq!(slider_key_target("Tab", 50, 0, 100), None);
        assert_eq!(slider_key_target("a", 50, 0, 100), None);
    }
}
