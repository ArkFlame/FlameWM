//! Anti-aliased rounded-rect fill and stroke over the pinned `XRenderBackend`.
//!
//! Spans are emitted through the backend's public `fill_rounded_rect` with
//! radius 0, which is its plain solid-rectangle composite path. The pinned
//! `xrender.rs` therefore stays byte-identical to its accepted baseline.

use flamewm_render_core::{Color, Rect};

use crate::xrender::XRenderBackend;

/// Sub-scanlines per corner row. Boundary coverage is the mean over these
/// samples, so it is deterministic and costs O(radius) per corner, not per pixel.
const EDGE_SAMPLES: u32 = 4;

/// Horizontal run `(start_x, len, coverage)` within one row; coverage in (0, 1].
type Run = (u32, u32, f32);

/// Snap both edges of a device-space rectangle. Rounding the size separately
/// from the origin can leave a one-pixel gap between adjacent rows or cells
/// at fractional scales.
pub(crate) fn raster_rect(rect: Rect) -> (i32, i32, u32, u32) {
    let x = rect.x.round();
    let y = rect.y.round();
    let right = (rect.x + rect.width).round();
    let bottom = (rect.y + rect.height).round();
    (
        x as i32,
        y as i32,
        (right - x).max(0.0) as u32,
        (bottom - y).max(0.0) as u32,
    )
}

