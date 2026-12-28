//! Per-output brightness policy shared by the window managers.
//!
//! The built-in panel keeps its backlight device. Every other output takes a level in
//! `BRIGHTNESS_FLOOR_PERCENT..=100`, applied through DDC/CI when the monitor answers and otherwise
//! as a software gain on the CRTC gamma table, composed with the night-light curve. Everything here
//! is pure: no I/O and no device access.

/// Lowest level an output may be dimmed to. Zero would leave a black screen with no key to recover
/// it, so the floor is the darkest reachable state.
pub const BRIGHTNESS_FLOOR_PERCENT: u8 = 5;

/// Percent moved by one brightness key press.
pub const BRIGHTNESS_STEP_PERCENT: u8 = 5;

/// Share of an output's level kept while the idle dim is on. 30% is KDE powerdevil's
/// `DimDisplay` ratio (`daemon/actions/bundled/dimdisplay.cpp`).
pub const IDLE_DIM_PERCENT: u8 = 30;

/// Clamps a requested level into the adjustable range.
#[must_use]
pub const fn clamp_percent(percent: u8) -> u8 {
    if percent < BRIGHTNESS_FLOOR_PERCENT {
        BRIGHTNESS_FLOOR_PERCENT
    } else if percent > 100 {
        100
    } else {
        percent
    }
}

/// The level one brightness key press reaches from `current`, clamped to the floor and to 100.
#[must_use]
pub const fn step_percent(current: u8, up: bool) -> u8 {
    let current = clamp_percent(current);
    if up {
        clamp_percent(current.saturating_add(BRIGHTNESS_STEP_PERCENT))
    } else {
        clamp_percent(current.saturating_sub(BRIGHTNESS_STEP_PERCENT))
    }
}

/// The level an output is dimmed to: `IDLE_DIM_PERCENT` of `percent`, within the adjustable range.
#[must_use]
pub const fn dimmed_percent(percent: u8) -> u8 {
    let scaled = u32::from(clamp_percent(percent)) * IDLE_DIM_PERCENT as u32 / 100;
    clamp_percent(scaled as u8)
}

/// Software gain for an output whose hardware carries `hardware` percent. While the idle dim is on,
/// the gain is the dimmed level. The stored level is never changed by this.
#[must_use]
pub const fn software_gain(hardware: u8, idle_dimmed: bool) -> u8 {
    if idle_dimmed {
        dimmed_percent(hardware)
    } else {
        hardware
    }
}

/// Idle time before the outputs dim for `idleDimMinutes`. Zero means the dim is off.
#[must_use]
pub fn idle_dim_after(minutes: u16) -> Option<std::time::Duration> {
    (minutes > 0).then(|| std::time::Duration::from_secs(u64::from(minutes) * 60))
}

/// Multiplies every entry of the three per-channel curves by `percent / 100`, in place. It runs after
/// the night-light curve, so warmth and brightness compose. 100 leaves the curves untouched.
pub fn scale_curves(curves: &mut [Vec<u16>; 3], percent: u8) {
    let percent = u32::from(clamp_percent(percent));
    if percent >= 100 {
        return;
    }
    for curve in curves.iter_mut() {
        for value in curve.iter_mut() {
            // The product is at most `u16::MAX * 100`, so the quotient always fits.
            *value = u16::try_from(u32::from(*value) * percent / 100).unwrap_or(u16::MAX);
        }
    }
}

/// Whether a connector is the built-in panel. The panel follows the backlight device; every other
/// connector is adjusted per output.
#[must_use]
pub fn is_panel_connector(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|prefix| connector.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_clamp_to_floor_and_full() {
        assert_eq!(clamp_percent(0), BRIGHTNESS_FLOOR_PERCENT);
        assert_eq!(clamp_percent(200), 100);
        assert_eq!(clamp_percent(50), 50);
    }

    #[test]
    fn steps_stop_at_floor_and_full() {
        assert_eq!(step_percent(100, true), 100);
        assert_eq!(step_percent(98, true), 100);
        assert_eq!(step_percent(7, false), BRIGHTNESS_FLOOR_PERCENT);
        assert_eq!(
            step_percent(BRIGHTNESS_FLOOR_PERCENT, false),
            BRIGHTNESS_FLOOR_PERCENT
        );
        assert_eq!(step_percent(50, false), 45);
        assert_eq!(step_percent(50, true), 55);
    }

    #[test]
    fn full_brightness_leaves_curves_identical() {
        let mut curves = [vec![0_u16, 1000, 65535], vec![0, 500], vec![7]];
        let before = curves.clone();
        scale_curves(&mut curves, 100);
        assert_eq!(curves, before);
    }

    #[test]
    fn half_brightness_halves_each_entry_and_keeps_black() {
        let mut curves = [vec![0_u16, 65534], vec![0, 200], vec![10, 20]];
        scale_curves(&mut curves, 50);
        assert_eq!(curves[0], vec![0, 32767]);
        assert_eq!(curves[1], vec![0, 100]);
        assert_eq!(curves[2], vec![5, 10]);
    }

    #[test]
    fn floor_scales_white_to_five_percent() {
        let mut curves = [vec![65535_u16], vec![65535], vec![65535]];
        scale_curves(&mut curves, 0);
        let floor = u16::try_from(65535_u32 * 5 / 100).expect("fits");
        assert_eq!(curves[0], vec![floor]);
    }

    #[test]
    fn idle_dim_keeps_thirty_percent_of_the_level_and_never_goes_below_the_floor() {
        assert_eq!(dimmed_percent(100), 30);
        assert_eq!(dimmed_percent(50), 15);
        assert_eq!(dimmed_percent(60), 18);
        assert_eq!(dimmed_percent(5), BRIGHTNESS_FLOOR_PERCENT);
        assert_eq!(dimmed_percent(0), BRIGHTNESS_FLOOR_PERCENT);
    }

    #[test]
    fn software_gain_is_the_level_until_the_dim_is_on() {
        assert_eq!(software_gain(60, false), 60);
        assert_eq!(software_gain(60, true), 18);
        assert_eq!(software_gain(100, true), 30);
    }

    #[test]
    fn idle_dim_is_off_for_zero_minutes() {
        assert_eq!(idle_dim_after(0), None);
        assert_eq!(
            idle_dim_after(5),
            Some(std::time::Duration::from_secs(300))
        );
    }

    #[test]
    fn only_built_in_panels_follow_the_backlight() {
        assert!(is_panel_connector("eDP-1"));
        assert!(is_panel_connector("LVDS-1"));
        assert!(!is_panel_connector("HDMI-A-1"));
        assert!(!is_panel_connector("DP-2"));
    }
}
