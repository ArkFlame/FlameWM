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

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::errors::ReplyError;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::render::Fixed;
use x11rb::protocol::xproto::{ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// 16.16 fixed-point value for `1.0` (the third diagonal element of the matrix).
const FIXED_ONE: Fixed = 1 << 16;

thread_local! {
    /// Per-output scales from the settings snapshot, keyed by connector name.
    static LIVE: RefCell<BTreeMap<String, u16>> = const { RefCell::new(BTreeMap::new()) };
    /// Set when `LIVE` changed and the root has not caught up. Starts set, so the first turn also
    /// clears any scale a crashed WM left on the server.
    static DIRTY: Cell<bool> = const { Cell::new(true) };
    /// The scale the root and the CRTC currently realise.
    static APPLIED: RefCell<Option<Applied>> = const { RefCell::new(None) };
    /// The refusal last reported, so a standing refusal is logged once, not every turn.
    static REFUSED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// A scale realised on the server: the output it covers, its percent and plan, and the physical
/// root size to return to when the scale is released.
#[derive(Debug, Clone)]
struct Applied {
    output: String,
    percent: u16,
    plan: ScalePlan,
    root_before: (u16, u16),
}

/// The CRTC-scanned output a scale can apply to. Only a single active output is scaled.
struct SingleOutput {
    name: String,
    physical: (u16, u16),
}

/// Whether the root scale applies for the current CRTC layout, and why it does not.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScaleDecision {
    /// One active output carries a saved scale, which is realised on it.
    Applied {
        name: String,
        percent: u16,
        plan: ScalePlan,
    },
    /// Nothing to realise: no active output, no saved scale, or a saved 100%.
    NoScale,
    /// More than one CRTC is active, so the single-output framebuffer scale cannot apply.
    /// `scaled` names the first saved non-100% output, the one the user asked to scale.
    MultipleOutputs { scaled: Option<String> },
}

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
    if percent == 100 || !(100..=200).contains(&percent) || !percent.is_multiple_of(5) {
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

/// Records the committed per-output scales. Only a change marks the root for an update, so an
/// unchanged settings sync costs nothing on the loop.
pub(crate) fn set_live(scales: BTreeMap<String, u16>) {
    LIVE.with(|live| {
        let mut live = live.borrow_mut();
        if *live != scales {
            *live = scales;
            DIRTY.with(|dirty| dirty.set(true));
        }
    });
}

/// Marks the root for an update after an output topology change: the scanning crtc or its physical
/// mode may have changed, so the realised scale must be recomputed on the next loop turn.
pub(crate) fn invalidate() {
    DIRTY.with(|dirty| dirty.set(true));
}

/// The `scale.<output>` entries of a settings snapshot, keyed by connector name.
#[must_use]
pub(crate) fn scales_from_snapshot(snapshot: &SettingsSnapshot) -> BTreeMap<String, u16> {
    snapshot
        .values
        .iter()
        .filter_map(|(key, value)| {
            let output = key.strip_prefix("scale.")?;
            let SettingValue::Integer(percent) = value else {
                return None;
            };
            Some((output.to_owned(), u16::try_from(*percent).ok()?))
        })
        .collect()
}

/// The 1/scale diagonal the server holds for the scale applied to the root; identity when none.
#[must_use]
pub(crate) fn inverse() -> Fixed {
    APPLIED.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(FIXED_ONE, |applied| applied.plan.transform[0][0])
    })
}

/// The output's plan and percent when a scale is applied to it, for the display snapshot.
#[must_use]
pub(crate) fn applied_for(output: &str) -> Option<(ScalePlan, u16)> {
    APPLIED.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|applied| applied.output == output)
            .map(|applied| (applied.plan, applied.percent))
    })
}

/// Composes a magnifier matrix with the output scale: `m * diag(inverse, inverse, 1)`. The scale
/// maps output pixels to logical framebuffer pixels first, so the magnifier keeps working in
/// logical units and its translation is unchanged.
#[must_use]
pub(crate) fn with_output_scale(m: [Fixed; 9], inverse: Fixed) -> [Fixed; 9] {
    [
        fixed_mul(m[0], inverse),
        0,
        m[2],
        0,
        fixed_mul(m[4], inverse),
        m[5],
        m[6],
        m[7],
        m[8],
    ]
}

/// Product of two 16.16 values.
fn fixed_mul(a: Fixed, b: Fixed) -> Fixed {
    (i64::from(a) * i64::from(b) / i64::from(FIXED_ONE)) as Fixed
}

/// Root sizes for a realisation: `(grow, settle)`. The root first grows to cover both the current
/// and the target size, so the transform can be sent while the old scan region still fits. It then
/// settles on the target. A shrink must send the transform before the resize, or the server
/// refuses it (`SetScreenSize` checks every CRTC's transformed bounds).
#[must_use]
fn root_extents(current: (u16, u16), target: (u16, u16)) -> ((u16, u16), (u16, u16)) {
    ((current.0.max(target.0), current.1.max(target.1)), target)
}

