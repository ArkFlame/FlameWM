//! Blue light filter and Night Shift schedule: one owner for the product maths.
//!
//! Every session and the settings UI read the same functions, so the slider value, the schedule
//! window and the applied colour cannot drift between X11, Wayland, and the preview. Nothing here
//! touches a display: the session decides how to apply the returned ramp.

use crate::settings::{SettingValue, SettingsSnapshot, boolean_value};

/// Key of the filter intensity (0..=100). `0` is neutral; `100` is the warmest step.
pub const BLUE_LIGHT_FILTER_KEY: &str = "blueLightFilter";

/// Key of the Night Shift master switch.
pub const NIGHT_SHIFT_KEY: &str = "nightShift";

/// Key of the schedule switch. Only meaningful while [`NIGHT_SHIFT_KEY`] is on.
pub const NIGHT_SHIFT_SCHEDULE_KEY: &str = "nightShiftSchedule";

/// Key of the schedule start, as minutes after local midnight (0..=1439).
pub const NIGHT_SHIFT_START_KEY: &str = "nightShiftStart";

/// Key of the schedule end, as minutes after local midnight (0..=1439).
pub const NIGHT_SHIFT_END_KEY: &str = "nightShiftEnd";

/// Default intensity: a visible but gentle warm shift.
pub const DEFAULT_INTENSITY: u8 = 40;

/// Default schedule window, 21:00 to 07:00, the common desktop-night range.
pub const DEFAULT_START_MINUTES: u32 = 21 * 60;
pub const DEFAULT_END_MINUTES: u32 = 7 * 60;

/// A resolved filter state: whether it is on now and how warm it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlueLightState {
    /// Intensity to apply, `0` when the filter is off.
    pub intensity: u8,
    /// Whether a schedule is configured and currently inside its window.
    pub scheduled_inside: bool,
}

impl BlueLightState {
    /// Whether any warmth should be applied.
    #[must_use]
    pub const fn is_active(self) -> bool {
        self.intensity > 0
    }
}

/// The configured filter values, independent of the current time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlueLightConfig {
    /// Slider value, already clamped to `0..=100`.
    pub intensity: u8,
    /// `nightShift`: the feature is enabled at all.
    pub night_shift: bool,
    /// `nightShiftSchedule`: the enabled state follows the start/end window.
    pub schedule: bool,
    pub start_minutes: u32,
    pub end_minutes: u32,
}

impl Default for BlueLightConfig {
    fn default() -> Self {
        Self {
            intensity: DEFAULT_INTENSITY,
            night_shift: false,
            schedule: false,
            start_minutes: DEFAULT_START_MINUTES,
            end_minutes: DEFAULT_END_MINUTES,
        }
    }
}

impl BlueLightConfig {
    /// Reads the config from a settings snapshot, keeping product defaults for missing or
    /// ill-typed values so a hand-edited file cannot put a session in an odd state.
    #[must_use]
    pub fn from_snapshot(snapshot: &SettingsSnapshot) -> Self {
        let defaults = Self::default();
        BlueLightConfig {
            intensity: percent_value(snapshot, BLUE_LIGHT_FILTER_KEY)
                .map_or(defaults.intensity, |value| value.min(100)),
            night_shift: boolean_value(snapshot, NIGHT_SHIFT_KEY).unwrap_or(defaults.night_shift),
            schedule: boolean_value(snapshot, NIGHT_SHIFT_SCHEDULE_KEY)
                .unwrap_or(defaults.schedule),
            start_minutes: minutes_value(snapshot, NIGHT_SHIFT_START_KEY)
                .unwrap_or(defaults.start_minutes),
            end_minutes: minutes_value(snapshot, NIGHT_SHIFT_END_KEY)
                .unwrap_or(defaults.end_minutes),
        }
    }
}

fn percent_value(snapshot: &SettingsSnapshot, key: &str) -> Option<u8> {
    match snapshot.values.get(key) {
        Some(SettingValue::Percent(value)) => Some(*value),
        Some(SettingValue::Integer(value)) => u8::try_from(*value).ok().filter(|v| *v <= 100),
        _ => None,
    }
}

fn minutes_value(snapshot: &SettingsSnapshot, key: &str) -> Option<u32> {
    match snapshot.values.get(key) {
        Some(SettingValue::Integer(value)) => u32::try_from(*value)
            .ok()
            .filter(|minutes| *minutes < MINUTES_PER_DAY),
        _ => None,
    }
}

