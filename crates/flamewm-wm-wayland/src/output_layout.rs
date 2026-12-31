//! Pure output policy for the Wayland backend: mode selection, fractional scale math, row layout
//! of several outputs, and pointer crossing between them. No smithay or DRM types live here, so
//! every rule is unit-tested without hardware.
//!
//! The mode policy, row placement, and pointer crossing are all called from the live paths: mode
//! selection from DRM connector setup, `origin_after` from output creation, and
//! `clamp_point_to_layout`/`output_at` from input and hit testing.

use crate::model::{Mode, Rect, WindowId};
use std::collections::{BTreeMap, HashMap};

mod arrangement;
#[cfg(feature = "drm")]
pub(crate) use arrangement::{reflow_arrangement, saved_arrangement};
pub(crate) use arrangement::{remap_pointer, repair_arrangement, valid_arrangement};

/// Smallest accepted per-output scale, in percent.
pub(crate) const SCALE_MIN_PERCENT: u16 = 100;
/// Largest accepted per-output scale, in percent.
pub(crate) const SCALE_MAX_PERCENT: u16 = 200;
/// Scales move in steps of this many percent, matching the settings validation.
pub(crate) const SCALE_STEP_PERCENT: u16 = 5;

/// One connector mode as the policy sees it. `refresh_mhz` is millihertz, like `Mode::refresh`.
/// Only the DRM connector setup builds these; the nested backend never scans out a mode.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModeCandidate {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    pub preferred: bool,
}

/// Picks the connector mode to scan out at: the preferred resolution (the EDID preferred mode, or
/// the largest resolution when none is flagged), at its highest refresh rate. Ties keep the
/// preferred-flagged mode, then the earlier entry. Returns `None` only for an empty list.
// Only the DRM backend picks a scanout mode; the tests keep the policy pinned for it.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn select_mode(modes: &[ModeCandidate]) -> Option<usize> {
    let resolution = modes
        .iter()
        .find(|mode| mode.preferred)
        .or_else(|| {
            modes.iter().max_by_key(|mode| {
                (
                    i64::from(mode.width) * i64::from(mode.height),
                    mode.refresh_mhz,
                )
            })
        })
        .map(|mode| (mode.width, mode.height))?;
    modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| (mode.width, mode.height) == resolution)
        .max_by(|(ai, a), (bi, b)| {
            a.refresh_mhz
                .cmp(&b.refresh_mhz)
                .then(a.preferred.cmp(&b.preferred))
                .then(bi.cmp(ai))
        })
        .map(|(index, _)| index)
}

/// Whether `percent` is an accepted scale: 100..=200 in 5% steps.
pub(crate) fn is_valid_scale_percent(percent: u16) -> bool {
    (SCALE_MIN_PERCENT..=SCALE_MAX_PERCENT).contains(&percent)
        && (percent - SCALE_MIN_PERCENT).is_multiple_of(SCALE_STEP_PERCENT)
}

/// The configured scale for `output`, or 100 when it has none or the stored value is invalid.
pub(crate) fn scale_percent_for(scales: &BTreeMap<String, u16>, output: &str) -> u16 {
    match scales.get(output) {
        Some(&percent) if is_valid_scale_percent(percent) => percent,
        _ => SCALE_MIN_PERCENT,
    }
}

/// DRM connector names survive interleaved unplug and replug. Scale slots do not.
pub(crate) fn connector_output_key(name: &str) -> String {
    format!("wayland-{name}")
}

/// A new connector starts at the default scale until it has its own saved setting.
pub(crate) fn output_scale_percent(scales: &BTreeMap<String, u16>, connector: &str) -> u16 {
    scale_percent_for(scales, &connector_output_key(connector))
}

/// Historical primary scale slot, retained for live output bookkeeping.
pub(crate) const PRIMARY_SCALE_SLOT: usize = 0;

/// Allocate the lowest unused historical slot above the primary.
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // only the drm backend builds outputs per slot
pub(crate) fn secondary_scale_slot(live_slots: &[usize]) -> usize {
    // Of the `len + 1` candidates at most `len` are taken, so one is always free.
    (PRIMARY_SCALE_SLOT + 1..=live_slots.len() + 1)
        .find(|slot| !live_slots.contains(slot))
        .unwrap_or(live_slots.len() + 1)
}

/// Logical size of a physical mode at `percent` scale, rounded to the nearest pixel, never below 1.
pub(crate) fn logical_size(physical: (i32, i32), percent: u16) -> (i32, i32) {
    let percent = i64::from(percent.max(1));
    let scale = |value: i32| {
        let value = i64::from(value.max(0));
        ((value * 100 + percent / 2) / percent).max(1) as i32
    };
    (scale(physical.0), scale(physical.1))
}

/// Logical size of a physical mode at the exact fractional `scale` the output advertises
/// (`Scale::Fractional`), rounded to the nearest pixel, never below 1. Deriving it from the exact
/// scale, not from a percent rounded to an integer, keeps the hit rects on the same grid as the
/// drawn cursor. A non-finite or non-positive scale falls back to 1.0.
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) fn logical_size_at_scale(physical: (i32, i32), scale: f64) -> (i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let axis = |value: i32| (f64::from(value.max(0)) / scale).round().max(1.0) as i32;
    (axis(physical.0), axis(physical.1))
}

/// Physical size of a logical size at `percent` scale, the inverse of [`logical_size`]: rounded to
/// the nearest pixel like it, so `physical_size(logical_size(p))` returns `p` for every size the
/// fractional scale can express exactly once rounded.
#[cfg(test)]
pub(crate) fn physical_size(logical: (i32, i32), percent: u16) -> (i32, i32) {
    let percent = i64::from(percent.max(1));
    let scale = |value: i32| {
        let value = i64::from(value.max(0));
        ((value * percent + 50) / 100) as i32
    };
    (scale(logical.0), scale(logical.1))
}

/// Origin of an output added after `placed` (logical sizes, in row order): the end of the row.
/// With nothing placed this is the origin `(0, 0)`.
pub(crate) fn origin_after(placed: &[(i32, i32)]) -> (i32, i32) {
    // The row starts at x = 0 and each output advances it by its width, so the next origin is the
    // sum of the placed widths; building the whole row of `Rect`s for its last element was waste.
    (placed.iter().map(|&(width, _)| width).sum(), 0)
}

/// Outputs the pointer is clamped to: the placed row when the backend drives several outputs, else
/// the primary output alone (single-output and nested sessions keep their old bounds).
pub(crate) fn pointer_layout<'a>(stored: &'a [Rect], primary: &'a [Rect]) -> &'a [Rect] {
    if stored.is_empty() { primary } else { stored }
}

/// Which output each surface sits on, keyed by the surface's protocol id. A surface with no entry
/// belongs to the primary output, so scale and placement keep the single-output path.
#[derive(Debug)]
pub(crate) struct SurfaceOutputs<K> {
    map: HashMap<K, String>,
}

impl<K> Default for SurfaceOutputs<K> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
        }
    }
}

impl<K: Eq + std::hash::Hash> SurfaceOutputs<K> {
    pub(crate) fn assign(&mut self, key: K, output: String) {
        self.map.insert(key, output);
    }

    pub(crate) fn remove(&mut self, key: &K) {
        self.map.remove(key);
    }

    pub(crate) fn output_of(&self, key: &K) -> Option<&str> {
        self.map.get(key).map(String::as_str)
    }

    /// True when no surface has an output entry; lets per-frame sweeps skip their work.
    pub(crate) fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Drops entries on outputs not in `live`, so those surfaces fall back to the primary output.
    pub(crate) fn retain_outputs(&mut self, live: &[String]) {
        self.map.retain(|_, output| live.contains(output));
    }