/// Brings the root and the scanning CRTC in line with the committed scales. A no-op unless the
/// scales changed since the last call. Called on the WM loop turn. A failed realisation is returned
/// once and not retried every turn; the next committed change tries again.
pub(crate) fn apply(conn: &RustConnection, root: Window) -> Result<(), ReplyError> {
    if !DIRTY.with(Cell::get) {
        return Ok(());
    }
    DIRTY.with(|dirty| dirty.set(false));
    let scales = LIVE.with(|live| live.borrow().clone());
    realise(conn, root, &scales)
}

/// Drops any scale: restores the physical root and the identity transform. Called on WM exit.
pub(crate) fn release(conn: &RustConnection, root: Window) -> Result<(), ReplyError> {
    realise(conn, root, &BTreeMap::new())
}

/// Pure decision for the framebuffer scale: `crtc_count` active CRTCs, `single` the output of the
/// only one (`None` when it drives nothing), and the saved per-output scales.
#[must_use]
fn scan_decision(
    crtc_count: usize,
    single: Option<&SingleOutput>,
    scales: &BTreeMap<String, u16>,
) -> ScaleDecision {
    if crtc_count > 1 {
        let scaled = scales
            .iter()
            .find(|(_, percent)| **percent != 100)
            .map(|(name, _)| name.clone());
        return ScaleDecision::MultipleOutputs { scaled };
    }
    let Some(output) = single else {
        return ScaleDecision::NoScale;
    };
    let Some(&percent) = scales.get(&output.name) else {
        return ScaleDecision::NoScale;
    };
    match plan_output_scale(scales, &output.name, output.physical.0, output.physical.1) {
        Some(plan) => ScaleDecision::Applied {
            name: output.name.clone(),
            percent,
            plan,
        },
        None => ScaleDecision::NoScale,
    }
}

/// Logs a refusal once when it starts. A refusal that persists across turns stays silent, and a
/// later layout that clears it resets the record so the next refusal is reported again.
fn report_refusal(decision: &ScaleDecision) {
    let reason = match decision {
        ScaleDecision::MultipleOutputs { scaled: Some(name) } => Some(format!(
            "flamewm: saved scale for {name} is not applied: more than one output is active \
             and the RandR framebuffer scale covers a single output"
        )),
        _ => None,
    };
    REFUSED.with(|last| {
        let mut last = last.borrow_mut();
        if *last == reason {
            return;
        }
        if let Some(line) = &reason {
            eprintln!("{line}");
        }
        *last = reason;
    });
}

/// Realises `scales` on `root`: the root grows, the rest transform is sent, then the root settles
/// on its final size. The magnifier view is re-sent against the settled root in the same turn.
fn realise(
    conn: &RustConnection,
    root: Window,
    scales: &BTreeMap<String, u16>,
) -> Result<(), ReplyError> {
    let crtcs = crate::blue_light::crtcs_for_root(conn, root)?;
    let single = match crtcs.as_slice() {
        [(crtc, _)] => single_output(conn, *crtc)?,
        _ => None,
    };
    let decision = scan_decision(crtcs.len(), single.as_ref(), scales);
    report_refusal(&decision);
    let previous = APPLIED.with(|slot| slot.borrow().clone());
    let current = root_size(conn, root)?;
    // The physical root to return to: the one captured when the scale began, unless the scanned
    // output itself changed (a hotplug), in which case the new output's mode is the physical root.
    let root_before = match (&previous, &single) {
        (Some(applied), Some(output)) if applied.output == output.name => applied.root_before,
        (Some(applied), None) => applied.root_before,
        (_, Some(output)) => output.physical,
        (None, None) => current,
    };
    let next = match decision {
        ScaleDecision::Applied {
            name,
            percent,
            plan,
        } => Some(Applied {
            output: name,
            percent,
            plan,
            root_before,
        }),
        ScaleDecision::NoScale | ScaleDecision::MultipleOutputs { .. } => None,
    };
    let target = next.as_ref().map_or(root_before, |applied| {
        (applied.plan.logical_width, applied.plan.logical_height)
    });
    let (grow, settle) = root_extents(current, target);
    let millimetres = screen_millimetres(conn, root);
    if grow != current {
        set_screen_size(conn, root, grow, millimetres)?;
    }
    APPLIED.with(|slot| *slot.borrow_mut() = next);
    crate::zoom_transform::send_rest(conn, root)?;
    if settle != grow {
        set_screen_size(conn, root, settle, millimetres)?;
    }
    conn.flush()?;
    Ok(())
}

/// The output scanned by `crtc` with its physical mode size. `None` when the CRTC drives no output.
fn single_output(conn: &RustConnection, crtc: u32) -> Result<Option<SingleOutput>, ReplyError> {
    let info = conn.randr_get_crtc_info(crtc, CURRENT_TIME)?.reply()?;
    let Some(&output) = info.outputs.first() else {
        return Ok(None);
    };
    let name = conn
        .randr_get_output_info(output, CURRENT_TIME)?
        .reply()?
        .name;
    Ok(Some(SingleOutput {
        name: String::from_utf8_lossy(&name).into_owned(),
        physical: (info.width, info.height),
    }))
}