/// Minutes in one day.
pub const MINUTES_PER_DAY: u32 = 24 * 60;

/// Formats minutes after midnight as `HH:MM`, saturating outside the day.
#[must_use]
pub fn format_minutes(minutes: u32) -> String {
    let minutes = minutes.min(MINUTES_PER_DAY - 1);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Parses `HH:MM` into minutes after midnight; accepts `H:MM` too.
#[must_use]
pub fn parse_minutes(text: &str) -> Option<u32> {
    let (hours, minutes) = text.trim().split_once(':')?;
    let hours: u32 = hours.trim().parse().ok()?;
    let minutes: u32 = minutes.trim().parse().ok()?;
    (hours < 24 && minutes < 60)
        .then_some(hours * 60 + minutes)
        .filter(|value| *value < MINUTES_PER_DAY)
}

/// Whether `now` falls inside the `[start, end)` window, wrapping over midnight when
/// `start > end`. An empty window (`start == end`) is never active: it is the only reading that
/// does not make the schedule either always-on or undefined.
#[must_use]
pub(crate) const fn schedule_active(
    now_minutes: u32,
    start_minutes: u32,
    end_minutes: u32,
) -> bool {
    let now = now_minutes % MINUTES_PER_DAY;
    let start = start_minutes % MINUTES_PER_DAY;
    let end = end_minutes % MINUTES_PER_DAY;
    if start == end {
        return false;
    }
    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

/// Resolves the filter for `now_minutes`: the schedule decides whether the filter is applied, and
/// the slider decides how warm it is.
#[must_use]
pub fn resolve_at(config: BlueLightConfig, now_minutes: u32) -> BlueLightState {
    if !config.night_shift {
        return BlueLightState::default();
    }
    let inside = if config.schedule {
        schedule_active(now_minutes, config.start_minutes, config.end_minutes)
    } else {
        true
    };
    BlueLightState {
        intensity: if inside { config.intensity.min(100) } else { 0 },
        scheduled_inside: config.schedule && inside,
    }
}

/// One channel's ramp multiplier in thousandths of full scale.
///
/// Blue is reduced the most and red the least, which is what a warm/amber filter does. `0` is
/// exactly neutral (every channel at 1000) so an off filter can never tint the output.
#[must_use]
pub fn channel_permille(intensity: u8) -> (u32, u32, u32) {
    let intensity = u32::from(intensity.min(100));
    // Warmth 0..=1000. Red keeps full scale; green loses up to 18% and blue up to 45%, the
    // range a 6500K -> ~3400K shift needs without turning white into orange.
    let red = 1000;
    let green = 1000 - (intensity * 180) / 100;
    let blue = 1000 - (intensity * 450) / 100;
    (red, green, blue)
}

/// Settings key of the compositor colour filter, shared with the Wayland session.
pub const COLOUR_FILTER_KEY: &str = "colourFilter";

/// Whether the committed `colourFilter` is `invert`.
///
/// Only invert has a gamma form: a per-channel ramp maps each channel independently, so it can
/// invert but cannot express grayscale or colour-blind matrices, which mix channels. X11 leaves
/// those unapplied.
#[must_use]
pub fn gamma_inverts(snapshot: &SettingsSnapshot) -> bool {
    matches!(
        snapshot.values.get(COLOUR_FILTER_KEY),
        Some(SettingValue::Text(value)) if value == "invert"
    )
}

/// A gamma ramp of `size` entries per channel, scaled by [`channel_permille`].
///
/// `invert` flips each input level before the warmth scales it, so the result is
/// `warmth(1 - input)`. The linear ramp is deliberate: it matches what `xrandr --gamma` and most
/// night-light tools upload, so the visual result is the familiar one. Returns empty vectors for a
/// zero size.
#[must_use]
pub fn gamma_ramp(size: usize, intensity: u8, invert: bool) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    if size == 0 {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let (red, green, blue) = channel_permille(intensity);
    let scale = |permille: u32| -> Vec<u16> {
        (0..size)
            .map(|index| {
                let level = u64::from(u16::MAX) * index as u64 / (size as u64 - 1).max(1);
                let level = if invert {
                    u64::from(u16::MAX) - level
                } else {
                    level
                };
                u16::try_from(level * u64::from(permille) / 1000).unwrap_or(u16::MAX)
            })
            .collect()
    };
    (scale(red), scale(green), scale(blue))
}

/// Premultiplied-free RGBA for a compositor that can only blend an overlay.
///
/// Wayland has no output gamma ramp exposed through Smithay, so the compositor warms the frame by
/// covering it with an amber veil instead of recolouring the scanout. This is an approximation,
/// not a colourimetric calibration: it lifts the black level toward amber, where a real gamma ramp
/// would keep blacks black. It is the honest option that still works on every Wayland backend, and
/// the intensity curve matches [`channel_permille`]'s warmth so both sessions feel the same.
///
/// `0` intensity returns `[0.0, 0.0, 0.0, 0.0]`, so an off filter never tints the output.
/// Amber tint of the veil as `[R, G, B]`: full red, a little green, no blue, which is what a
/// 3400K-ish look reads as. Shared by [`overlay_rgba`] and [`gamma_lut`].
pub const VEIL_TINT: [f32; 3] = [1.0, 0.62, 0.18];

/// Veil opacity added per intensity step, so intensity 100 is alpha 0.25.
/// The alpha curve is `intensity / 400`, kept as an exact f64 quotient: the f32 product
/// `40 * 0.0025f32` rounds to just below `0.1`, which moved the first LUT entry from 6554 to 6553.
const VEIL_ALPHA_DIVISOR: f64 = 400.0;

/// Exact veil opacity for `intensity`, clamped to `0..=100`. The single source of the veil alpha curve.
#[must_use]
pub(crate) fn veil_alpha_exact(intensity: u8) -> f64 {
    f64::from(intensity.min(100)) / VEIL_ALPHA_DIVISOR
}

/// Veil opacity for `intensity` as used by the overlay pass.
#[must_use]
pub(crate) fn veil_alpha(intensity: u8) -> f32 {
    veil_alpha_exact(intensity) as f32
}

#[must_use]
pub fn overlay_rgba(intensity: u8) -> [f32; 4] {
    if intensity == 0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [
        VEIL_TINT[0],
        VEIL_TINT[1],
        VEIL_TINT[2],
        veil_alpha(intensity),
    ]
}

/// Per-channel hardware ramps (R, G, B) of `size` entries that reproduce the veil exactly.
///
/// Entry `i` of channel `c` is `round(65535 * ((1 - a) * i / (size - 1) + a * T_c))`, where `a` is
/// [`veil_alpha`] and `T_c` is [`VEIL_TINT`]. That is the veil's per-channel affine, which a
/// per-channel LUT can express and a 3x3 matrix cannot (it has no offset term). Intensity `0` gives
/// the identity ramp. Values are monotonic and clamped to `0..=65535`. Returns three empty vectors
/// when `size < 2`.
#[must_use]
pub fn gamma_lut(intensity: u8, size: usize) -> [Vec<u16>; 3] {
    if size < 2 {
        return [Vec::new(), Vec::new(), Vec::new()];
    }
    let alpha = veil_alpha_exact(intensity);
    let last = (size - 1) as f64;
    let full = f64::from(u16::MAX);
    let ramp = |tint: f32| -> Vec<u16> {
        let tint = f64::from(tint);
        (0..size)
            .map(|index| {
                let level = (1.0 - alpha) * index as f64 / last + alpha * tint;
                let scaled = (level * full).round().clamp(0.0, full);
                scaled as u16
            })
            .collect()
    };
    [ramp(VEIL_TINT[0]), ramp(VEIL_TINT[1]), ramp(VEIL_TINT[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_intensity_is_exactly_neutral() {
        assert_eq!(channel_permille(0), (1000, 1000, 1000));
        let (red, green, blue) = gamma_ramp(4, 0, false);
        assert_eq!(red, green);
        assert_eq!(green, blue);
        assert_eq!(red, vec![0, 21_845, 43_690, u16::MAX]);
    }

    /// Invert flips each level; warmth then scales the flipped level, so blue stays the lowest.
    #[test]
    fn invert_composes_with_the_warmth_after_flipping() {
        let (red, green, blue) = gamma_ramp(3, 100, true);
        // Full warmth at 100: red unscaled, green x0.82, blue x0.55. The middle level is 32767,
        // flipped to 32768 by the integer ramp step.
        assert_eq!(red, vec![u16::MAX, 32_768, 0]);
        assert_eq!(green, vec![53_738, 26_869, 0]);
        assert_eq!(blue, vec![36_044, 18_022, 0]);
        // Invert with no warmth is the exact mirror of the linear ramp.
        let (mirror, _, _) = gamma_ramp(3, 0, true);
        assert_eq!(mirror, vec![u16::MAX, 32_768, 0]);
    }

    #[test]
    fn colour_filter_setting_selects_only_invert_for_gamma() {
        let with = |value: &str| SettingsSnapshot {
            revision: 0,
            values: [(
                COLOUR_FILTER_KEY.to_owned(),
                SettingValue::Text(value.to_owned()),
            )]
            .into_iter()
            .collect(),
        };
        let empty = SettingsSnapshot {
            revision: 0,
            values: Default::default(),
        };
        assert!(gamma_inverts(&with("invert")));
        assert!(!gamma_inverts(&with("grayscale")));
        assert!(!gamma_inverts(&with("none")));
        assert!(!gamma_inverts(&empty));
    }

    #[test]
    fn more_intensity_is_warmer_and_clamped() {
        let (_, green_50, blue_50) = channel_permille(50);
        let (_, green_100, blue_100) = channel_permille(100);
        assert!(blue_50 < green_50, "blue must fall further than green");
        assert!(blue_100 < blue_50);
        assert!(green_100 < green_50);
        // An out-of-range slider value cannot produce a colder-than-neutral or negative ramp.
        assert_eq!(channel_permille(250), channel_permille(100));
        assert_eq!(channel_permille(0).0, 1000);
    }

    #[test]
    fn schedule_handles_daytime_window_and_an_exclusive_end() {
        let (start, end) = (8 * 60, 17 * 60);
        assert!(!schedule_active(start - 1, start, end));
        assert!(schedule_active(start, start, end));
        assert!(schedule_active(end - 1, start, end));
        assert!(
            !schedule_active(end, start, end),
            "the end boundary is exclusive"
        );
    }

    #[test]
    fn schedule_wraps_across_midnight() {
        let (start, end) = (22 * 60, 6 * 60);
        assert!(schedule_active(23 * 60, start, end));
        assert!(schedule_active(0, start, end));
        assert!(schedule_active(5 * 60 + 59, start, end));
        assert!(!schedule_active(6 * 60, start, end));
        assert!(!schedule_active(12 * 60, start, end));
    }

    #[test]
    fn an_empty_schedule_window_is_never_active() {
        for now in [0, 6 * 60, 12 * 60, 23 * 60] {
            assert!(!schedule_active(now, 9 * 60, 9 * 60));
        }
    }

    #[test]
    fn night_shift_off_never_applies_the_filter() {
        let config = BlueLightConfig {
            intensity: 80,
            night_shift: false,
            schedule: false,
            ..BlueLightConfig::default()
        };
        assert_eq!(resolve_at(config, 0), BlueLightState::default());
        assert!(!resolve_at(config, 0).is_active());
    }

    #[test]
    fn a_disabled_schedule_applies_the_slider_all_day() {
        let config = BlueLightConfig {
            intensity: 60,
            night_shift: true,
            schedule: false,
            ..BlueLightConfig::default()
        };
        for now in [0, 12 * 60, 23 * 60] {
            let state = resolve_at(config, now);
            assert_eq!(state.intensity, 60);
            assert!(
                !state.scheduled_inside,
                "no schedule means nothing is 'inside'"
            );
        }
    }

    #[test]
    fn an_enabled_schedule_only_applies_inside_the_window() {
        let config = BlueLightConfig {
            intensity: 70,
            night_shift: true,
            schedule: true,
            start_minutes: 22 * 60,
            end_minutes: 6 * 60,
        };
        assert_eq!(resolve_at(config, 23 * 60).intensity, 70);
        assert!(resolve_at(config, 23 * 60).scheduled_inside);
        assert_eq!(resolve_at(config, 12 * 60).intensity, 0);
        assert!(!resolve_at(config, 12 * 60).scheduled_inside);
    }

    #[test]
    fn config_reads_typed_values_and_keeps_defaults_otherwise() {
        let mut snapshot = SettingsSnapshot::new(1);
        assert_eq!(
            BlueLightConfig::from_snapshot(&snapshot),
            BlueLightConfig::default()
        );

        snapshot
            .values
            .insert(BLUE_LIGHT_FILTER_KEY.into(), SettingValue::Percent(75));
        snapshot
            .values
            .insert(NIGHT_SHIFT_KEY.into(), SettingValue::Boolean(true));
        snapshot
            .values
            .insert(NIGHT_SHIFT_SCHEDULE_KEY.into(), SettingValue::Boolean(true));
        snapshot
            .values
            .insert(NIGHT_SHIFT_START_KEY.into(), SettingValue::Integer(1_320));
        snapshot
            .values
            .insert(NIGHT_SHIFT_END_KEY.into(), SettingValue::Integer(360));
        let config = BlueLightConfig::from_snapshot(&snapshot);
        assert_eq!(
            config,
            BlueLightConfig {
                intensity: 75,
                night_shift: true,
                schedule: true,
                start_minutes: 1_320,
                end_minutes: 360,
            }
        );

        // A wrong type or an out-of-day value keeps the default instead of being trusted.
        snapshot
            .values
            .insert(NIGHT_SHIFT_START_KEY.into(), SettingValue::Integer(10_000));
        snapshot.values.insert(
            BLUE_LIGHT_FILTER_KEY.into(),
            SettingValue::Text("warm".into()),
        );
        let config = BlueLightConfig::from_snapshot(&snapshot);
        assert_eq!(config.start_minutes, DEFAULT_START_MINUTES);
        assert_eq!(config.intensity, DEFAULT_INTENSITY);
    }

    #[test]
    fn the_overlay_is_off_at_zero_and_warmer_with_intensity() {
        assert_eq!(overlay_rgba(0), [0.0, 0.0, 0.0, 0.0]);
        let half = overlay_rgba(50);
        let full = overlay_rgba(100);
        assert_eq!(half[0], 1.0);
        assert!(half[2] < half[1], "the veil must be amber, not white");
        assert!(full[3] > half[3], "more intensity is a stronger veil");
        assert!(full[3] < 0.3, "even full strength must not hide the screen");
        assert_eq!(overlay_rgba(250), full, "out-of-range values are clamped");
    }

    #[test]
    fn gamma_lut_is_identity_at_zero_intensity() {
        let [red, green, blue] = gamma_lut(0, 256);
        // 65535 / 255 == 257 exactly, so the identity ramp is 257 * index.
        for index in 0..256_u16 {
            let expected = 257 * index;
            assert_eq!(red[usize::from(index)], expected);
            assert_eq!(green[usize::from(index)], expected);
            assert_eq!(blue[usize::from(index)], expected);
        }
    }

    #[test]
    fn gamma_lut_endpoints_match_the_veil_at_forty() {
        // Intensity 40 gives a = 0.1. Start is 65535 * a * T_c; end is 65535 * (1 - a + a * T_c).
        let [red, green, blue] = gamma_lut(40, 256);
        assert_eq!(red[0], 6554);
        assert_eq!(red[255], 65535);
        assert_eq!(green[0], 4063);
        assert_eq!(green[255], 63045);
        assert_eq!(blue[0], 1180);
        assert_eq!(blue[255], 60161);
    }

    #[test]
    fn gamma_lut_is_monotonic_and_full_scale_at_every_size() {
        for size in [256, 1024] {
            for intensity in [0, 40, 100, 250] {
                let channels = gamma_lut(intensity, size);
                for ramp in &channels {
                    assert_eq!(ramp.len(), size);
                    assert!(ramp.windows(2).all(|pair| pair[0] <= pair[1]));
                }
                assert_eq!(channels[0][size - 1], u16::MAX);
            }
        }
    }

    #[test]
    fn gamma_lut_is_empty_below_two_entries() {
        for size in [0, 1] {
            let channels = gamma_lut(40, size);
            assert!(channels.iter().all(Vec::is_empty));
        }
    }

    #[test]
    fn minutes_round_trip_through_the_ui_format() {
        for minutes in [0, 1, 59, 60, 9 * 60 + 5, 23 * 60 + 59] {
            assert_eq!(parse_minutes(&format_minutes(minutes)), Some(minutes));
        }
        assert_eq!(parse_minutes("7:05"), Some(7 * 60 + 5));
        assert_eq!(parse_minutes("24:00"), None);
        assert_eq!(parse_minutes("12:60"), None);
        assert_eq!(parse_minutes("noon"), None);
    }
}