    /// Moves every entry tagged `from` onto `to` and returns the moved keys, so a renamed output keeps
    /// the surfaces that sat on it. The caller moves each returned surface's output enter and leave.
    pub(crate) fn retag(&mut self, from: &str, to: &str) -> Vec<K>
    where
        K: Clone,
    {
        let mut moved = Vec::new();
        for (key, output) in &mut self.map {
            if output.as_str() == from {
                to.clone_into(output);
                moved.push(key.clone());
            }
        }
        moved
    }

    /// Drops entries whose key no longer denotes a live surface. Role-destroy callbacks cover the
    /// normal unmap path, but a client that disconnects before its surface is mapped has no callback
    /// to remove the entry; without this sweep the map keeps that id forever.
    pub(crate) fn retain_keys(&mut self, live: impl Fn(&K) -> bool) {
        self.map.retain(|key, _| live(key));
    }
}

/// Name of the output holding most of `rect`, or `primary` when it overlaps none. `names[i]` names
/// `outputs[i]`; an empty row (single or nested output) is always `primary`.
pub(crate) fn output_name_for_rect<'a>(
    outputs: &[Rect],
    names: &'a [String],
    rect: Rect,
    primary: &'a str,
) -> &'a str {
    output_for_rect(outputs, rect)
        .and_then(|index| names.get(index))
        .map_or(primary, String::as_str)
}

/// Scale of the output a surface sits on. Unmapped surfaces, and outputs with no entry in
/// `scales`, take `primary_scale`, the scale the compositor's own output reports.
pub(crate) fn scale_for_output(
    scales: &[(String, f64)],
    output: Option<&str>,
    primary_scale: f64,
) -> f64 {
    output
        .and_then(|name| {
            scales
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, scale)| *scale)
        })
        .unwrap_or(primary_scale)
}

/// Smallest rectangle covering every output, or `None` for an empty layout. Saturating, so a
/// hostile mode size cannot wrap the edges.
pub(crate) fn layout_bounds(outputs: &[Rect]) -> Option<Rect> {
    let mut rects = outputs.iter();
    let first = rects.next()?;
    let (mut left, mut top) = (first.x, first.y);
    let mut right = first.x.saturating_add(first.w);
    let mut bottom = first.y.saturating_add(first.h);
    for rect in rects {
        left = left.min(rect.x);
        top = top.min(rect.y);
        right = right.max(rect.x.saturating_add(rect.w));
        bottom = bottom.max(rect.y.saturating_add(rect.h));
    }
    Some(Rect::new(
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
    ))
}

/// Index of the output whose area contains `(x, y)`, using the half-open rule of `Rect::contains`.
pub(crate) fn output_at(outputs: &[Rect], x: f64, y: f64) -> Option<usize> {
    outputs.iter().position(|rect| rect.contains(x, y))
}

/// `(x, y)` relative to the origin of the output that contains it. A point on no output is returned
/// unchanged, so a single-output session keeps its pointer as it is.
pub(crate) fn relative_to_output(outputs: &[Rect], x: f64, y: f64) -> (f64, f64) {
    output_at(outputs, x, y).map_or((x, y), |index| {
        (
            x - f64::from(outputs[index].x),
            y - f64::from(outputs[index].y),
        )
    })
}

/// Whether a pointer hit lookup may run at `(x, y)`. With a placed row the point must lie on one of
/// its outputs. An empty row (single or nested output) imposes no gate, so that lookup is unchanged.
pub(crate) fn hit_on_layout(stored: &[Rect], x: f64, y: f64) -> bool {
    stored.is_empty() || output_at(stored, x, y).is_some()
}

/// Output holding most of `rect`, the owner a window belongs to. `None` when it overlaps none.
pub(crate) fn output_for_rect(outputs: &[Rect], rect: Rect) -> Option<usize> {
    outputs
        .iter()
        .enumerate()
        .map(|(index, output)| (index, output.overlap_area(rect)))
        .filter(|(_, area)| *area > 0)
        .max_by(|(ai, a), (bi, b)| a.cmp(b).then(bi.cmp(ai)))
        .map(|(index, _)| index)
}

/// Whether a floating window is still reachable on the layout: it overlaps an output, and keeps at
/// least a quarter of each axis inside the layout's bounding box. That is the drag rule
/// (`keep_visible`), so a window the user can still grab by its titlebar is left alone, while a
/// sliver left by an unplug or a mode change is rescued. Rounding matches `keep_visible`'s
/// `ceil(len / 4)`, written as `4 * visible >= len`.
pub(crate) fn is_reachable(outputs: &[Rect], rect: Rect) -> bool {
    if output_for_rect(outputs, rect).is_none() {
        return false;
    }
    let (Some(left), Some(top), Some(right), Some(bottom)) = (
        outputs.iter().map(|o| i64::from(o.x)).min(),
        outputs.iter().map(|o| i64::from(o.y)).min(),
        outputs
            .iter()
            .map(|o| i64::from(o.x) + i64::from(o.w))
            .max(),
        outputs
            .iter()
            .map(|o| i64::from(o.y) + i64::from(o.h))
            .max(),
    ) else {
        return false;
    };
    let visible = |start: i64, len: i64, lo: i64, hi: i64| (start + len).min(hi) - start.max(lo);
    let (w, h) = (i64::from(rect.w), i64::from(rect.h));
    let visible_w = visible(i64::from(rect.x), w, left, right);
    let visible_h = visible(i64::from(rect.y), h, top, bottom);
    4 * visible_w >= w && 4 * visible_h >= h
}

/// Layer namespace of the on-screen keyboard (`flamewm-osk`). It is the client-side name in
/// `crates/flamewm-osk/src/app.rs`; the two must stay equal.
pub(crate) const OSK_LAYER_NAMESPACE: &str = "flamewm-osk";

/// Whether a layer surface that requests no output lands on the focused window's output rather than
/// the pointer's. Only the on-screen keyboard does: it types into the focused window, so it appears
/// there. Every other layer keeps the pointer rule.
pub(crate) fn follows_focus(namespace: &str) -> bool {
    namespace == OSK_LAYER_NAMESPACE
}

/// Output a new layer surface maps on: the one it requested when that output is live, else the output
/// under the pointer. `live` lists every driven output, primary included.
pub(crate) fn choose_layer_output<'a>(
    requested: Option<&'a str>,
    live: &[String],
    pointer: &'a str,
) -> &'a str {
    requested
        .filter(|name| live.iter().any(|output| output.as_str() == *name))
        .unwrap_or(pointer)
}

/// Entries homed on `output`, in order. These are the surfaces that leave a removed output.
pub(crate) fn homed_on<T: Clone>(homes: &[(T, String)], output: &str) -> Vec<T> {
    homes
        .iter()
        .filter(|(_, home)| home == output)
        .map(|(surface, _)| surface.clone())
        .collect()
}

/// Popups to dismiss when `removed` goes away. Each entry is `(popup, popup output, root output)`;
/// a popup is dismissed when it or the surface it hangs off is still tagged with the removed output.
pub(crate) fn popups_to_dismiss<K>(popups: Vec<(K, String, String)>, removed: &str) -> Vec<K> {
    popups
        .into_iter()
        .filter(|(_, popup_output, root_output)| popup_output == removed || root_output == removed)
        .map(|(popup, _, _)| popup)
        .collect()
}

/// Whether a surface moving from `previous` to `next` changes output, so `wl_surface.leave` is due.
#[cfg(test)]
pub(crate) fn changes_output(previous: &str, next: &str) -> bool {
    previous != next
}