fn root_size(conn: &RustConnection, root: Window) -> Result<(u16, u16), ReplyError> {
    let geometry = conn.get_geometry(root)?.reply()?;
    Ok((geometry.width, geometry.height))
}

/// The screen's physical size, kept for every `SetScreenSize`: the server rejects zero.
fn screen_millimetres(conn: &RustConnection, root: Window) -> (u32, u32) {
    conn.setup()
        .roots
        .iter()
        .find(|screen| screen.root == root)
        .map_or((1, 1), |screen| {
            (
                u32::from(screen.width_in_millimeters).max(1),
                u32::from(screen.height_in_millimeters).max(1),
            )
        })
}

fn set_screen_size(
    conn: &RustConnection,
    root: Window,
    size: (u16, u16),
    millimetres: (u32, u32),
) -> Result<(), ReplyError> {
    conn.randr_set_screen_size(root, size.0, size.1, millimetres.0, millimetres.1)?
        .check()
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

    #[test]
    fn scales_come_from_scale_keys_only() {
        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("scale.eDP-1".to_owned(), SettingValue::Integer(150));
        snapshot
            .values
            .insert("scale.HDMI-1".to_owned(), SettingValue::Integer(-5));
        snapshot
            .values
            .insert("textScalePercent".to_owned(), SettingValue::Integer(150));
        assert_eq!(
            scales_from_snapshot(&snapshot),
            BTreeMap::from([("eDP-1".to_owned(), 150_u16)])
        );
    }

    #[test]
    fn root_grows_before_a_shrinking_transform_and_settles_last() {
        // 150% -> 100% on 1920x1080: the transform is sent on the old root, then the root shrinks.
        assert_eq!(
            root_extents((1280, 720), (1920, 1080)),
            ((1920, 1080), (1920, 1080))
        );
        // 100% -> 150%: the root shrinks to the logical size only after the transform is sent.
        assert_eq!(
            root_extents((1920, 1080), (1280, 720)),
            ((1920, 1080), (1280, 720))
        );
    }

    #[test]
    fn output_scale_composes_under_the_magnifier_keeping_the_translation() {
        let inverse = plan_scale(150, 1920, 1080).unwrap().transform[0][0];
        let magnified = [FIXED_ONE, 0, 6_553_600, 0, FIXED_ONE, 0, 0, 0, FIXED_ONE];
        let composed = with_output_scale(magnified, inverse);
        assert_eq!(
            composed,
            [inverse, 0, 6_553_600, 0, inverse, 0, 0, 0, FIXED_ONE]
        );
    }

    fn one_output(name: &str) -> SingleOutput {
        SingleOutput {
            name: name.to_owned(),
            physical: (1920, 1080),
        }
    }

    #[test]
    fn scan_decision_follows_the_crtc_layout() {
        let saved = BTreeMap::from([("HDMI-1".to_owned(), 125_u16)]);
        let unity = BTreeMap::from([("HDMI-1".to_owned(), 100_u16)]);
        let none = BTreeMap::new();
        let hdmi = one_output("HDMI-1");

        assert_eq!(scan_decision(0, None, &saved), ScaleDecision::NoScale);
        assert_eq!(
            scan_decision(1, Some(&hdmi), &saved),
            ScaleDecision::Applied {
                name: "HDMI-1".to_owned(),
                percent: 125,
                plan: plan_scale(125, 1920, 1080).unwrap(),
            }
        );
        assert_eq!(
            scan_decision(1, Some(&hdmi), &unity),
            ScaleDecision::NoScale
        );
        assert_eq!(scan_decision(1, Some(&hdmi), &none), ScaleDecision::NoScale);
        assert_eq!(scan_decision(1, None, &saved), ScaleDecision::NoScale);
        assert_eq!(
            scan_decision(2, None, &saved),
            ScaleDecision::MultipleOutputs {
                scaled: Some("HDMI-1".to_owned())
            }
        );
        assert_eq!(
            scan_decision(2, None, &none),
            ScaleDecision::MultipleOutputs { scaled: None }
        );
    }

    #[test]
    fn refusal_names_the_first_non_unity_output() {
        let scales = BTreeMap::from([("DP-1".to_owned(), 100_u16), ("HDMI-1".to_owned(), 150_u16)]);
        assert_eq!(
            scan_decision(2, None, &scales),
            ScaleDecision::MultipleOutputs {
                scaled: Some("HDMI-1".to_owned())
            }
        );
    }

    #[test]
    fn refusal_record_clears_when_the_layout_recovers() {
        let refused = ScaleDecision::MultipleOutputs {
            scaled: Some("HDMI-1".to_owned()),
        };
        report_refusal(&refused);
        assert!(REFUSED.with(|last| last.borrow().is_some()));
        report_refusal(&refused);
        assert!(REFUSED.with(|last| last.borrow().is_some()));
        report_refusal(&ScaleDecision::NoScale);
        assert!(REFUSED.with(|last| last.borrow().is_none()));
    }
}
