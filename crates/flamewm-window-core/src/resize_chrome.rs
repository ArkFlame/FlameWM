//! KDE Breeze + `KWin` resize band and corner sizes, as device pixels at a fractional output scale.
//!
//! Ported from `.vendor/` (read-only reference):
//! - Breeze `Normal` border (the default when `BorderSize` is unset, see
//!   `.vendor/kdecoration-master/src/decorationthemeprovider.cpp:16`): sides and bottom are
//!   `baseSize * 2`, `baseSize = max(1 device px, smallSpacing)`
//!   (`.vendor/breeze-main/kdecoration/breezedecoration.cpp:296-322`).
//! - `smallSpacing = max(2, gridUnit / 4)`, `largeSpacing = gridUnit`, and
//!   `gridUnit` = even-rounded `M` bounding height of the UI font
//!   (`.vendor/kdecoration-master/src/decorationsettings.cpp:15-30`).
//! - Corner: the top and bottom corner zones are `2 * largeSpacing` long
//!   (`.vendor/kdecoration-master/src/decoration.cpp:215`, `221`, `223`); a corner is only a side
//!   border band that meets the top or bottom band, so it never widens across the titlebar.
//! - The titlebar area is tested before any border zone (`decoration.cpp:209-212`), so titlebar
//!   buttons always win over a resize zone.
//!
//! Device pixels come from the scale; logical values divide by it once, so scale is applied
//! exactly once per consumer. The user's font is IBM Plex Sans 10 pt; its `M` bounding box is
//! assumed to be 10 px at 100 % (`GRID_UNIT_100`), so 100 % gives a 4 px band and 20 px corner.

/// Smallest and largest supported output scale, percent. Steps are 5 %.
pub const SCALE_MIN_PCT: u32 = 100;
pub const SCALE_MAX_PCT: u32 = 200;

/// Assumed KDE `gridUnit` at 100 %, in device px (IBM Plex Sans 10 pt at 96 dpi).
const GRID_UNIT_100: i64 = 10;

/// Resize band and corner length, in device pixels, for one output scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeChrome {
    /// Width of the side and top bands, and the bottom band of a bordered window.
    pub band_device: i32,
    /// Length of a corner zone along each side, measured from the top or bottom edge.
    pub corner_device: i32,
    /// The scale this was computed for, percent.
    pub scale_pct: u32,
}

impl ResizeChrome {
    /// Band width in logical px: device px divided by the scale, rounded to nearest, at least 1.
    #[must_use]
    pub fn band_logical(self) -> i32 {
        to_logical(self.band_device, self.scale_pct)
    }

    /// Corner length in logical px: device px divided by the scale, rounded to nearest, at least 1.
    #[must_use]
    pub fn corner_logical(self) -> i32 {
        to_logical(self.corner_device, self.scale_pct)
    }
}

/// Snap a percentage to the nearest 5 % step inside the supported range.
#[must_use]
pub fn snap_scale_pct(pct: u32) -> u32 {
    let stepped = (pct.saturating_add(2) / 5) * 5;
    stepped.clamp(SCALE_MIN_PCT, SCALE_MAX_PCT)
}

/// Scale percent from a physical titlebar height against its logical height.
#[must_use]
pub fn scale_pct_from_titlebar(titlebar_device: i32, titlebar_logical: i32) -> u32 {
    if titlebar_device <= 0 || titlebar_logical <= 0 {
        return SCALE_MIN_PCT;
    }
    let pct = i64::from(titlebar_device) * 100 / i64::from(titlebar_logical);
    snap_scale_pct(u32::try_from(pct).unwrap_or(SCALE_MAX_PCT))
}

/// Breeze/KWin resize chrome at `scale_pct` (snapped to a 5 % step inside 100..=200).
#[must_use]
pub fn resize_chrome(scale_pct: u32) -> ResizeChrome {
    let pct = snap_scale_pct(scale_pct);
    // KDE's gridUnit: the scaled `M` height, rounded to nearest, then made even.
    let scaled = (GRID_UNIT_100 * i64::from(pct) + 50) / 100;
    let grid_unit = scaled + scaled % 2;
    let small_spacing = (grid_unit / 4).max(2);
    // Breeze `Normal` is `baseSize * 2`; baseSize is at least one device pixel.
    let band = 2 * small_spacing.max(1);
    ResizeChrome {
        band_device: i32::try_from(band).unwrap_or(i32::MAX),
        corner_device: i32::try_from(2 * grid_unit).unwrap_or(i32::MAX),
        scale_pct: pct,
    }
}

fn to_logical(device: i32, pct: u32) -> i32 {
    let pct = i64::from(pct.max(1));
    let value = (i64::from(device) * 100 + pct / 2) / pct;
    i32::try_from(value.max(1)).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values at 100/125/150/175/200 %, measured by this formula (see the module doc).
    #[test]
    fn breeze_normal_band_and_corner_at_common_scales() {
        let cases = [
            // pct, band_device, corner_device, band_logical, corner_logical
            (100, 4, 20, 4, 20),
            (125, 6, 28, 5, 22),
            (150, 8, 32, 5, 21),
            (175, 8, 36, 5, 21),
            (200, 10, 40, 5, 20),
        ];
        for (pct, band_dev, corner_dev, band_log, corner_log) in cases {
            let c = resize_chrome(pct);
            assert_eq!(c.band_device, band_dev, "band device at {pct}%");
            assert_eq!(c.corner_device, corner_dev, "corner device at {pct}%");
            assert_eq!(c.band_logical(), band_log, "band logical at {pct}%");
            assert_eq!(c.corner_logical(), corner_log, "corner logical at {pct}%");
        }
    }

    #[test]
    fn scale_snaps_to_five_percent_steps_inside_range() {
        assert_eq!(snap_scale_pct(96), SCALE_MIN_PCT);
        assert_eq!(snap_scale_pct(103), 105);
        assert_eq!(snap_scale_pct(90), SCALE_MIN_PCT);
        assert_eq!(snap_scale_pct(260), SCALE_MAX_PCT);
    }

    #[test]
    fn titlebar_ratio_recovers_the_output_scale() {
        // 31 logical px titlebar: 31 at 100 %, 62 at 200 %.
        assert_eq!(scale_pct_from_titlebar(31, 31), 100);
        assert_eq!(scale_pct_from_titlebar(47, 31), 150);
        assert_eq!(scale_pct_from_titlebar(62, 31), 200);
        assert_eq!(scale_pct_from_titlebar(0, 31), 100);
    }

    #[test]
    fn band_is_never_wider_than_the_corner() {
        for pct in (SCALE_MIN_PCT..=SCALE_MAX_PCT).step_by(5) {
            let c = resize_chrome(pct);
            assert!(c.band_logical() < c.corner_logical(), "{pct}%");
        }
    }
}