/// Pointer position on the layout. A point on any output stays put. A point in a gap or past an
/// outer edge moves to the nearest pixel of the nearest output, so the pointer never disappears.
/// An empty layout leaves the point unchanged.
pub(crate) fn clamp_point_to_layout(x: f64, y: f64, outputs: &[Rect]) -> (f64, f64) {
    // One pass: a point on an output stays put, and everything else keeps the nearest pixel seen
    // so far, so the containment test and the nearest search no longer walk the row twice.
    let mut nearest: Option<((f64, f64), f64)> = None;
    for rect in outputs {
        if rect.contains(x, y) {
            return (x, y);
        }
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let min_x = f64::from(rect.x);
        let min_y = f64::from(rect.y);
        let max_x = f64::from(rect.x.saturating_add(rect.w).saturating_sub(1));
        let max_y = f64::from(rect.y.saturating_add(rect.h).saturating_sub(1));
        let cx = x.clamp(min_x, max_x);
        let cy = y.clamp(min_y, max_y);
        let distance = (cx - x).powi(2) + (cy - y).powi(2);
        if nearest.is_none_or(|(_, best)| distance < best) {
            nearest = Some(((cx, cy), distance));
        }
    }
    nearest.map_or((x, y), |(point, _)| point)
}

/// Lifts an output-local layer zone (`non_exclusive_zone` of that output's map) to layout
/// coordinates on `output`, clipped to the output.
pub(crate) fn zone_in_layout(output: Rect, zone: Rect) -> Rect {
    // i64 throughout: a layer client can send a zone near i32::MAX, which must not wrap in release
    // builds. Every edge is clamped into the output, so the narrowing casts below are exact.
    let (ox, oy) = (i64::from(output.x), i64::from(output.y));
    let out_right = ox + i64::from(output.w);
    let out_bottom = oy + i64::from(output.h);
    let left = (ox + i64::from(zone.x)).max(ox).min(out_right);
    let top = (oy + i64::from(zone.y)).max(oy).min(out_bottom);
    let right = (ox + i64::from(zone.x) + i64::from(zone.w))
        .min(out_right)
        .max(left);
    let bottom = (oy + i64::from(zone.y) + i64::from(zone.h))
        .min(out_bottom)
        .max(top);
    Rect::new(
        left as i32,
        top as i32,
        (right - left) as i32,
        (bottom - top) as i32,
    )
}

/// Primary-output layer zone: [`zone_in_layout`]'s clamp, with the full `output` as the fallback
/// when the zone is degenerate (empty, negative or entirely outside the output).
pub(crate) fn primary_zone_in_layout(output: Rect, zone: Rect) -> Rect {
    let clipped = zone_in_layout(output, zone);
    if clipped.w <= 0 || clipped.h <= 0 {
        output
    } else {
        clipped
    }
}

/// Unmanaged struts that reserve space on output `name`. A strut belongs to the output its X11
/// window sits on, the primary when it overlaps none (the rule windows use). Precedent: `KWin`
/// computes a client area per screen by intersecting each strut with the screen it touches.
pub(crate) fn struts_on_output(
    outputs: &[Rect],
    names: &[String],
    primary: &str,
    owned: &[(Rect, [i32; 4])],
    name: &str,
) -> Vec<[i32; 4]> {
    owned
        .iter()
        .filter(|(geometry, _)| output_name_for_rect(outputs, names, *geometry, primary) == name)
        .map(|(_, strut)| *strut)
        .collect()
}

/// Converts an EWMH strut `[left, right, top, bottom]`, measured from the edges of the whole layout
/// (the X root), into the edges of `output`, the output that owns it. A bar on a second output that
/// does not reach the layout's bottom publishes `root_bottom - bar_top`; the work area of that output
/// must lose only the bar itself, so the layout-to-output distance of each edge is subtracted. Values
/// that fall inside the output's own edge clamp to zero. Identity when `output` shares the layout edge.
pub(crate) fn strut_to_output_edges(strut: [i32; 4], layout: Rect, output: Rect) -> [i32; 4] {
    let layout_right = i64::from(layout.x) + i64::from(layout.w);
    let layout_bottom = i64::from(layout.y) + i64::from(layout.h);
    let output_right = i64::from(output.x) + i64::from(output.w);
    let output_bottom = i64::from(output.y) + i64::from(output.h);
    let [left, right, top, bottom] = strut.map(i64::from);
    let to_output = |value: i64, gap: i64| (value - gap).clamp(0, i64::from(i32::MAX)) as i32;
    [
        to_output(left, i64::from(output.x) - i64::from(layout.x)),
        to_output(right, layout_right - output_right),
        to_output(top, i64::from(output.y) - i64::from(layout.y)),
        to_output(bottom, layout_bottom - output_bottom),
    ]
}

#[cfg(test)]
mod mixed_scale_pointer_tests {
    use super::*;

    /// eDP-1 1920x1080 at 125% (logical 1536x864) beside HDMI-1 1360x768 at 100%, its top at `hdmi_y`.
    fn row(hdmi_y: i32) -> [Rect; 2] {
        [
            Rect::new(0, 0, 1536, 864),
            Rect::new(1536, hdmi_y, 1360, 768),
        ]
    }

    #[test]
    fn seam_belongs_to_the_second_output_and_the_last_column_to_the_first() {
        let outputs = row(0);
        assert_eq!(output_at(&outputs, 1535.99, 500.0), Some(0));
        assert_eq!(output_at(&outputs, 1536.0, 500.0), Some(1));
        assert_eq!(relative_to_output(&outputs, 1536.0, 500.0), (0.0, 500.0));
        // Far corner of HDMI is its last pixel; one step past either edge is on no output.
        assert_eq!(output_at(&outputs, 2895.0, 767.0), Some(1));
        assert_eq!(output_at(&outputs, 2896.0, 767.0), None);
        assert_eq!(output_at(&outputs, 2895.0, 768.0), None);
    }

    #[test]
    fn a_pointer_in_the_gap_below_the_shorter_panel_snaps_to_the_nearest_pixel() {
        // HDMI starts at y 96, so (1600, 50) is on no output: the nearest pixel is HDMI's top edge.
        let outputs = row(96);
        assert_eq!(output_at(&outputs, 1600.0, 50.0), None);
        assert_eq!(
            clamp_point_to_layout(1600.0, 50.0, &outputs),
            (1600.0, 96.0)
        );
        // Below eDP (bottom 864, HDMI still spans to 864): the clamp lands on the last visible row.
        assert_eq!(
            clamp_point_to_layout(100.0, 900.0, &outputs),
            (100.0, 863.0)
        );
        assert_eq!(
            clamp_point_to_layout(2000.0, 900.0, &outputs),
            (2000.0, 863.0)
        );
        // Straight below the seam: HDMI's bottom row (distance 37) beats eDP's corner (distance sqrt(1370)).
        assert_eq!(
            clamp_point_to_layout(1536.0, 900.0, &outputs),
            (1536.0, 863.0)
        );
    }

    #[test]
    fn a_point_inside_the_layout_is_never_moved() {
        let outputs = row(96);
        for (x, y) in [(0.0, 0.0), (1535.5, 863.9), (1536.0, 96.0), (2895.9, 863.9)] {
            assert_eq!(clamp_point_to_layout(x, y, &outputs), (x, y));
        }
    }
}

#[cfg(test)]
mod strut_owner_tests {
    use super::*;
    use crate::state::reserve_struts;

    fn two_outputs() -> ([Rect; 2], [String; 2]) {
        (
            [Rect::new(0, 0, 1280, 800), Rect::new(1280, 0, 1920, 1080)],
            ["DP-1".to_owned(), "DP-2".to_owned()],
        )
    }