thread_local! {
    /// One row's run list, reused by every rounded fill on the display thread instead of
    /// allocating a fresh `Vec` per fill.
    static ROW_RUNS: std::cell::RefCell<Vec<Run>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The stroke path's `(current, next)` run lists, reused by every stroked rounded rect on
    /// the display thread instead of allocating a fresh pair per stroke.
    static STROKE_RUNS: std::cell::RefCell<(Vec<Run>, Vec<Run>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Fills a device-pixel rect with a solid color through the pinned backend.
///
/// # Safety
///
/// Same contract as `XRenderBackend::fill_rounded_rect`.
unsafe fn fill_box(
    backend: &mut XRenderBackend,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    color: Color,
) -> Result<(), String> {
    let rect = Rect {
        x: x as f32,
        y: y as f32,
        width: width as f32,
        height: height as f32,
    };
    // SAFETY: the caller validated the rect and the backend contract is forwarded.
    unsafe { backend.fill_rounded_rect(rect, 0.0, color) }
}

/// Fills each run of device row `row` at origin `(x, y)`; `unsafe` as `fill_box`.
unsafe fn paint_runs(
    backend: &mut XRenderBackend,
    (x, y): (i32, i32),
    row: u32,
    runs: &[Run],
    color: Color,
) -> Result<(), String> {
    for &(start, len, coverage) in runs {
        unsafe {
            fill_box(
                backend,
                x + start as i32,
                y + row as i32,
                len,
                1,
                scaled(color, coverage),
            )?
        };
    }
    Ok(())
}

/// Preserve the original round ring when it is partially clipped. Turning
/// each clipped side into a rectangle drops curved corners entirely.
fn clipped_run(start: i32, len: u32, clip: Rect) -> Option<(i32, u32)> {
    let left = start.max(clip.x.ceil() as i32);
    let right = start
        .saturating_add(len as i32)
        .min((clip.x + clip.width).floor() as i32);
    (right > left).then_some((left, (right - left) as u32))
}

/// Per-sub-scanline left boundary offsets (device px, from the corner row's left)
/// of a rounded corner, or `None` when `row` is not a rounded corner row.
fn corner_edges(height: u32, radius: u32, row: u32) -> Option<[f64; EDGE_SAMPLES as usize]> {
    // Radius 1 is anti-aliased too: the 3px running indicator clamps to radius 1
    // (`min(h) / 2`), and a square fallback there hid the CSS `border-radius`.
    if radius == 0 || height == 0 {
        return None;
    }
    let corner_row = row.min(height.saturating_sub(1).saturating_sub(row));
    if corner_row >= radius {
        return None;
    }
    let r = f64::from(radius);
    let mut edges = [0.0; EDGE_SAMPLES as usize];
    for (s, edge) in edges.iter_mut().enumerate() {
        let y = f64::from(corner_row) + (s as f64 + 0.5) / f64::from(EDGE_SAMPLES);
        let dy = r - y;
        let dx = (r * r - dy * dy).max(0.0).sqrt();
        *edge = r - dx;
    }
    Some(edges)
}

/// Analytic-by-sample coverage of left-side pixel column `col` on a row whose
/// corner boundaries are already resolved as `edges` (`None` for a straight row).
fn left_alpha(edges: Option<[f64; EDGE_SAMPLES as usize]>, col: u32) -> f32 {
    match edges {
        None => 1.0,
        Some(edges) => {
            let sum: f64 = edges
                .iter()
                .map(|&edge| (f64::from(col) + 1.0 - edge).clamp(0.0, 1.0))
                .sum();
            (sum / f64::from(EDGE_SAMPLES)) as f32
        }
    }
}

/// `(lo, full)`: columns `lo..full` on the left are partially covered; columns
/// `>= full` are fully covered. Both are `(0, 0)` for non-corner rows.
fn left_run(edges: Option<[f64; EDGE_SAMPLES as usize]>, radius: u32) -> (u32, u32) {
    match edges {
        None => (0, 0),
        Some(edges) => {
            let min = edges.iter().copied().fold(f64::INFINITY, f64::min);
            let max = edges.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let cap = f64::from(radius);
            (
                min.floor().clamp(0.0, cap) as u32,
                max.ceil().clamp(0.0, cap) as u32,
            )
        }
    }
}

/// Appends a run, merging contiguous fully covered runs to keep requests low.
fn push_run(runs: &mut Vec<Run>, start: u32, len: u32, coverage: f32) {
    let coverage = coverage.clamp(0.0, 1.0);
    if len == 0 || coverage <= 0.0 {
        return;
    }
    if coverage >= 1.0
        && let Some(last) = runs.last_mut()
        && last.2 >= 1.0
        && last.0 + last.1 == start
    {
        last.1 += len;
        return;
    }
    runs.push((start, len, coverage));
}

/// Runs covering one row of a filled `width x height` rounded rect.
#[cfg(test)]
pub(crate) fn fill_row_runs(width: u32, height: u32, radius: u32, row: u32) -> Vec<Run> {
    let mut runs = Vec::new();
    fill_row_runs_into(&mut runs, width, height, radius, row);
    runs
}

/// [`fill_row_runs`] into a reusable buffer: the paint loop clears and refills one scratch
/// vector instead of allocating a `Vec` per corner row.
pub(crate) fn fill_row_runs_into(
    runs: &mut Vec<Run>,
    width: u32,
    height: u32,
    radius: u32,
    row: u32,
) {
    runs.clear();
    let edges = corner_edges(height, radius, row);
    if edges.is_none() {
        push_run(runs, 0, width, 1.0);
        return;
    }
    let (lo, full) = left_run(edges, radius);
    for col in lo..full {
        push_run(runs, col, 1, left_alpha(edges, col));
    }
    push_run(runs, full, width.saturating_sub(full * 2), 1.0);
    for col in (lo..full).rev() {
        push_run(runs, width - 1 - col, 1, left_alpha(edges, col));
    }
}

/// Runs covering one row of a stroked rounded rect: outer boundary minus the
/// inner rounded boundary, both anti-aliased. Interior (between inner edges) is empty.
#[cfg(test)]
pub(crate) fn stroke_row_runs(
    width: u32,
    height: u32,
    radius: u32,
    thickness: u32,
    row: u32,
) -> Vec<Run> {
    let mut runs = Vec::new();
    stroke_row_runs_into(&mut runs, width, height, radius, thickness, row);
    runs
}

/// [`stroke_row_runs`] into a reusable buffer (see [`fill_row_runs_into`]).
pub(crate) fn stroke_row_runs_into(
    runs: &mut Vec<Run>,
    width: u32,
    height: u32,
    radius: u32,
    thickness: u32,
    row: u32,
) {
    let inner_present = row >= thickness
        && row < height.saturating_sub(thickness)
        && width > thickness * 2
        && height > thickness * 2;
    if !inner_present {
        fill_row_runs_into(runs, width, height, radius, row);
        return;
    }
    runs.clear();
    let inner_h = height - thickness * 2;
    let inner_r = radius.saturating_sub(thickness);
    let inner_row = row - thickness;
    let outer_edges = corner_edges(height, radius, row);
    let inner_edges = corner_edges(inner_h, inner_r, inner_row);
    let (_, full) = left_run(outer_edges, radius);
    let (_, inner_full) = left_run(inner_edges, inner_r);
    let ring_hi = full.max(thickness + inner_full);
    let ring_alpha = |col: u32| {
        let outer = left_alpha(outer_edges, col);
        let inner = if col < thickness {
            0.0
        } else {
            left_alpha(inner_edges, col - thickness)
        };
        (outer - inner).clamp(0.0, 1.0)
    };
    for col in 0..ring_hi {
        push_run(runs, col, 1, ring_alpha(col));
    }
    for col in (0..ring_hi).rev() {
        push_run(runs, width - 1 - col, 1, ring_alpha(col));
    }
}

/// Scales the straight-alpha fill by boundary coverage; full coverage is unchanged.
fn scaled(color: Color, coverage: f32) -> Color {
    Color {
        a: (f32::from(color.a) * coverage.clamp(0.0, 1.0)).round() as u8,
        ..color
    }
}

/// Anti-aliased replacement for `XRenderBackend::fill_rounded_rect`.
///
/// # Safety
///
/// Same contract as `XRenderBackend::fill_rounded_rect`.
pub(crate) unsafe fn fill_rounded_rect(
    backend: &mut XRenderBackend,
    rect: Rect,
    radius: f32,
    color: Color,
) -> Result<(), String> {
    let (x, y, width, height) = raster_rect(rect);
    if width == 0 || height == 0 || color.a == 0 {
        return Ok(());
    }
    let radius =
        crate::native::rounded::clamp_radius(width, height, radius.round().max(0.0) as u32);
    if radius == 0 {
        // SAFETY: validated inputs above.
        return unsafe { fill_box(backend, x, y, width, height, color) };
    }

    // Paint each destination pixel at most once. With PictOpOver, overlapping
    // translucent rectangles compound alpha and create bright vertical/horizontal
    // strips. Keep the large middle band as one request, then rasterize only the
    // rounded corner rows.
    let middle_height = height.saturating_sub(radius * 2);
    if middle_height > 0 {
        // SAFETY: validated inputs above.
        unsafe { fill_box(backend, x, y + radius as i32, width, middle_height, color)? };
    }
    // One scratch vector reused by every corner row of every fill instead of a fresh `Vec`
    // per fill.
    ROW_RUNS.with(|scratch| {
        let mut runs = scratch.borrow_mut();
        for row in 0..radius {
            let bottom_row = height - 1 - row;
            fill_row_runs_into(&mut runs, width, height, radius, row);
            // SAFETY: validated inputs above.
            unsafe { paint_runs(backend, (x, y), row, runs.as_slice(), color)? };
            if bottom_row != row {
                fill_row_runs_into(&mut runs, width, height, radius, bottom_row);
                // SAFETY: validated inputs above.
                unsafe { paint_runs(backend, (x, y), bottom_row, runs.as_slice(), color)? };
            }
        }
        Ok(())
    })
}

/// Paints one run list repeated over `height` consecutive rows starting at `row`: one rect per
/// run instead of one rect per run per row. `clip` cuts the span vertically and each run
/// horizontally exactly as the per-row loop did.
///
/// # Safety
///
/// Same contract as `fill_box`; `backend` holds live Xlib/XRender handles.
unsafe fn paint_span(
    backend: &mut XRenderBackend,
    (x, y): (i32, i32),
    row: u32,
    height: u32,
    runs: &[Run],
    clip: Option<Rect>,
    color: Color,
) -> Result<(), String> {
    let top = y.saturating_add(row as i32);
    let mut py = top;
    let mut visible_height = height;
    if let Some(clip) = clip {
        let clip_top = clip.y.ceil() as i32;
        let clip_bottom = (clip.y + clip.height).floor() as i32;
        let bottom = top.saturating_add(height as i32);
        py = py.max(clip_top);
        let visible_bottom = bottom.min(clip_bottom);
        if visible_bottom <= py {
            return Ok(());
        }
        visible_height = (visible_bottom - py) as u32;
    }
    for &(start, len, coverage) in runs {
        let run_color = scaled(color, coverage);
        if let Some(clip) = clip {
            let Some((left, visible)) = clipped_run(x + start as i32, len, clip) else {
                continue;
            };
            // SAFETY: clipping a run only reduces the destination region.
            unsafe { fill_box(backend, left, py, visible, visible_height, run_color)? };
        } else {
            // SAFETY: validated inputs above.
            unsafe {
                fill_box(
                    backend,
                    x + start as i32,
                    py,
                    len,
                    visible_height,
                    run_color,
                )?
            };
        }
    }
    Ok(())
}

/// Anti-aliased rounded-rect stroke for the XRender backend.
///
/// # Safety
///
/// `backend` must hold live Xlib/XRender handles for its display.
pub(crate) unsafe fn stroke_rounded_rect(
    backend: &mut XRenderBackend,
    rect: Rect,
    radius: f32,
    stroke_width: f32,
    color: Color,
) -> Result<(), String> {
    unsafe { stroke_rounded_rect_clipped(backend, rect, radius, stroke_width, color, None) }
}

/// A clipped AA border keeps its original geometry and rejects only pixels outside the clip.
/// The clip bounds come from the same retained paint-stack intersection as all other commands.
pub(crate) unsafe fn stroke_rounded_rect_clipped(
    backend: &mut XRenderBackend,
    rect: Rect,
    radius: f32,
    stroke_width: f32,
    color: Color,
    clip: Option<Rect>,
) -> Result<(), String> {
    let (x, y, width, height) = raster_rect(rect);
    if width == 0 || height == 0 || color.a == 0 {
        return Ok(());
    }
    let thickness = stroke_width.round().clamp(1.0, 8.0) as u32;
    let thickness = thickness.min(width / 2).min(height / 2).max(1);
    let radius =
        crate::native::rounded::clamp_radius(width, height, radius.round().max(0.0) as u32);

    // Rows in the straight middle of a rounded rect share one run list. Painting them row by
    // row issued one XRender request per run per row; equal consecutive rows merge into a
    // single rect of the span, which is pixel-equal (same x, width, color, adjacent rows).
    // The two run lists come from a thread-local scratch pair, so a stroke allocates nothing
    // per frame. They are taken out for the duration of the call and put back at the end; a
    // re-entrant stroke just finds empty scratch (reuse is lost, correctness is not).
    STROKE_RUNS.with(|scratch| {
        let (mut current, mut next) = std::mem::take(&mut *scratch.borrow_mut());
        current.clear();
        next.clear();
        let mut paint = || -> Result<(), String> {
            stroke_row_runs_into(&mut current, width, height, radius, thickness, 0);
            let mut span_start = 0u32;
            for row in 1..height {
                stroke_row_runs_into(&mut next, width, height, radius, thickness, row);
                if next != current {
                    // SAFETY: validated inputs above.
                    unsafe {
                        paint_span(
                            backend,
                            (x, y),
                            span_start,
                            row - span_start,
                            &current,
                            clip,
                            color,
                        )?
                    };
                    std::mem::swap(&mut current, &mut next);
                    span_start = row;
                }
            }
            // SAFETY: validated inputs above.
            unsafe {
                paint_span(
                    backend,
                    (x, y),
                    span_start,
                    height - span_start,
                    &current,
                    clip,
                    color,
                )
            }
        };
        let result = paint();
        *scratch.borrow_mut() = (current, next);
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_rows_and_columns_share_the_same_pixel_edge_at_fractional_scales() {
        for scale in [1.0, 1.1, 1.25, 1.5, 1.75] {
            for index in 0..100 {
                let cell = 14.0 * scale;
                let start = index as f32 * cell;
                let rect = Rect {
                    x: start,
                    y: start,
                    width: cell,
                    height: cell,
                };
                let next = Rect {
                    x: (index + 1) as f32 * cell,
                    y: (index + 1) as f32 * cell,
                    ..rect
                };
                let (x, y, width, height) = raster_rect(rect);
                let (next_x, next_y, _, _) = raster_rect(next);
                assert_eq!(x + width as i32, next_x, "column {index}, scale {scale}");
                assert_eq!(y + height as i32, next_y, "row {index}, scale {scale}");
            }
        }
    }

    #[test]
    fn raster_rect_preserves_empty_rectangles() {
        let rect = Rect {
            x: 2.2,
            y: 4.2,
            width: 0.0,
            height: 0.0,
        };
        assert_eq!(raster_rect(rect), (2, 4, 0, 0));
    }

    fn all_runs(width: u32, height: u32, radius: u32) -> Vec<Vec<Run>> {
        (0..height)
            .map(|row| fill_row_runs(width, height, radius, row))
            .collect()
    }

    #[test]
    fn floating_panel_round_fill_and_stroke_have_partial_edge_coverage() {
        let filled = all_runs(280, 44, 15);
        let stroked: Vec<_> = (0..44)
            .map(|row| stroke_row_runs(280, 44, 15, 1, row))
            .collect();
        for rows in [&filled, &stroked] {
            assert!(
                rows.iter().flatten().any(|run| run.2 > 0.0 && run.2 < 1.0),
                "antialiased corners must retain fractional coverage"
            );
        }
        assert_eq!(filled[22], vec![(0, 280, 1.0)]);
        assert!(
            filled[0]
                .iter()
                .all(|(x, w, _)| x.saturating_add(*w) <= 280)
        );
        assert!(stroked[22].iter().all(|(_, len, _)| *len <= 2));
    }

    #[test]
    fn corner_boundary_is_partial_and_bounded() {
        let rows = all_runs(22, 22, 9);
        let mut partial = 0;
        for runs in &rows {
            for &(_, len, coverage) in runs {
                assert!(len > 0);
                assert!(coverage > 0.0 && coverage <= 1.0, "coverage {coverage}");
                if coverage < 1.0 {
                    partial += 1;
                }
            }
        }
        assert!(
            partial > 0,
            "22x22 r=9 knob must have anti-aliased edge pixels"
        );
    }

    #[test]
    fn left_edge_coverage_is_monotonic_toward_center() {
        // Moving from the top row toward the middle, the arc recedes, so each
        // left-edge column can only gain coverage.
        for col in 0..9 {
            let mut previous = 0.0_f32;
            for row in 0..9 {
                let alpha = left_alpha(corner_edges(22, 9, row), col);
                assert!(alpha + 1e-6 >= previous, "col {col} row {row}");
                previous = alpha;
            }
        }
    }

    #[test]
    fn corners_are_symmetric_across_quadrants() {
        let rows = all_runs(22, 22, 9);
        for runs in rows.iter().take(9) {
            // Left/right mirror: each run has a counterpart at the mirrored x.
            for &(start, len, coverage) in runs {
                assert!(
                    runs.contains(&(22 - start - len, len, coverage)),
                    "mirror of {start}+{len}"
                );
            }
        }
        for row in 0..11 {
            assert_eq!(rows[row], rows[21 - row], "top/bottom mirror at row {row}");
        }
    }

    #[test]
    fn interior_and_square_rows_are_unchanged() {
        // Middle rows and radius 0 stay one full-width opaque run.
        assert_eq!(fill_row_runs(22, 22, 9, 11), vec![(0, 22, 1.0)]);
        assert_eq!(fill_row_runs(22, 22, 0, 0), vec![(0, 22, 1.0)]);
        // A corner row keeps a fully covered interior run.
        let top = fill_row_runs(22, 22, 9, 0);
        assert!(
            top.iter()
                .any(|&(start, len, c)| c == 1.0 && start <= 11 && start + len >= 11)
        );
    }

    #[test]
    fn three_px_indicator_gets_anti_aliased_corners() {
        // 28x3 radius-1 pill (the taskbar running line): top and bottom rows trim the end
        // pixel to partial coverage; the middle row and the interior stay fully opaque.
        let top = fill_row_runs(28, 3, 1, 0);
        assert_eq!(top.first().map(|r| r.0), Some(0));
        assert!(top[0].2 > 0.0 && top[0].2 < 1.0, "corner coverage {top:?}");
        assert!(
            top.iter()
                .any(|&(start, len, c)| c == 1.0 && start <= 14 && start + len > 14),
            "interior not fully covered {top:?}"
        );
        assert_eq!(fill_row_runs(28, 3, 1, 1), vec![(0, 28, 1.0)]);
    }

    #[test]
    fn pill_radius_clamps_to_half_extent() {
        // The caller clamps radius to min(width, height) / 2, so a 999px pill is a circle.
        let rows = all_runs(40, 22, 11);
        let top_coverage: f32 = rows[0].iter().map(|&(_, len, c)| len as f32 * c).sum();
        assert!(top_coverage < 40.0 && top_coverage > 0.0);
    }

    #[test]
    fn stroke_ring_is_anti_aliased_and_interior_empty() {
        let middle = stroke_row_runs(22, 22, 9, 1, 11);
        assert_eq!(middle, vec![(0, 1, 1.0), (21, 1, 1.0)]);
        let corner = stroke_row_runs(22, 22, 9, 1, 0);
        assert!(corner.iter().any(|&(_, _, c)| c < 1.0));
        assert!(corner.iter().all(|&(_, _, c)| c > 0.0 && c <= 1.0));
    }

    #[test]
    fn scaled_color_keeps_full_coverage_and_scales_alpha() {
        let color = Color {
            r: 1,
            g: 2,
            b: 3,
            a: 200,
        };
        assert_eq!(scaled(color, 1.0), color);
        assert_eq!(scaled(color, 0.5).a, 100);
    }
}

#[cfg(test)]
mod clipped_arc_tests {
    use super::*;
    #[test]
    fn clipped_runs_preserve_partial_corner_coverage() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 12.0,
            height: 12.0,
        };
        let runs = stroke_row_runs(12, 12, 5, 1, 0);
        assert!(runs.iter().any(|&(_, _, alpha)| alpha < 1.0 && alpha > 0.0));
        assert!(
            runs.iter()
                .any(|&(x, len, _)| clipped_run(x as i32, len, rect).is_some())
        );
        let right = Rect {
            x: 5.0,
            y: 0.0,
            width: 2.0,
            height: 12.0,
        };
        assert!(
            runs.iter()
                .any(|&(x, len, _)| clipped_run(x as i32, len, right).is_some())
        );
        let outside = Rect {
            x: 20.0,
            y: 0.0,
            width: 2.0,
            height: 12.0,
        };
        assert!(
            runs.iter()
                .all(|&(x, len, _)| clipped_run(x as i32, len, outside).is_none())
        );
    }
}
