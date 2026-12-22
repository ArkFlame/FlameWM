//! X11 per-output scale via `RandR`: pure planning and a thin apply step.
//!
//! The scale percent persisted in
//! `flamewm_platform::settings::product::per_output_scale` is a logical-to-physical
//! multiplier (100 = 1.0). For a non-1.0 scale we plan a `RandR` output transform that
//! scales the framebuffer up to fill the physical mode, shrink the framebuffer (and its
//! panning region) to the resulting logical size, and apply the result through `x11rb`.
//!
//! Planning is pure data with no native handles, so the arithmetic is unit-tested without
//! an X server.

use std::collections::BTreeMap;

use x11rb::protocol::render::Fixed;

/// 16.16 fixed-point value for `1.0` (the third diagonal element of the matrix).
const FIXED_ONE: Fixed = 1 << 16;

/// Pure `RandR` scale plan for one output. Contains no native handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScalePlan {
    /// Logical framebuffer size (physical size divided by the scale, rounded up), at least 1x1.
    pub logical_width: u16,
    pub logical_height: u16,
    /// 3x3 16.16 fixed-point transform matrix. `RandR` maps output (destination) pixels to
    /// framebuffer (source) pixels, so the diagonal holds `1 / scale`: the framebuffer is
    /// stretched up to the physical mode.
    pub transform: [[Fixed; 3]; 3],
}

/// Plans the `RandR` transform for `output` from the persisted per-output scale map.
///
/// Returns `None` when the output has no saved scale, the saved value is 100% (1.0), or
/// the value is outside the supported 100..=200 range in 5% steps.
#[must_use]
pub fn plan_output_scale(
    per_output_scale: &BTreeMap<String, u16>,
    output: &str,
    physical_width: u16,
    physical_height: u16,
) -> Option<ScalePlan> {
    let percent = *per_output_scale.get(output)?;
    plan_scale(percent, physical_width, physical_height)
}

/// Pure scale math: builds the transform and logical framebuffer for a valid percent.
///
/// A 100% scale (1.0) is a no-op and returns `None`, as do percentages outside the
/// supported 100..=200 range in 5% steps.
#[must_use]
pub fn plan_scale(percent: u16, physical_width: u16, physical_height: u16) -> Option<ScalePlan> {
    if percent == 100 || !(100..=200).contains(&percent) || percent % 5 != 0 {
        return None;
    }
    // Destination-to-source matrix: `1 / scale`, floored so the scan region never exceeds the
    // logical framebuffer below.
    let inverse = (i64::from(FIXED_ONE) * 100 / i64::from(percent)) as Fixed;
    Some(ScalePlan {
        logical_width: logical_dimension(physical_width, percent),
        logical_height: logical_dimension(physical_height, percent),
        transform: [[inverse, 0, 0], [0, inverse, 0], [0, 0, FIXED_ONE]],
    })
}

/// `ceil(physical / scale)`, at least 1. Rounding up keeps the server's scan region, which
/// pixman rounds outwards, inside the framebuffer.
fn logical_dimension(physical: u16, percent: u16) -> u16 {
    let logical = (u32::from(physical) * 100).div_ceil(u32::from(percent));
    u16::try_from(logical.max(1)).unwrap_or(u16::MAX)
}

/// Width or height the server scans from the framebuffer for a mode dimension `mode` under the
/// diagonal entry `entry`: `ceil(mode * entry / 2^16)`, the rounded-outwards image of the mode box.
#[cfg(test)]
fn scan_extent(entry: Fixed, mode: u16) -> i64 {
    let scaled = i64::from(entry) * i64::from(mode);
    (scaled + i64::from(FIXED_ONE) - 1) / i64::from(FIXED_ONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_and_unsupported_scales_are_no_ops() {
        assert_eq!(plan_scale(100, 1920, 1080), None);
        assert_eq!(plan_scale(99, 1920, 1080), None);
        assert_eq!(plan_scale(201, 1920, 1080), None);
        assert_eq!(plan_scale(103, 1920, 1080), None);
        assert_eq!(plan_scale(0, 1920, 1080), None);
    }

    #[test]
    fn scale_150_shrinks_framebuffer_and_builds_an_inverse_diagonal_transform() {
        let plan = plan_scale(150, 1920, 1080).unwrap();
        assert_eq!(plan.logical_width, 1280);
        assert_eq!(plan.logical_height, 720);
        assert_eq!(plan.transform[0], [43690, 0, 0]); // (1 / 1.5) * 2^16 = 43690.7
        assert_eq!(plan.transform[1], [0, 43690, 0]);
        assert_eq!(plan.transform[2], [0, 0, FIXED_ONE]);
        // The server scans 1920 mode pixels from a 1280 framebuffer, not 2880 (the old direction).
        assert_eq!(scan_extent(plan.transform[0][0], 1920), 1280);
    }

    #[test]
    fn scale_125_rounds_logical_dimensions_up_and_inverts_the_scale() {
        let plan = plan_scale(125, 1920, 1080).unwrap();
        assert_eq!(plan.logical_width, 1536);
        assert_eq!(plan.logical_height, 864);
        assert_eq!(plan.transform[0][0], 52428); // (1 / 1.25) * 2^16 = 52428.8
    }

    #[test]
    fn fractional_scale_rounds_fixed_point_and_dimensions() {
        let plan = plan_scale(110, 1920, 1080).unwrap();
        assert_eq!(plan.logical_width, 1746); // 1920 / 1.1 = 1745.45, rounded up
        assert_eq!(plan.logical_height, 982); // 1080 / 1.1 = 981.82, rounded up
        assert_eq!(plan.transform[0][0], 59578); // (1 / 1.1) * 2^16 = 59578.18
        assert_eq!(plan.transform[1][1], 59578);
    }

    #[test]
    fn scan_region_fits_the_logical_framebuffer_for_every_supported_scale() {
        for (width, height) in [
            (1920_u16, 1080_u16),
            (1366, 768),
            (2560, 1440),
            (3840, 2160),
        ] {
            for percent in (105_u16..=200).step_by(5) {
                let plan = plan_scale(percent, width, height).unwrap();
                assert!(
                    scan_extent(plan.transform[0][0], width) <= i64::from(plan.logical_width),
                    "{percent}% {width}x{height}: width scan exceeds framebuffer"
                );
                assert!(
                    scan_extent(plan.transform[1][1], height) <= i64::from(plan.logical_height),
                    "{percent}% {width}x{height}: height scan exceeds framebuffer"
                );
            }
        }
    }

    #[test]
    fn tiny_modes_never_produce_a_zero_logical_dimension() {
        let plan = plan_scale(200, 1, 1).unwrap();
        assert_eq!(plan.logical_width, 1);
        assert_eq!(plan.logical_height, 1);
    }

    #[test]
    fn plan_output_scale_reads_only_the_named_output() {
        let scales = BTreeMap::from([
            ("eDP-1".to_owned(), 150_u16),
            ("HDMI-1".to_owned(), 100_u16),
        ]);
        assert_eq!(
            plan_output_scale(&scales, "eDP-1", 1920, 1080),
            plan_scale(150, 1920, 1080)
        );
        assert_eq!(plan_output_scale(&scales, "HDMI-1", 1920, 1080), None);
        assert_eq!(plan_output_scale(&scales, "DP-9", 1920, 1080), None);
    }
}