    /// Side-by-side outputs with different heights and scales: the taller `HDMI-1` sits at
    /// `x = 1536` (logical), the scaled 1536x864 panel `eDP-1` at the origin. Both have a bottom taskbar.
    fn mixed_outputs() -> ([Rect; 2], [String; 2]) {
        (
            [Rect::new(0, 0, 1536, 864), Rect::new(1536, 0, 1920, 1080)],
            ["eDP-1".to_owned(), "HDMI-1".to_owned()],
        )
    }

    #[test]
    fn bottom_bar_on_a_shorter_output_reserves_only_its_own_height() {
        // Root bottom is 1080 (HDMI). A 44 px bar on eDP-1 (bottom 864) publishes 1080 - 820 = 260.
        let layout = Rect::new(0, 0, 3456, 1080);
        let edp = Rect::new(0, 0, 1536, 864);
        assert_eq!(
            strut_to_output_edges([0, 0, 0, 260], layout, edp),
            [0, 0, 0, 44]
        );
        // A bar flush with HDMI's own bottom publishes 44 and keeps it.
        let hdmi = Rect::new(1536, 0, 1920, 1080);
        assert_eq!(
            strut_to_output_edges([0, 0, 0, 44], layout, hdmi),
            [0, 0, 0, 44]
        );
    }

    #[test]
    fn bottom_bar_on_a_taller_secondary_is_measured_from_its_own_edge() {
        // HDMI-1 is 1440 tall and the root bottom follows it: a 44 px bar at y 1396 publishes 44.
        // eDP-1 (bottom 864) publishes 1440 - 820 = 620 for its own 44 px bar.
        let layout = Rect::new(0, 0, 3456, 1440);
        let edp = Rect::new(0, 0, 1536, 864);
        assert_eq!(
            strut_to_output_edges([0, 0, 0, 620], layout, edp),
            [0, 0, 0, 44]
        );
        let hdmi = Rect::new(1536, 0, 1920, 1440);
        assert_eq!(
            strut_to_output_edges([0, 0, 0, 44], layout, hdmi),
            [0, 0, 0, 44]
        );
    }

    #[test]
    fn top_and_side_struts_convert_from_their_own_output_offsets() {
        let layout = Rect::new(-1920, 0, 5376, 1440);
        // A left bar on the output at x = 0 publishes its right edge measured from the root left (1920 + 44).
        let output = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            strut_to_output_edges([1964, 0, 0, 0], layout, output),
            [44, 0, 0, 0]
        );
        // A top bar on the output at y = 0 keeps its thickness: the root top is that output's top.
        assert_eq!(
            strut_to_output_edges([0, 0, 44, 0], layout, output),
            [0, 0, 44, 0]
        );
    }

    #[test]
    fn struts_with_identity_layout_are_unchanged() {
        let output = Rect::new(0, 0, 1280, 800);
        assert_eq!(
            strut_to_output_edges([0, 0, 0, 40], output, output),
            [0, 0, 0, 40]
        );
    }

    #[test]
    fn mixed_scale_outputs_each_reserve_their_own_bar_once() {
        let (outputs, names) = mixed_outputs();
        let layout = layout_bounds(&outputs).expect("layout");
        assert_eq!(layout, Rect::new(0, 0, 3456, 1080));
        // eDP-1's bar: its window sits at y 820..864 and publishes the root distance 1080 - 820.
        // HDMI-1's bar: y 1036..1080, root distance 44.
        let owned = [
            (Rect::new(0, 820, 1536, 44), [0, 0, 0, 260]),
            (Rect::new(1536, 1036, 1920, 44), [0, 0, 0, 44]),
        ];
        for (index, name) in names.iter().enumerate() {
            let struts: Vec<[i32; 4]> = struts_on_output(&outputs, &names, "eDP-1", &owned, name)
                .into_iter()
                .map(|strut| strut_to_output_edges(strut, layout, outputs[index]))
                .collect();
            assert_eq!(struts, vec![[0, 0, 0, 44]], "{name}");
            let zone = Rect::new(0, 0, outputs[index].w, outputs[index].h);
            let work = zone_in_layout(outputs[index], reserve_struts(zone, struts.into_iter()));
            assert_eq!(
                work.y + work.h,
                outputs[index].y + outputs[index].h - 44,
                "{name}"
            );
        }
    }

    #[test]
    fn strut_belongs_to_the_output_its_window_sits_on() {
        let (outputs, names) = two_outputs();
        let owned = [
            (Rect::new(1300, 0, 200, 32), [0, 0, 32, 0]),
            (Rect::new(0, 760, 300, 40), [0, 0, 0, 40]),
        ];
        assert_eq!(
            struts_on_output(&outputs, &names, "DP-1", &owned, "DP-2"),
            vec![[0, 0, 32, 0]]
        );
        assert_eq!(
            struts_on_output(&outputs, &names, "DP-1", &owned, "DP-1"),
            vec![[0, 0, 0, 40]]
        );
    }

    #[test]
    fn strut_on_one_output_shrinks_only_that_work_area() {
        let (outputs, names) = two_outputs();
        let owned = [(Rect::new(1300, 0, 200, 40), [0, 0, 40, 0])];
        let work = |name: &str, index: usize| {
            let zone = Rect::new(0, 0, outputs[index].w, outputs[index].h);
            let struts = struts_on_output(&outputs, &names, "DP-1", &owned, name);
            zone_in_layout(outputs[index], reserve_struts(zone, struts.into_iter()))
        };
        assert_eq!(work("DP-1", 0), outputs[0]);
        assert_eq!(work("DP-2", 1), Rect::new(1280, 40, 1920, 1040));
    }

    #[test]
    fn unplaced_or_single_output_struts_fall_to_primary() {
        let (outputs, names) = two_outputs();
        let owned = [(Rect::new(5000, 5000, 10, 10), [0, 0, 0, 44])];
        assert_eq!(
            struts_on_output(&outputs, &names, "DP-1", &owned, "DP-1"),
            vec![[0, 0, 0, 44]]
        );
        assert_eq!(
            struts_on_output(&outputs, &names, "DP-1", &owned, "DP-2").len(),
            0
        );
        assert_eq!(
            struts_on_output(&[], &[], "DP-1", &owned, "DP-1"),
            vec![[0, 0, 0, 44]]
        );
    }
}

/// A window's placement before an unplug moved it: `home` is its rect on `output` (whose rect was
/// `removed`), `away` is the rect the move gave it, and `mode` is the mode it was in at the move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Displacement {
    pub home: Rect,
    pub away: Rect,
    pub output: String,
    pub removed: Rect,
    pub mode: Mode,
}

/// Windows that an unplug moved off an output, filed per window under the output they sat on. When
/// that output is back in the layout they return to `home`, whatever the rest of the layout is, so
/// a monitor replugged into another port or next to other monitors still gets its windows back. A
/// window whose rect is no longer the `away` rect was moved by the user since, so it stays put.
#[derive(Debug, Default)]
pub(crate) struct DisplacedWindows {
    by_window: BTreeMap<WindowId, Displacement>,
}

impl DisplacedWindows {
    /// Files `id` as displaced from `home` on `output` (whose rect was `removed`) to `away`. A window
    /// displaced again from the place the last move left it keeps its first home and output: that
    /// is the place it returns to. Any other record replaces the entry, since the user placed it.
    pub(crate) fn record(
        &mut self,
        output: &str,
        mode: Mode,
        id: WindowId,
        home: Rect,
        removed: Rect,
        away: Rect,
    ) {
        let chained = self
            .by_window
            .get(&id)
            .is_some_and(|entry| entry.away == home);
        if chained {
            if let Some(entry) = self.by_window.get_mut(&id) {
                entry.away = away;
                entry.mode = mode;
            }
        } else {
            self.by_window.insert(
                id,
                Displacement {
                    home,
                    away,
                    output: output.to_owned(),
                    removed,
                    mode,
                },
            );
        }
    }

