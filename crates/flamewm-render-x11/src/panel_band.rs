//! Floating taskbar window geometry in window pixels.
//!
//! A floating panel window is the bar plus the margin strip toward the screen edge. The bar
//! (the "band") sits on the side away from that edge, so the strip is the part of the window
//! outside the band. The strip is transparent: the bounding shape clips it and the input shape
//! keeps it only above actionable entries, so pointer events in the strip reach the bar entry
//! under them. Pure functions only; the X11 callers live in `surface_controller/dock.rs` and
//! `app/events/window.rs`.

use flamewm_render_core::{LayoutResult, RuntimeDocument};

use crate::config::DockEdge;

/// `(x, y, width, height)` in window pixels.
pub(crate) type WindowRect = (u32, u32, u32, u32);

/// Window-px rects of the visible, actionable document nodes: the entries pointer input must reach
/// through the strip. Uses the last retained layout (CSS px) scaled by the document's UI scale.
/// Empty before the first layout.
#[must_use]
pub(crate) fn entry_rects(
    layout: Option<&LayoutResult>,
    document: &RuntimeDocument,
) -> Vec<WindowRect> {
    let Some(layout) = layout else {
        return Vec::new();
    };
    let scale = document.ui_scale();
    layout
        .boxes
        .iter()
        .enumerate()
        .filter_map(|(index, layout_box)| {
            let node = document.compiled().nodes.get(index)?;
            if node.action.is_empty() || !document.is_effectively_visible(index as u32) {
                return None;
            }
            let rect = layout_box.rect;
            let left = (rect.x * scale).round().max(0.0) as u32;
            let top = (rect.y * scale).round().max(0.0) as u32;
            let right = ((rect.x + rect.width) * scale).round().max(0.0) as u32;
            let bottom = ((rect.y + rect.height) * scale).round().max(0.0) as u32;
            (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
        })
        .collect()
}

/// The bar band inside a `w` x `h` panel window whose bar is `thickness` px thick on `edge`.
/// The band is clamped to the window so a thickness larger than the window never overflows.
#[must_use]
pub(crate) fn band_rect(edge: DockEdge, w: u32, h: u32, thickness: u32) -> WindowRect {
    match edge {
        DockEdge::Bottom => (0, 0, w, thickness.min(h)),
        DockEdge::Top => {
            let t = thickness.min(h);
            (0, h - t, w, t)
        }
        DockEdge::Left => {
            let t = thickness.min(w);
            (w - t, 0, t, h)
        }
        DockEdge::Right => (0, 0, thickness.min(w), h),
    }
}

/// Whether window pixel `(x, y)` lies inside `rect`.
#[must_use]
pub(crate) fn rect_contains(rect: WindowRect, x: i32, y: i32) -> bool {
    let (rx, ry, rw, rh) = rect;
    x >= rx as i32 && y >= ry as i32 && x < (rx + rw) as i32 && y < (ry + rh) as i32
}

/// Probe points for a pointer in the strip: `(x, y)` moved onto the band rows (horizontal edges)
/// or columns (vertical edges) nearest the screen edge, in the order a hit should be tried. The
/// pointer's cross-axis coordinate is kept, so a pointer over an entry column finds that entry on
/// the band pixel directly under the strip, and a pointer in a gap finds nothing.
#[must_use]
pub(crate) fn strip_probe_points(
    edge: DockEdge,
    band: WindowRect,
    x: i32,
    y: i32,
) -> Vec<(i32, i32)> {
    let (bx, by, bw, bh) = band;
    let (bx, by, bw, bh) = (bx as i32, by as i32, bw as i32, bh as i32);
    match edge {
        // Strip below the band: walk up from the band's bottom row.
        DockEdge::Bottom => (by..by + bh).rev().map(|row| (x, row)).collect(),
        // Strip above the band: walk down from the band's top row.
        DockEdge::Top => (by..by + bh).map(|row| (x, row)).collect(),
        // Strip left of the band: walk right from the band's left column.
        DockEdge::Left => (bx..bx + bw).map(|col| (col, y)).collect(),
        // Strip right of the band: walk left from the band's right column.
        DockEdge::Right => (bx..bx + bw).rev().map(|col| (col, y)).collect(),
    }
}

/// Hit lookup for a panel window: the band itself is tested directly, and a strip pointer is
/// tested on the nearest band pixels (see `strip_probe_points`). `hit` takes window pixels.
#[must_use]
pub(crate) fn hit_in_panel(
    edge: DockEdge,
    band: WindowRect,
    x: i32,
    y: i32,
    hit: impl Fn(i32, i32) -> Option<u32>,
) -> Option<u32> {
    if rect_contains(band, x, y) {
        return hit(x, y);
    }
    strip_probe_points(edge, band, x, y)
        .into_iter()
        .find_map(|(px, py)| hit(px, py))
}

/// Rounded bounding spans `(row, x_start, x_end)` for the band, in window pixels.
#[must_use]
pub(crate) fn bounding_spans(
    band: WindowRect,
    radius: u32,
    rounded: impl Fn(u32, u32, u32) -> Vec<(u32, u32, u32)>,
) -> Vec<(u32, u32, u32)> {
    let (bx, by, bw, bh) = band;
    rounded(bw, bh, radius)
        .into_iter()
        .map(|(row, start, end)| (row + by, start + bx, end + bx))
        .collect()
}

/// Input spans `(row, x_start, x_end)` for a `w` x `h` panel window: the band, plus each
/// actionable entry rect (window pixels) extended through the strip. For horizontal edges an
/// entry contributes its column over every row; for vertical edges it contributes its row over
/// every column. Overlapping intervals on a row are merged.
#[must_use]
pub(crate) fn input_spans(
    edge: DockEdge,
    w: u32,
    h: u32,
    band: WindowRect,
    entries: &[WindowRect],
) -> Vec<(u32, u32, u32)> {
    let (bx, by, bw, bh) = band;
    // One span per row at least, so the row count is a safe lower bound.
    let mut spans = Vec::with_capacity(h as usize);
    // Reused across rows: a tall band is thousands of rows, and a fresh pair of
    // vectors per row allocated twice per row just to be dropped.
    let mut intervals: Vec<(u32, u32)> = Vec::new();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for row in 0..h {
        intervals.clear();
        if row >= by && row < by + bh {
            intervals.push((bx, bx + bw));
        }
        for &(ex, ey, ew, eh) in entries {
            match edge {
                DockEdge::Top | DockEdge::Bottom => intervals.push((ex, ex + ew)),
                DockEdge::Left | DockEdge::Right => {
                    if row >= ey && row < ey + eh {
                        intervals.push((0, w));
                    }
                }
            }
        }
        intervals.retain(|&(start, end)| end > start);
        intervals.sort_unstable();
        merged.clear();
        for &(start, end) in &intervals {
            let start = start.min(w);
            let end = end.min(w);
            if end <= start {
                continue;
            }
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        spans.extend(merged.iter().map(|&(start, end)| (row, start, end)));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    // Floating bottom bar in a 1920-wide output: window 1904 x 52, bar 44 px at the top, 8 px strip.
    const BOTTOM_WINDOW: (u32, u32) = (1904, 52);

    #[test]
    fn band_sits_on_the_side_away_from_the_screen_edge() {
        let (w, h) = BOTTOM_WINDOW;
        assert_eq!(band_rect(DockEdge::Bottom, w, h, 44), (0, 0, 1904, 44));
        assert_eq!(band_rect(DockEdge::Top, 1904, 52, 44), (0, 8, 1904, 44));
        assert_eq!(band_rect(DockEdge::Left, 52, 1064, 44), (8, 0, 44, 1064));
        assert_eq!(band_rect(DockEdge::Right, 52, 1064, 44), (0, 0, 44, 1064));
    }

    #[test]
    fn band_is_clamped_to_the_window() {
        assert_eq!(band_rect(DockEdge::Bottom, 10, 20, 44), (0, 0, 10, 20));
        assert_eq!(band_rect(DockEdge::Top, 10, 20, 44), (0, 0, 10, 20));
    }

    #[test]
    fn bottom_strip_probes_walk_up_from_the_screen_edge_row() {
        let band = band_rect(DockEdge::Bottom, 1904, 52, 44);
        // Screen last pixel row is window row 51, in the strip; the first probe is band row 43.
        let probes = strip_probe_points(DockEdge::Bottom, band, 50, 51);
        assert_eq!(probes.first(), Some(&(50, 43)));
        assert_eq!(probes.last(), Some(&(50, 0)));
        assert_eq!(probes.len(), 44);
    }

    #[test]
    fn strip_pointer_at_the_screen_edge_hits_the_entry_above_it() {
        // Entry painted at band rows 4..40 over columns 20..120.
        let band = band_rect(DockEdge::Bottom, 1904, 52, 44);
        let hit = |x: i32, y: i32| {
            let inside = (20..120).contains(&x) && (4..40).contains(&y);
            inside.then_some(7)
        };
        // Screen last row (window row 51) over the entry: the nearest band row inside the entry.
        assert_eq!(hit_in_panel(DockEdge::Bottom, band, 50, 51, hit), Some(7));
        // The same column in the strip but over a gap does not hit.
        assert_eq!(hit_in_panel(DockEdge::Bottom, band, 150, 51, hit), None);
        // The band itself keeps its own lookup.
        assert_eq!(hit_in_panel(DockEdge::Bottom, band, 50, 20, hit), Some(7));
    }

    #[test]
    fn strip_hit_on_top_and_side_edges_uses_the_adjacent_band_pixels() {
        let top_band = band_rect(DockEdge::Top, 1904, 52, 44);
        let probes = strip_probe_points(DockEdge::Top, top_band, 40, 0);
        assert_eq!(probes.first(), Some(&(40, 8)));

        let left_band = band_rect(DockEdge::Left, 52, 1064, 44);
        let probes = strip_probe_points(DockEdge::Left, left_band, 0, 40);
        assert_eq!(probes.first(), Some(&(8, 40)));

        let right_band = band_rect(DockEdge::Right, 52, 1064, 44);
        let probes = strip_probe_points(DockEdge::Right, right_band, 51, 40);
        assert_eq!(probes.first(), Some(&(43, 40)));
    }

    #[test]
    fn bounding_spans_are_the_rounded_band_offset_into_the_window() {
        // Rounded helper stub: one row span per band row covering the whole band width.
        let rounded = |w: u32, h: u32, _r: u32| (0..h).map(|r| (r, 0, w)).collect::<Vec<_>>();
        let top_band = band_rect(DockEdge::Top, 100, 52, 44);
        let spans = bounding_spans(top_band, 0, rounded);
        assert_eq!(spans.first(), Some(&(8, 0, 100)));
        assert_eq!(spans.last(), Some(&(51, 0, 100)));
        assert_eq!(spans.len(), 44);
    }

    #[test]
    fn input_spans_keep_the_band_and_extend_entry_columns_through_the_strip() {
        let (w, h) = (1904u32, 52u32);
        let band = band_rect(DockEdge::Bottom, w, h, 44);
        let entries = [(20u32, 4u32, 100u32, 36u32), (200, 4, 100, 36)];
        let spans = input_spans(DockEdge::Bottom, w, h, band, &entries);
        let covered = |x: u32, y: u32| {
            spans
                .iter()
                .any(|&(row, start, end)| row == y && x >= start && x < end)
        };
        // Band rows cover the whole bar width.
        assert!(covered(0, 0));
        assert!(covered(1000, 43));
        // Strip rows only inside the entry columns.
        assert!(covered(50, 51));
        assert!(covered(250, 51));
        assert!(
            !covered(150, 51),
            "gap between entries stays outside the input shape"
        );
        assert!(
            !covered(0, 51),
            "strip outside every entry stays outside the input shape"
        );
    }

    #[test]
    fn input_spans_merge_overlapping_intervals_per_row() {
        let band = band_rect(DockEdge::Bottom, 100, 52, 44);
        // Entry column overlapping the band: the row is one merged interval, not two.
        let spans = input_spans(DockEdge::Bottom, 100, 52, band, &[(10, 0, 30, 44)]);
        let row0: Vec<_> = spans.iter().filter(|(row, _, _)| *row == 0).collect();
        assert_eq!(row0, vec![&(0, 0, 100)]);
        let row50: Vec<_> = spans.iter().filter(|(row, _, _)| *row == 50).collect();
        assert_eq!(row50, vec![&(50, 10, 40)]);
    }

    #[test]
    fn input_spans_vertical_entries_extend_across_the_window_width() {
        let (w, h) = (52u32, 1064u32);
        let band = band_rect(DockEdge::Left, w, h, 44);
        let spans = input_spans(DockEdge::Left, w, h, band, &[(8, 20, 44, 36)]);
        let covered = |x: u32, y: u32| {
            spans
                .iter()
                .any(|&(row, start, end)| row == y && x >= start && x < end)
        };
        assert!(covered(0, 25), "entry row extends into the left strip");
        assert!(
            !covered(0, 100),
            "rows outside the entry stay out of the strip"
        );
        assert!(covered(50, 100), "band stays in the input shape");
    }
}