    /// Removes and returns every window filed under an output that `live` names.
    pub(crate) fn take_returning(&mut self, live: &[String]) -> Vec<(WindowId, Displacement)> {
        let due: Vec<WindowId> = self
            .by_window
            .iter()
            .filter(|(_, entry)| live.contains(&entry.output))
            .map(|(id, _)| *id)
            .collect();
        due.into_iter()
            .filter_map(|id| self.by_window.remove(&id).map(|entry| (id, entry)))
            .collect()
    }

    /// Drops the entries of windows that `keep` no longer accepts, so a closed window leaves no record.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(WindowId) -> bool) {
        self.by_window.retain(|id, _| keep(*id));
    }
}

/// Where a window homed on a removed output lands on `work`: the same offset from the removed
/// output's origin, clamped so it stays inside `work`. A window larger than `work` keeps its size.
pub(crate) fn migrate_rect(rect: Rect, removed: Rect, work: Rect) -> Rect {
    let x = work.x.saturating_add(
        rect.x
            .saturating_sub(removed.x)
            .clamp(0, work.w.saturating_sub(rect.w).max(0)),
    );
    let y = work.y.saturating_add(
        rect.y
            .saturating_sub(removed.y)
            .clamp(0, work.h.saturating_sub(rect.h).max(0)),
    );
    Rect::new(x, y, rect.w, rect.h)
}

#[cfg(test)]
mod displacement_tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_displaced_window_returns_when_its_output_is_back_in_any_layout() {
        let mut memory = DisplacedWindows::default();
        let home = Rect::new(1536, 100, 800, 600);
        let away = Rect::new(0, 100, 800, 600);
        let removed = Rect::new(1536, 0, 1920, 1080);
        memory.record("HDMI-1", Mode::Normal, 7, home, removed, away);
        // A layout without HDMI-1 leaves the window filed.
        assert_eq!(memory.take_returning(&names(&["eDP-1"])).len(), 0);
        // The output back in a larger layout, in any connector order, returns it.
        assert_eq!(
            memory.take_returning(&names(&["DP-1", "HDMI-1", "eDP-1"])),
            vec![(
                7,
                Displacement {
                    home,
                    away,
                    output: "HDMI-1".to_owned(),
                    removed,
                    mode: Mode::Normal,
                }
            )]
        );
        assert!(
            memory.take_returning(&names(&["HDMI-1"])).is_empty(),
            "an entry is taken once"
        );
    }

    #[test]
    fn a_window_displaced_twice_keeps_its_first_home_and_output() {
        let mut memory = DisplacedWindows::default();
        let home = Rect::new(1536, 100, 800, 600);
        let middle = Rect::new(0, 100, 800, 600);
        let last = Rect::new(200, 0, 800, 600);
        let removed = Rect::new(1536, 0, 1920, 1080);
        let laptop = Rect::new(0, 0, 1536, 864);
        memory.record("HDMI-1", Mode::Normal, 9, home, removed, middle);
        // The second unplug takes the window off the laptop, where the first move left it.
        memory.record("eDP-1", Mode::Normal, 9, middle, laptop, last);
        assert_eq!(
            memory.take_returning(&names(&["HDMI-1"])),
            vec![(
                9,
                Displacement {
                    home,
                    away: last,
                    output: "HDMI-1".to_owned(),
                    removed,
                    mode: Mode::Normal,
                }
            )]
        );
    }

    #[test]
    fn a_window_placed_elsewhere_since_is_refiled_under_its_new_output() {
        let mut memory = DisplacedWindows::default();
        let home = Rect::new(1536, 100, 800, 600);
        let away = Rect::new(0, 100, 800, 600);
        let removed = Rect::new(1536, 0, 1920, 1080);
        memory.record("HDMI-1", Mode::Normal, 4, home, removed, away);
        // Not where the first move left it, so this is a new placement, not a second displacement.
        let placed = Rect::new(300, 300, 800, 600);
        memory.record(
            "DP-1",
            Mode::Normal,
            4,
            placed,
            Rect::new(0, 0, 1280, 800),
            Rect::new(10, 10, 800, 600),
        );
        assert_eq!(memory.take_returning(&names(&["HDMI-1"])).len(), 0);
        assert_eq!(memory.take_returning(&names(&["DP-1"])).len(), 1);
    }

    #[test]
    fn retain_drops_the_entries_of_closed_windows() {
        let mut memory = DisplacedWindows::default();
        let rect = Rect::new(1536, 100, 800, 600);
        let away = Rect::new(0, 100, 800, 600);
        let removed = Rect::new(1536, 0, 1920, 1080);
        memory.record("HDMI-1", Mode::Normal, 1, rect, removed, away);
        memory.record("HDMI-1", Mode::Normal, 2, rect, removed, away);
        memory.retain(|id| id != 1);
        let left: Vec<WindowId> = memory
            .take_returning(&names(&["HDMI-1"]))
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(left, vec![2]);
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn zone_lifts_to_the_output_origin_and_stays_on_it() {
        let output = Rect::new(1000, 0, 1280, 800);
        // A 32 px top panel on the second output is output-local.
        assert_eq!(
            zone_in_layout(output, Rect::new(0, 32, 1280, 768)),
            Rect::new(1000, 32, 1280, 768)
        );
        // An overhanging zone is clipped to its output.
        assert_eq!(
            zone_in_layout(output, Rect::new(0, 0, 2000, 800)),
            Rect::new(1000, 0, 1280, 800)
        );
        assert_eq!(zone_in_layout(output, Rect::new(0, 0, 0, 0)).w, 0);
    }

    #[test]
    fn hostile_layer_zone_is_clamped_without_wrapping() {
        let output = Rect::new(0, 0, 1280, 800);
        // exclusive_zone = i32::MAX on every edge must not wrap in release arithmetic.
        let huge = Rect::new(i32::MAX, i32::MAX, i32::MAX, i32::MAX);
        assert_eq!(zone_in_layout(output, huge), Rect::new(1280, 800, 0, 0));
        // Negative extremes that wrap when added: the zone ends before the output starts.
        let wrapped = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        assert_eq!(zone_in_layout(output, wrapped).w, 0);
        assert_eq!(primary_zone_in_layout(output, wrapped), output);
    }

    #[test]
    fn primary_zone_falls_back_to_full_output_when_degenerate() {
        let output = Rect::new(0, 0, 1280, 800);
        // Wrapped negative y and height: the clamp drops the top and leaves nothing.
        assert_eq!(
            primary_zone_in_layout(output, Rect::new(0, -40, 1280, -800)),
            output
        );
        // Entirely outside the output (below it): empty after clipping, so fall back.
        assert_eq!(
            primary_zone_in_layout(output, Rect::new(0, 900, 1280, 100)),
            output
        );
        // A healthy top panel survives unchanged.
        assert_eq!(
            primary_zone_in_layout(output, Rect::new(0, 32, 1280, 768)),
            Rect::new(0, 32, 1280, 768)
        );
    }

    #[test]
    fn migration_keeps_the_relative_position_inside_the_remaining_work_area() {
        let removed = Rect::new(1000, 0, 1280, 800);
        let work = Rect::new(0, 0, 1280, 760);
        assert_eq!(
            migrate_rect(Rect::new(1100, 50, 400, 300), removed, work),
            Rect::new(100, 50, 400, 300)
        );
        assert_eq!(
            migrate_rect(Rect::new(2200, 700, 400, 300), removed, work),
            Rect::new(880, 460, 400, 300)
        );
        assert_eq!(
            migrate_rect(Rect::new(900, -20, 400, 300), removed, work),
            Rect::new(0, 0, 400, 300)
        );
        assert_eq!(
            migrate_rect(Rect::new(1100, 50, 2000, 900), removed, work).x,
            0
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_keeping_a_quarter_of_each_axis_on_the_layout_is_reachable() {
        let row = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        // Fully inside, and straddling the seam with a quarter-or-more on each axis.
        assert!(is_reachable(&row, Rect::new(100, 100, 400, 300)));
        assert!(is_reachable(&row, Rect::new(1700, 100, 400, 300)));
        // Exactly a quarter visible on the x axis: 100 of 400 px.
        assert!(is_reachable(&row, Rect::new(-300, 100, 400, 300)));
        assert!(is_reachable(&row, Rect::new(3740, 100, 400, 300)));
    }

    #[test]
    fn a_sliver_or_an_unplugged_window_is_not_reachable() {
        let row = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        // One pixel past the quarter: 99 px of 400 visible on x.
        assert!(!is_reachable(&row, Rect::new(-301, 100, 400, 300)));
        // A thin strip along the bottom edge: 20 of 300 px visible on y.
        assert!(!is_reachable(&row, Rect::new(100, 1060, 400, 300)));
        // Off every output.
        assert!(!is_reachable(&row, Rect::new(4000, 100, 400, 300)));
        // Empty layout: nothing is reachable.
        assert!(!is_reachable(&[], Rect::new(0, 0, 10, 10)));
    }

    #[test]
    fn a_window_in_the_notch_of_an_l_shaped_layout_is_not_reachable() {
        // Tall output on the left, short one on the right: the bottom-right corner is empty.
        let layout = [Rect::new(0, 0, 1000, 1000), Rect::new(1000, 0, 1000, 300)];
        assert!(!is_reachable(&layout, Rect::new(1500, 500, 300, 200)));
        assert!(is_reachable(&layout, Rect::new(1500, 100, 300, 200)));
    }

    #[test]
    fn only_the_on_screen_keyboard_follows_focus() {
        assert!(follows_focus("flamewm-osk"));
        assert!(!follows_focus(""));
        assert!(!follows_focus("flamewm-osk-extra"));
        assert!(!follows_focus("flamewm-dock"));
    }

    // Test-only row builder: production places outputs with `origin_after`'s running sum, so this
    // exists solely to turn logical sizes into concrete `Rect`s for layout assertions.
    fn arrange_row(logical_sizes: &[(i32, i32)]) -> Vec<Rect> {
        let mut x = 0;
        logical_sizes
            .iter()
            .map(|&(w, h)| {
                let rect = Rect::new(x, 0, w, h);
                x += w;
                rect
            })
            .collect()
    }

    #[test]
    fn connector_scales_do_not_follow_reused_slots() {
        let mut scales = BTreeMap::from([
            ("wayland-HDMI-A-1".to_owned(), 150),
            ("wayland-DP-1".to_owned(), 125),
            ("wayland-0".to_owned(), 200),
        ]);
        assert_eq!(output_scale_percent(&scales, "HDMI-A-1"), 150);
        assert_eq!(output_scale_percent(&scales, "DP-1"), 125);
        // A new connector never inherits a disconnected monitor's slot or primary scale.
        assert_eq!(output_scale_percent(&scales, "DP-2"), 100);
        assert_eq!(output_scale_percent(&scales, "HDMI-A-1"), 150);
        scales.insert("wayland-DP-1".to_owned(), 137);
        assert_eq!(output_scale_percent(&scales, "DP-1"), 100);
    }

    #[test]
    fn legacy_slots_still_have_unique_live_allocations() {
        assert_eq!(secondary_scale_slot(&[PRIMARY_SCALE_SLOT]), 1);
        assert_eq!(secondary_scale_slot(&[0, 1]), 2);
        assert_eq!(secondary_scale_slot(&[0, 2]), 1);
    }

    fn mode(width: i32, height: i32, refresh_mhz: i32, preferred: bool) -> ModeCandidate {
        ModeCandidate {
            width,
            height,
            refresh_mhz,
            preferred,
        }
    }

    #[test]
    fn highest_refresh_at_the_preferred_resolution_wins() {
        let modes = [
            mode(1920, 1080, 60_000, true),
            mode(2560, 1440, 144_000, false),
            mode(1920, 1080, 144_000, false),
            mode(1280, 720, 240_000, false),
        ];
        assert_eq!(select_mode(&modes), Some(2));
    }

    #[test]
    fn largest_resolution_is_the_fallback_without_a_preferred_flag() {
        let modes = [
            mode(1024, 768, 75_000, false),
            mode(1600, 900, 60_000, false),
            mode(1600, 900, 75_000, false),
        ];
        assert_eq!(select_mode(&modes), Some(2));
    }

    #[test]
    fn ties_keep_the_preferred_then_the_earlier_mode() {
        let preferred_second = [mode(800, 600, 60_000, false), mode(800, 600, 60_000, true)];
        assert_eq!(select_mode(&preferred_second), Some(1));
        let equal = [mode(800, 600, 60_000, false), mode(800, 600, 60_000, false)];
        assert_eq!(select_mode(&equal), Some(0));
    }

    #[test]
    fn single_output_stays_at_origin_and_later_outputs_follow_the_row() {
        assert_eq!(origin_after(&[]), (0, 0));
        assert_eq!(origin_after(&[(1920, 1080)]), (1920, 0));
        let rects = arrange_row(&[(1920, 1080), (2560, 1440), (1280, 1024)]);
        assert_eq!(
            origin_after(&[(1920, 1080), (2560, 1440)]),
            (rects[2].x, rects[2].y)
        );
    }

    #[test]
    fn empty_mode_list_selects_nothing() {
        assert_eq!(select_mode(&[]), None);
    }

    #[test]
    fn scale_must_be_100_to_200_in_5_percent_steps() {
        for valid in [100, 105, 125, 150, 175, 200] {
            assert!(is_valid_scale_percent(valid), "{valid}");
        }
        for invalid in [0, 99, 101, 102, 112, 201, 300] {
            assert!(!is_valid_scale_percent(invalid), "{invalid}");
        }
    }

    #[test]
    fn invalid_or_missing_scale_falls_back_to_one() {
        let mut scales = BTreeMap::new();
        scales.insert("DP-1".to_owned(), 150);
        scales.insert("HDMI-A-1".to_owned(), 137);
        assert_eq!(scale_percent_for(&scales, "DP-1"), 150);
        assert_eq!(scale_percent_for(&scales, "HDMI-A-1"), 100);
        assert_eq!(scale_percent_for(&scales, "eDP-1"), 100);
    }

    #[test]
    fn logical_size_rounds_to_the_nearest_pixel() {
        assert_eq!(logical_size((3840, 2160), 150), (2560, 1440));
        assert_eq!(logical_size((1920, 1080), 125), (1536, 864));
        assert_eq!(logical_size((1920, 1080), 100), (1920, 1080));
        // 1366 / 1.25 = 1092.8, rounds up to 1093.
        assert_eq!(logical_size((1366, 768), 125), (1093, 614));
        assert_eq!(logical_size((0, 0), 200), (1, 1));
    }

    #[test]
    fn logical_size_at_scale_uses_the_exact_fraction() {
        // 3840 / 1.6667 = 2303.95 -> 2304; 2160 / 1.6667 = 1295.97 -> 1296.
        assert_eq!(logical_size_at_scale((3840, 2160), 1.6667), (2304, 1296));
        // 3840 / 1.3333 = 2880.07 -> 2880; 2160 / 1.3333 = 1620.04 -> 1620.
        assert_eq!(logical_size_at_scale((3840, 2160), 1.3333), (2880, 1620));
        // The integer-percent path gives 2299 and 2887 for the same modes: the 5 px and 7 px
        // overshoot the hit rect used to have at these scales.
        assert_ne!(logical_size((3840, 2160), 167).0, 2304);
        assert_ne!(logical_size((3840, 2160), 133).0, 2880);
        // On the 5% grid the outputs can actually be configured to, both paths agree.
        for percent in [100u16, 105, 125, 150, 175, 200] {
            let scale = f64::from(percent) / 100.0;
            assert_eq!(
                logical_size_at_scale((3840, 2160), scale),
                logical_size((3840, 2160), percent),
                "percent {percent}"
            );
        }
        assert_eq!(logical_size_at_scale((0, 0), 2.0), (1, 1));
        assert_eq!(logical_size_at_scale((1920, 1080), 0.0), (1920, 1080));
    }

    #[test]
    fn physical_size_inverts_exact_scales() {
        assert_eq!(physical_size((2560, 1440), 150), (3840, 2160));
        assert_eq!(physical_size((1536, 864), 125), (1920, 1080));
        assert_eq!(physical_size((1920, 1080), 100), (1920, 1080));
    }

    #[test]
    fn physical_size_round_trips_non_exact_scales() {
        // 1919 / 1.25 = 1535.2 -> 1535; 1535 * 1.25 = 1918.75 must come back as 1919, not 1918.
        let logical = logical_size((1919, 1079), 125);
        assert_eq!(logical, (1535, 863));
        assert_eq!(physical_size(logical, 125), (1919, 1079));
        let logical = logical_size((1366, 768), 125);
        assert_eq!(physical_size(logical, 125), (1366, 768));
    }

    #[test]
    fn outputs_are_placed_in_a_row() {
        let rects = arrange_row(&[(1920, 1080), (2560, 1440), (1280, 1024)]);
        assert_eq!(rects[0], Rect::new(0, 0, 1920, 1080));
        assert_eq!(rects[1], Rect::new(1920, 0, 2560, 1440));
        assert_eq!(rects[2], Rect::new(4480, 0, 1280, 1024));
        assert_eq!(arrange_row(&[]).len(), 0);
    }

    #[test]
    fn point_on_an_output_is_not_moved_across_the_seam() {
        let rects = arrange_row(&[(100, 100), (100, 50)]);
        assert_eq!(clamp_point_to_layout(99.0, 10.0, &rects), (99.0, 10.0));
        assert_eq!(clamp_point_to_layout(100.0, 10.0, &rects), (100.0, 10.0));
        assert_eq!(output_at(&rects, 100.0, 10.0), Some(1));
        assert_eq!(output_at(&rects, 199.0, 60.0), None);
    }

    #[test]
    fn pointer_past_the_edge_of_the_smaller_output_lands_on_its_last_pixel() {
        let rects = arrange_row(&[(100, 100), (100, 50)]);
        // Below the short second output: nearest pixel is its bottom row.
        assert_eq!(clamp_point_to_layout(150.0, 80.0, &rects), (150.0, 49.0));
        // Off the far right of the layout: last column of the nearest output.
        assert_eq!(clamp_point_to_layout(400.0, 20.0, &rects), (199.0, 20.0));
        // Negative coordinates: the origin pixel of the first output.
        assert_eq!(clamp_point_to_layout(-5.0, -5.0, &rects), (0.0, 0.0));
    }

    #[test]
    fn output_placed_near_i32_max_does_not_wrap_the_edge_sums() {
        // A client-chosen position near i32::MAX: x + w would wrap in release if summed as i32.
        let far = Rect::new(i32::MAX - 100, 0, 200, 50);
        let near = Rect::new(i32::MAX - 150, 0, 200, 50);
        assert_eq!(far.overlap_area(near), 50 * 150);
        assert_eq!(far.overlap_area(Rect::new(0, 0, 10, 10)), 0);
        let (x, _) = clamp_point_to_layout(0.0, 0.0, &[far]);
        assert_eq!(x, f64::from(i32::MAX - 100));
    }

    #[test]
    fn hit_lookup_resolves_against_the_placed_row() {
        let row = arrange_row(&[(100, 100), (100, 50)]);
        assert_eq!(output_at(&row, 150.0, 20.0), Some(1));
        assert!(hit_on_layout(&row, 150.0, 20.0));
        // Below the short second output: a gap, no scene owner.
        assert!(!hit_on_layout(&row, 150.0, 80.0));
        // Single output (no stored row): no gate, even for points off the primary output.
        assert!(hit_on_layout(&[], -40.0, 9000.0));
    }

    #[test]
    fn surface_scale_follows_its_output_and_falls_back_to_primary() {
        let scales = vec![("DP-1".to_owned(), 1.5), ("eDP-1".to_owned(), 1.0)];
        let mut map: SurfaceOutputs<u32> = SurfaceOutputs::default();
        map.assign(1, "DP-1".to_owned());
        assert_eq!(map.output_of(&1), Some("DP-1"));
        assert_eq!(scale_for_output(&scales, map.output_of(&1), 1.0), 1.5);
        assert_eq!(
            scale_for_output(&scales, map.output_of(&2), 1.0),
            1.0,
            "unmapped takes primary"
        );
        assert_eq!(
            scale_for_output(&scales, Some("gone"), 1.25),
            1.25,
            "unknown output takes primary"
        );
        map.remove(&1);
        assert_eq!(map.output_of(&1), None);
        assert_eq!(
            scale_for_output(&scales, map.output_of(&1), 2.0),
            2.0,
            "cleared takes primary"
        );
    }

    #[test]
    fn dragged_window_takes_the_output_with_most_overlap_and_primary_when_none() {
        let row = arrange_row(&[(100, 100), (100, 100)]);
        let names = ["DP-1".to_owned(), "DP-2".to_owned()];
        // Straddles the seam: 30 px on DP-1, 70 px on DP-2, so the window moves to DP-2.
        assert_eq!(
            output_name_for_rect(&row, &names, Rect::new(70, 0, 100, 40), "DP-1"),
            "DP-2"
        );
        // Still on the primary side where it overlaps more.
        assert_eq!(
            output_name_for_rect(&row, &names, Rect::new(40, 0, 100, 40), "DP-1"),
            "DP-1"
        );
        assert_eq!(
            output_name_for_rect(&row, &names, Rect::new(500, 0, 10, 10), "DP-1"),
            "DP-1",
            "no overlap takes primary"
        );
        // Nested session: no row, always primary.
        assert_eq!(
            output_name_for_rect(&[], &[], Rect::new(0, 0, 10, 10), "winit"),
            "winit"
        );
    }

    #[test]
    fn removed_output_resets_its_surfaces_to_the_primary_scale() {
        let scales = vec![("DP-1".to_owned(), 1.5), ("DP-2".to_owned(), 2.0)];
        let mut map: SurfaceOutputs<u32> = SurfaceOutputs::default();
        map.assign(1, "DP-2".to_owned()); // a window on the second output
        map.assign(2, "DP-1".to_owned()); // a layer surface on the first
        assert_eq!(scale_for_output(&scales, map.output_of(&1), 1.0), 2.0);
        map.retain_outputs(&["DP-1".to_owned(), "eDP-1".to_owned()]);
        assert_eq!(map.output_of(&1), None, "gone output is dropped");
        assert_eq!(map.output_of(&2), Some("DP-1"), "live output is kept");
        assert_eq!(scale_for_output(&scales, map.output_of(&1), 1.0), 1.0);
    }

    #[test]
    fn dead_surface_ids_are_dropped_but_live_ones_keep_their_output() {
        let mut map: SurfaceOutputs<u32> = SurfaceOutputs::default();
        map.assign(1, "DP-2".to_owned()); // a window whose client is gone
        map.assign(2, "DP-1".to_owned()); // a still-live layer surface
        let live = [2];
        map.retain_keys(|key| live.contains(key));
        assert_eq!(
            map.output_of(&1),
            None,
            "destroyed surface no longer has an output"
        );
        assert_eq!(
            map.output_of(&2),
            Some("DP-1"),
            "live surface keeps its home"
        );
        // A second sweep is idempotent: the dead id is simply not there to visit again.
        map.retain_keys(|key| live.contains(key));
        assert_eq!(map.output_of(&2), Some("DP-1"));
    }

    #[test]
    fn layer_surface_on_a_secondary_output_keeps_that_outputs_scale() {
        let scales = vec![("DP-1".to_owned(), 1.0), ("DP-2".to_owned(), 1.5)];
        let mut map: SurfaceOutputs<u32> = SurfaceOutputs::default();
        map.assign(7, "DP-2".to_owned()); // dock requested on DP-2
        assert_eq!(scale_for_output(&scales, map.output_of(&7), 1.0), 1.5);
    }

    #[test]
    fn pointer_layout_prefers_the_row_and_falls_back_to_the_primary_output() {
        let primary = [Rect::new(0, 0, 1920, 1080)];
        let row = arrange_row(&[(1920, 1080), (1280, 1024)]);
        assert_eq!(pointer_layout(&[], &primary), &primary[..]);
        assert_eq!(pointer_layout(&row, &primary), &row[..]);
        // Single output: an in-bounds point is unchanged; past the edge it lands on the last pixel.
        let single = pointer_layout(&[], &primary);
        assert_eq!(clamp_point_to_layout(10.5, 20.0, single), (10.5, 20.0));
        assert_eq!(clamp_point_to_layout(2500.0, 20.0, single), (1919.0, 20.0));
    }

    #[test]
    fn empty_layout_leaves_the_pointer_unchanged() {
        assert_eq!(clamp_point_to_layout(-3.0, 9.0, &[]), (-3.0, 9.0));
    }

    #[test]
    fn window_belongs_to_the_output_holding_most_of_it() {
        let rects = arrange_row(&[(100, 100), (100, 100)]);
        assert_eq!(output_for_rect(&rects, Rect::new(10, 10, 50, 50)), Some(0));
        assert_eq!(output_for_rect(&rects, Rect::new(80, 10, 60, 50)), Some(1));
        assert_eq!(output_for_rect(&rects, Rect::new(300, 0, 10, 10)), None);
        assert_eq!(output_for_rect(&[], Rect::new(0, 0, 1, 1)), None);
    }

    #[test]
    fn equal_overlap_goes_to_the_lower_index_output() {
        let rects = [Rect::new(0, 0, 100, 100), Rect::new(100, 0, 100, 100)];
        assert_eq!(output_for_rect(&rects, Rect::new(90, 0, 20, 10)), Some(0));
    }

    #[test]
    fn layer_maps_on_its_requested_output_when_that_output_is_live() {
        let live = ["DP-1".to_owned(), "DP-2".to_owned()];
        assert_eq!(choose_layer_output(Some("DP-2"), &live, "DP-1"), "DP-2");
    }

    #[test]
    fn layer_falls_back_to_the_pointer_output_when_request_is_absent_or_gone() {
        let live = ["DP-1".to_owned(), "DP-2".to_owned()];
        assert_eq!(choose_layer_output(None, &live, "DP-2"), "DP-2");
        assert_eq!(choose_layer_output(Some("HDMI-9"), &live, "DP-2"), "DP-2");
        // Nested or single output: the primary is the only live name and the pointer sits on it.
        assert_eq!(choose_layer_output(None, &live[..1], "DP-1"), "DP-1");
    }

    #[test]
    fn removed_output_surfaces_are_the_ones_homed_on_it() {
        let homes = [
            (1_u32, "DP-1".to_owned()),
            (2, "DP-2".to_owned()),
            (3, "DP-2".to_owned()),
        ];
        assert_eq!(homed_on(&homes, "DP-2"), vec![2, 3]);
        assert_eq!(homed_on(&homes, "HDMI-9").len(), 0);
    }

    #[test]
    fn leave_is_due_only_when_the_output_actually_changes() {
        assert!(!changes_output("DP-1", "DP-1"));
        assert!(changes_output("DP-1", "DP-2"));
    }

    #[test]
    fn pointer_maps_into_the_output_under_it() {
        let row = [Rect::new(0, 0, 800, 600), Rect::new(800, 0, 800, 600)];
        assert_eq!(relative_to_output(&row, 1000.0, 100.0), (200.0, 100.0));
        assert_eq!(relative_to_output(&row, 10.0, 20.0), (10.0, 20.0));
        // Off every output: unchanged, so the single-output path keeps its coordinates.
        assert_eq!(relative_to_output(&row, -5.0, 20.0), (-5.0, 20.0));
        assert_eq!(relative_to_output(&[], 3.0, 4.0), (3.0, 4.0));
    }

    #[test]
    fn no_popup_stays_on_a_removed_output() {
        // Two outputs, DP-2 removed. Popups: on DP-2 under a DP-1 window (stale tag), a DP-2 menu
        // under a DP-2 layer surface, a DP-1 popup under a DP-2 root (window moved away), and a DP-1
        // popup under a DP-1 root.
        let popups = vec![
            ("stale-tag", "DP-2".to_owned(), "DP-1".to_owned()),
            ("layer-menu", "DP-1".to_owned(), "DP-2".to_owned()),
            (
                "kept-under-moved-root",
                "DP-1".to_owned(),
                "DP-1".to_owned(),
            ),
            ("kept-on-primary", "DP-1".to_owned(), "DP-1".to_owned()),
        ];
        let dismissed = popups_to_dismiss(popups, "DP-2");
        assert_eq!(dismissed, ["stale-tag", "layer-menu"]);
        let none = popups_to_dismiss(vec![("p", "DP-1".to_owned(), "DP-1".to_owned())], "DP-2");
        assert_eq!(none.len(), 0);
    }

    #[test]
    fn retag_moves_only_the_entries_on_the_old_name() {
        let mut outputs: SurfaceOutputs<u32> = SurfaceOutputs::default();
        outputs.assign(1, "eDP-1".to_owned());
        outputs.assign(2, "eDP-1".to_owned());
        outputs.assign(3, "DP-2".to_owned());
        let mut moved = outputs.retag("eDP-1", "headless");
        moved.sort_unstable();
        assert_eq!(moved, [1, 2]);
        assert_eq!(outputs.output_of(&1), Some("headless"));
        assert_eq!(outputs.output_of(&2), Some("headless"));
        assert_eq!(outputs.output_of(&3), Some("DP-2"));
    }

    #[test]
    fn retag_without_entries_on_the_old_name_moves_nothing() {
        let mut outputs: SurfaceOutputs<u32> = SurfaceOutputs::default();
        outputs.assign(7, "DP-1".to_owned());
        assert_eq!(outputs.retag("eDP-1", "DP-3").len(), 0);
        assert_eq!(outputs.output_of(&7), Some("DP-1"));
        assert_eq!(SurfaceOutputs::<u32>::default().retag("a", "b").len(), 0);
    }
}
