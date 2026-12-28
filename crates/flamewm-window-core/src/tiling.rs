//! Pure auto-tiling layouts.
//!
//! Every function maps a work area and a window count to a list of [`Rect`] tiles; no server,
//! display, or backend state is read or mutated. Tiles are emitted in window order: the result
//! always has exactly `n` entries (for `n > 0`), and index `i` is the tile of window `i`. A slot
//! too thin for the gap keeps its un-inset rect instead of being dropped, so no later window
//! shifts onto another window's tile. A slot with no area at all stays zero-sized; callers check
//! [`Rect::is_valid`] before placing a window.
//!
//! With `gap == 0` the tiles form an exact partition of `work_area`: they never overlap and their
//! combined area equals the work area. With `gap > 0` the same partition is inset so that every
//! shared edge is separated by exactly `gap` pixels and the outer edge is inset by `gap` as well
//! (the same convention as [`crate::apply_window_margin`]).

use flamewm_api::Rect;

use crate::inset_tile;

/// Insets one slot by `gap`. A slot too thin for the gap keeps its un-inset rect, so every slot
/// still yields a tile and the caller's window order never shifts.
fn inset_slot(slot: Rect, work_area: Rect, gap: i32) -> Rect {
    inset_tile(slot, work_area, gap).unwrap_or(slot)
}

/// Split `rect` into `count` horizontal bands (stacked top to bottom) with exact integer
/// coverage: remainder pixels are given to the first rows.
fn split_rows(rect: Rect, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let count_i = count as i32;
    let base = rect.height / count_i;
    let rem = rect.height % count_i;
    let mut y = rect.y;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let height = base + i32::from(i < rem as usize);
        out.push(Rect::new(rect.x, y, rect.width, height));
        y += height;
    }
    out
}

/// Split `rect` into `count` vertical bands (side by side, left to right) with exact integer
/// coverage: remainder pixels are given to the first columns.
fn split_cols(rect: Rect, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let count_i = count as i32;
    let base = rect.width / count_i;
    let rem = rect.width % count_i;
    let mut x = rect.x;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let width = base + i32::from(i < rem as usize);
        out.push(Rect::new(x, rect.y, width, rect.height));
        x += width;
    }
    out
}

/// Fraction of `extent` taken by the first half of a dwindle split, clamped so neither side is
/// negative and the two halves always sum back to `extent`.
fn split_extent(extent: i32, ratio: f32) -> i32 {
    let first = (extent as f32 * ratio).round() as i32;
    first.clamp(0, extent)
}

/// Master-stack layout: up to `master_count` masters occupy a left column of width
/// `master_factor * work_area.width`; the remaining windows stack in the right column. Each
/// column is divided into equal-height bands. `master_factor` is clamped to `[0.0, 1.0]` and
/// `master_count` to `[0, n]`.
#[must_use]
pub fn master_stack(
    work_area: Rect,
    n: usize,
    master_count: usize,
    master_factor: f32,
    gap: i32,
) -> Vec<Rect> {
    if n == 0 || !work_area.is_valid() {
        return Vec::new();
    }
    let masters = master_count.min(n);
    let stack = n - masters;
    // `f32::clamp` passes NaN through and a NaN cast to `i32` is 0, which would collapse the
    // master column, so a NaN factor takes the default instead.
    let factor = if master_factor.is_nan() {
        DEFAULT_MASTER_FACTOR
    } else {
        master_factor.clamp(0.0, 1.0)
    };
    let master_w = if stack == 0 {
        work_area.width
    } else if masters == 0 {
        0
    } else {
        ((work_area.width as f32) * factor)
            .round()
            .clamp(0.0, work_area.width as f32) as i32
    };

    let mut tiles = Vec::with_capacity(n);
    if masters > 0 {
        let area = Rect::new(work_area.x, work_area.y, master_w, work_area.height);
        tiles.extend(split_rows(area, masters));
    }
    if stack > 0 {
        let area = Rect::new(
            work_area.x.saturating_add(master_w),
            work_area.y,
            work_area.width - master_w,
            work_area.height,
        );
        tiles.extend(split_rows(area, stack));
    }
    tiles
        .into_iter()
        .map(|tile| inset_slot(tile, work_area, gap))
        .collect()
}

/// Columns layout: `column_count` equal-width columns (clamped to `[1, n]`), each split into
/// equal-height bands. Windows fill columns left to right, top to bottom; the extra windows of an
/// uneven division go to the leftmost columns so every column stays fully occupied.
#[must_use]
pub fn columns(work_area: Rect, n: usize, column_count: usize, gap: i32) -> Vec<Rect> {
    if n == 0 || !work_area.is_valid() {
        return Vec::new();
    }
    let cols = column_count.clamp(1, n);
    let base = n / cols;
    let rem = n % cols;
    let mut tiles = Vec::with_capacity(n);
    for (i, col) in split_cols(work_area, cols).into_iter().enumerate() {
        let count = base + usize::from(i < rem);
        tiles.extend(split_rows(col, count));
    }
    tiles
        .into_iter()
        .map(|tile| inset_slot(tile, work_area, gap))
        .collect()
}

/// Monocle layout: one maximized window is visible at a time and the rest are stacked directly
/// behind it, so all `n` tiles share the same geometry (the work area inset by `gap` on every
/// side). Overlap is intentional here; there is no master/stack or grid partition.
#[must_use]
pub fn monocle(work_area: Rect, n: usize, gap: i32) -> Vec<Rect> {
    if n == 0 || !work_area.is_valid() {
        return Vec::new();
    }
    let full = inset_slot(work_area, work_area, gap);
    vec![full; n]
}

/// Dwindle layout: a deterministic binary-space spiral. Starting from the whole work area, each
/// split alternates between a vertical and a horizontal cut at `split_ratio` (clamped to
/// `[0.05, 0.95]`), peeling off one tile and recursing into the remainder. The last window takes
/// the final remainder.
#[must_use]
pub fn dwindle(work_area: Rect, n: usize, split_ratio: f32, gap: i32) -> Vec<Rect> {
    if n == 0 || !work_area.is_valid() {
        return Vec::new();
    }
    // NaN would survive `clamp` and cast to a zero-width first tile, so it takes the default.
    let ratio = if split_ratio.is_nan() {
        DEFAULT_DWINDLE_RATIO
    } else {
        split_ratio.clamp(0.05, 0.95)
    };
    let mut tiles = Vec::with_capacity(n);
    let mut current = work_area;
    let mut vertical = true;
    for _ in 0..n - 1 {
        let (first, rest) = if vertical {
            let w = split_extent(current.width, ratio);
            (
                Rect::new(current.x, current.y, w, current.height),
                Rect::new(
                    current.x.saturating_add(w),
                    current.y,
                    current.width - w,
                    current.height,
                ),
            )
        } else {
            let h = split_extent(current.height, ratio);
            (
                Rect::new(current.x, current.y, current.width, h),
                Rect::new(
                    current.x,
                    current.y.saturating_add(h),
                    current.width,
                    current.height - h,
                ),
            )
        };
        tiles.push(first);
        current = rest;
        vertical = !vertical;
    }
    tiles.push(current);
    tiles
        .into_iter()
        .map(|tile| inset_slot(tile, work_area, gap))
        .collect()
}

/// Automatic layout a workspace applies to its windows. `Floating` tiles nothing: windows keep
/// the rects they were placed at, so existing users see no change by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Floating,
    MasterStack,
    Columns(usize),
    Monocle,
    Dwindle,
}

/// Master windows `MasterStack` uses: one master on the left, the rest stacked on the right.
pub const DEFAULT_MASTER_COUNT: usize = 1;
/// Share of the work area the master column takes in `MasterStack`.
pub const DEFAULT_MASTER_FACTOR: f32 = 0.5;
/// Split ratio `Dwindle` uses at every step.
pub const DEFAULT_DWINDLE_RATIO: f32 = 0.5;

/// Tiles for `n` windows under `layout`, in window order. `None` for [`Layout::Floating`], which
/// places nothing, so the caller keeps the windows' own rects.
#[must_use]
pub fn tile(layout: Layout, work_area: Rect, n: usize, gap: i32) -> Option<Vec<Rect>> {
    match layout {
        Layout::Floating => None,
        Layout::MasterStack => Some(master_stack(
            work_area,
            n,
            DEFAULT_MASTER_COUNT,
            DEFAULT_MASTER_FACTOR,
            gap,
        )),
        Layout::Columns(count) => Some(columns(work_area, n, count, gap)),
        Layout::Monocle => Some(monocle(work_area, n, gap)),
        Layout::Dwindle => Some(dwindle(work_area, n, DEFAULT_DWINDLE_RATIO, gap)),
    }
}

/// Layout the tile-workspace action applies. A workspace floats until that action runs.
pub const WORKSPACE_LAYOUT: Layout = Layout::MasterStack;

/// Un-margined tiles for `n` windows under [`WORKSPACE_LAYOUT`] in `work`, in window order. The
/// partition has no gap: a backend applies its window margin to each tile, as it does for a snapped
/// placement, so the margin is never applied twice.
#[must_use]
pub fn workspace_tiles(work: Rect, n: usize) -> Vec<Rect> {
    tile(WORKSPACE_LAYOUT, work, n, 0).unwrap_or_default()
}

/// Area two rectangles share, in pixels. Zero when they do not overlap.
fn overlap_area(a: Rect, b: Rect) -> i64 {
    let w = a.right().min(b.right()) - a.x.max(b.x);
    let h = a.bottom().min(b.bottom()) - a.y.max(b.y);
    if w <= 0 || h <= 0 {
        0
    } else {
        i64::from(w) * i64::from(h)
    }
}

/// The snap target whose canonical rect in `work` best matches `tile`, scored by intersection over
/// union. The match is exact for a tile that is a snap rect, and a stack slot of half height lands
/// on its quarter rather than the whole column. A computed tile is stored under the placement mode
/// it sits closest to, so the shared snap state machine and the floating restore keep working.
/// Ties keep the earlier target in the order: left, right, top, bottom half, then the quarters.
#[must_use]
pub fn nearest_snap_target(tile: Rect, work: Rect) -> crate::SnapTarget {
    use crate::SnapTarget::{
        BottomHalf, BottomLeftQuarter, BottomRightQuarter, LeftHalf, RightHalf, TopHalf,
        TopLeftQuarter, TopRightQuarter,
    };
    let candidates = [
        LeftHalf,
        RightHalf,
        TopHalf,
        BottomHalf,
        TopLeftQuarter,
        TopRightQuarter,
        BottomLeftQuarter,
        BottomRightQuarter,
    ];
    let size = flamewm_api::Size::new(work.width, work.height);
    let tile_area = i64::from(tile.width.max(0)) * i64::from(tile.height.max(0));
    let mut best = LeftHalf;
    let mut best_score = -1.0_f64;
    for target in candidates {
        let canonical = crate::snap_geometry(target, work, size);
        let overlap = overlap_area(tile, canonical);
        let canonical_area = i64::from(canonical.width) * i64::from(canonical.height);
        let union = tile_area + canonical_area - overlap;
        if union <= 0 {
            continue;
        }
        // Equal rationals divide to the same float, so the tie rule above holds exactly.
        let score = overlap as f64 / union as f64;
        if score > best_score {
            best = target;
            best_score = score;
        }
    }
    best
}

/// Maps `tile` from the work area `from` onto `to`, keeping its place relative to the area, so a
/// tile laid out for one work area follows a reflow to another. Each edge maps on its own, so two
/// tiles that share an edge still share it afterwards. An empty `from` or an invalid `to` returns
/// the tile unchanged.
#[must_use]
pub fn rescale_tile(tile: Rect, from: Rect, to: Rect) -> Rect {
    if !from.is_valid() || !to.is_valid() {
        return tile;
    }
    let map = |value: i32, origin: i32, from_len: i32, to_origin: i32, to_len: i32| {
        let offset = i64::from(value) - i64::from(origin);
        let mapped = i64::from(to_origin) + offset * i64::from(to_len) / i64::from(from_len);
        mapped as i32
    };
    let left = map(tile.x, from.x, from.width, to.x, to.width);
    let top = map(tile.y, from.y, from.height, to.y, to.height);
    let right = map(tile.right(), from.x, from.width, to.x, to.width);
    let bottom = map(tile.bottom(), from.y, from.height, to.y, to.height);
    Rect::new(left, top, right - left, bottom - top)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No two tiles share any pixel. Zero-area tiles never intersect.
    fn assert_no_overlap(rects: &[Rect]) {
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(!a.intersects(*b), "tiles overlap: {a:?} and {b:?}");
            }
        }
    }

    /// With `gap == 0` the tiles exactly cover the work area and stay inside it.
    fn assert_fills_area(rects: &[Rect], area: Rect) {
        let covered: i64 = rects
            .iter()
            .map(|r| i64::from(r.width) * i64::from(r.height))
            .sum();
        assert_eq!(
            covered,
            i64::from(area.width) * i64::from(area.height),
            "tiles do not cover {area:?}: {rects:?}"
        );
        for r in rects {
            assert!(
                r.x >= area.x
                    && r.y >= area.y
                    && r.right() <= area.right()
                    && r.bottom() <= area.bottom(),
                "tile {r:?} escapes {area:?}"
            );
        }
    }

    /// With `gap > 0` every tile stays inside the work area inset by `gap`.
    fn assert_inside_inset(rects: &[Rect], area: Rect, gap: i32) {
        for r in rects {
            assert!(
                r.x >= area.x + gap
                    && r.y >= area.y + gap
                    && r.right() <= area.right() - gap
                    && r.bottom() <= area.bottom() - gap,
                "tile {r:?} is not inset by {gap} inside {area:?}"
            );
        }
    }

    // ------------------------------------------------------------------ master_stack

    #[test]
    fn tile_dispatch_insets_four_tiles_per_tiling_layout_and_none_when_floating() {
        let area = Rect::new(0, 0, 800, 600);
        assert_eq!(tile(Layout::Floating, area, 4, 8), None);
        for layout in [Layout::MasterStack, Layout::Columns(2), Layout::Dwindle] {
            let tiles = tile(layout, area, 4, 8).expect("a tiling layout places windows");
            assert_eq!(tiles.len(), 4, "{layout:?}");
            assert_no_overlap(&tiles);
            assert_inside_inset(&tiles, area, 8);
        }
        // Monocle stacks every window on the same inset rect by design, so it has no overlap test.
        let monocle = tile(Layout::Monocle, area, 4, 8).expect("a tiling layout places windows");
        assert_eq!(monocle.len(), 4);
        assert!(monocle.iter().all(|rect| *rect == monocle[0]));
        assert_inside_inset(&monocle, area, 8);
    }

    #[test]
    fn tile_dispatch_zero_gap_fills_the_area_for_each_partitioning_layout() {
        let area = Rect::new(0, 0, 800, 600);
        for layout in [Layout::MasterStack, Layout::Columns(2), Layout::Dwindle] {
            let tiles = tile(layout, area, 4, 0).expect("a tiling layout places windows");
            assert_no_overlap(&tiles);
            assert_fills_area(&tiles, area);
        }
    }

    #[test]
    fn master_stack_zero_gap_never_overlaps_and_fills_area() {
        let area = Rect::new(40, 24, 1920, 1080);
        for n in 1..=10 {
            for masters in 0..=n + 1 {
                for factor in [0.2_f32, 0.5, 0.55, 0.8] {
                    let tiles = master_stack(area, n, masters, factor, 0);
                    assert_eq!(tiles.len(), n, "n={n} masters={masters} factor={factor}");
                    assert_no_overlap(&tiles);
                    assert_fills_area(&tiles, area);
                }
            }
        }
    }

    #[test]
    fn master_stack_exact_half_split_rects() {
        let area = Rect::new(0, 0, 1000, 500);
        let tiles = master_stack(area, 2, 1, 0.5, 0);
        assert_eq!(
            tiles,
            vec![Rect::new(0, 0, 500, 500), Rect::new(500, 0, 500, 500)]
        );
    }

    #[test]
    fn master_stack_two_masters_three_stack_exact_rects() {
        let area = Rect::new(0, 0, 1000, 600);
        let tiles = master_stack(area, 5, 2, 0.5, 0);
        assert_eq!(
            tiles,
            vec![
                Rect::new(0, 0, 500, 300),
                Rect::new(0, 300, 500, 300),
                Rect::new(500, 0, 500, 200),
                Rect::new(500, 200, 500, 200),
                Rect::new(500, 400, 500, 200),
            ]
        );
    }

    #[test]
    fn master_stack_gaps_are_uniform_between_and_around_tiles() {
        let area = Rect::new(0, 0, 1000, 600);
        let tiles = master_stack(area, 2, 1, 0.5, 10);
        assert_eq!(
            tiles,
            vec![Rect::new(10, 10, 485, 580), Rect::new(505, 10, 485, 580)]
        );
        assert_eq!(tiles[1].x - tiles[0].right(), 10);
        assert_no_overlap(&tiles);
        assert_inside_inset(&tiles, area, 10);
    }

    #[test]
    fn master_stack_handles_degenerate_counts_and_factors() {
        let area = Rect::new(0, 0, 101, 51);
        assert_eq!(master_stack(area, 0, 1, 0.5, 0), []);
        // master_count beyond n means every window is a master (full-width stack of rows).
        let all_masters = master_stack(area, 3, 9, 0.5, 0);
        assert_eq!(all_masters.len(), 3);
        assert!(all_masters.iter().all(|r| r.width == area.width));
        assert_no_overlap(&all_masters);
        assert_fills_area(&all_masters, area);
        // master_count == 0 means every window is a stack window.
        let all_stack = master_stack(area, 3, 0, 0.5, 0);
        assert_eq!(all_stack.len(), 3);
        assert!(all_stack.iter().all(|r| r.width == area.width));
        assert_fills_area(&all_stack, area);
        // Factors outside [0, 1] are clamped and still cover the area.
        let clamped = master_stack(area, 2, 1, 5.0, 0);
        assert_no_overlap(&clamped);
        assert_fills_area(&clamped, area);
    }

    #[test]
    fn master_stack_respects_negative_origins_and_odd_remainders() {
        let area = Rect::new(-1920, 30, 1001, 701);
        let tiles = master_stack(area, 4, 1, 0.55, 0);
        assert_eq!(tiles.len(), 4);
        assert_no_overlap(&tiles);
        assert_fills_area(&tiles, area);
        let stack_height: i32 = tiles[1..].iter().map(|r| r.height).sum();
        assert_eq!(stack_height, area.height, "stack rows tile the full height");
    }

    // ------------------------------------------------------------------------ columns

    #[test]
    fn columns_zero_gap_never_overlaps_and_fills_area() {
        let area = Rect::new(0, 0, 1920, 1080);
        for n in 1..=12 {
            for cols in 1..=n + 2 {
                let tiles = columns(area, n, cols, 0);
                assert_eq!(tiles.len(), n, "n={n} cols={cols}");
                assert_no_overlap(&tiles);
                assert_fills_area(&tiles, area);
            }
        }
    }

    #[test]
    fn columns_even_grid_exact_rects() {
        let area = Rect::new(0, 0, 900, 600);
        let tiles = columns(area, 6, 3, 0);
        assert_eq!(
            tiles,
            vec![
                Rect::new(0, 0, 300, 300),
                Rect::new(0, 300, 300, 300),
                Rect::new(300, 0, 300, 300),
                Rect::new(300, 300, 300, 300),
                Rect::new(600, 0, 300, 300),
                Rect::new(600, 300, 300, 300),
            ]
        );
    }

    #[test]
    fn columns_uneven_counts_fill_every_column() {
        let area = Rect::new(0, 0, 900, 600);
        let tiles = columns(area, 5, 3, 0);
        assert_eq!(
            tiles,
            vec![
                Rect::new(0, 0, 300, 300),
                Rect::new(0, 300, 300, 300),
                Rect::new(300, 0, 300, 300),
                Rect::new(300, 300, 300, 300),
                Rect::new(600, 0, 300, 600),
            ]
        );
    }

    #[test]
    fn columns_gaps_are_uniform_between_and_around_tiles() {
        let area = Rect::new(0, 0, 600, 400);
        let tiles = columns(area, 4, 2, 8);
        assert_eq!(
            tiles,
            vec![
                Rect::new(8, 8, 288, 188),
                Rect::new(8, 204, 288, 188),
                Rect::new(304, 8, 288, 188),
                Rect::new(304, 204, 288, 188),
            ]
        );
        assert_eq!(tiles[2].x - tiles[0].right(), 8); // the shared vertical edge is exactly the gap
        assert_no_overlap(&tiles);
        assert_inside_inset(&tiles, area, 8);
    }

    #[test]
    fn columns_clamps_column_count_and_empty_input() {
        let area = Rect::new(0, 0, 100, 100);
        assert_eq!(columns(area, 0, 3, 0), []);
        // More columns than windows degenerates to one window per column.
        let wide = columns(area, 2, 7, 0);
        assert_eq!(wide.len(), 2);
        assert_eq!(wide[0], Rect::new(0, 0, 50, 100));
        assert_eq!(wide[1], Rect::new(50, 0, 50, 100));
        // A zero column count is clamped to one.
        let single = columns(area, 3, 0, 0);
        assert_eq!(single.len(), 3);
        assert!(single.iter().all(|r| r.width == area.width));
        assert_fills_area(&single, area);
    }

    // ------------------------------------------------------------------------ monocle

    #[test]
    fn monocle_stacks_every_window_over_the_full_area() {
        let area = Rect::new(0, 0, 1280, 720);
        let tiles = monocle(area, 4, 0);
        assert_eq!(tiles, vec![area; 4]);
    }

    #[test]
    fn monocle_gap_insets_every_window_uniformly() {
        let area = Rect::new(10, 20, 1280, 720);
        let tiles = monocle(area, 3, 6);
        let expected = Rect::new(16, 26, 1268, 708);
        assert_eq!(tiles, vec![expected; 3]);
        assert_inside_inset(&tiles, area, 6);
    }

    #[test]
    fn monocle_zero_windows_is_empty() {
        assert_eq!(monocle(Rect::new(0, 0, 100, 100), 0, 0), []);
    }

    // ------------------------------------------------------------------------ dwindle

    #[test]
    fn dwindle_zero_gap_never_overlaps_and_fills_area() {
        let area = Rect::new(0, 0, 1920, 1080);
        for n in 1..=16 {
            for ratio in [0.3_f32, 0.5, 0.7] {
                let tiles = dwindle(area, n, ratio, 0);
                assert_eq!(tiles.len(), n, "n={n} ratio={ratio}");
                assert_no_overlap(&tiles);
                assert_fills_area(&tiles, area);
            }
        }
    }

    #[test]
    fn dwindle_two_windows_are_vertical_halves() {
        let area = Rect::new(0, 0, 1000, 400);
        let tiles = dwindle(area, 2, 0.5, 0);
        assert_eq!(
            tiles,
            vec![Rect::new(0, 0, 500, 400), Rect::new(500, 0, 500, 400)]
        );
    }

    #[test]
    fn dwindle_three_windows_form_the_classic_spiral() {
        let area = Rect::new(0, 0, 400, 400);
        let tiles = dwindle(area, 3, 0.5, 0);
        assert_eq!(
            tiles,
            vec![
                Rect::new(0, 0, 200, 400),
                Rect::new(200, 0, 200, 200),
                Rect::new(200, 200, 200, 200),
            ]
        );
    }

    #[test]
    fn dwindle_honors_a_biased_split_ratio() {
        let area = Rect::new(0, 0, 1000, 1000);
        let tiles = dwindle(area, 2, 0.6, 0);
        assert_eq!(
            tiles,
            vec![Rect::new(0, 0, 600, 1000), Rect::new(600, 0, 400, 1000)]
        );
    }

    #[test]
    fn dwindle_gaps_are_uniform_and_do_not_overlap() {
        let area = Rect::new(0, 0, 400, 400);
        let tiles = dwindle(area, 4, 0.5, 2);
        assert_eq!(tiles.len(), 4);
        assert_no_overlap(&tiles);
        assert_inside_inset(&tiles, area, 2);
        // Shared edge between the first (left) tile and its neighbour is exactly the gap.
        assert_eq!(tiles[1].x - tiles[0].right(), 2);
    }

    #[test]
    fn dwindle_clamps_ratio_and_empty_input() {
        let area = Rect::new(0, 0, 200, 200);
        assert_eq!(dwindle(area, 0, 0.5, 0), []);
        for ratio in [-1.0_f32, 0.0, 1.0, 50.0] {
            let tiles = dwindle(area, 3, ratio, 0);
            assert_eq!(tiles.len(), 3);
            assert_no_overlap(&tiles);
            assert_fills_area(&tiles, area);
        }
    }

    /// Every tile lies inside `area`. Zero-sized tiles are included: they must not escape either.
    fn assert_within(rects: &[Rect], area: Rect) {
        for r in rects {
            assert!(
                r.x >= area.x
                    && r.y >= area.y
                    && r.right() <= area.right()
                    && r.bottom() <= area.bottom(),
                "tile {r:?} escapes {area:?}"
            );
        }
    }

    #[test]
    fn every_layout_returns_one_tile_per_window_for_any_gap() {
        // Property-style sweep: the tile count never drifts from the window count, tiles stay in
        // the area, and the partitioning layouts never overlap, whatever the gap or the area.
        let areas = [
            Rect::new(0, 0, 1920, 1080),
            Rect::new(-40, 24, 333, 101),
            Rect::new(0, 0, 30, 30),
        ];
        let layouts = [
            Layout::MasterStack,
            Layout::Columns(1),
            Layout::Columns(3),
            Layout::Monocle,
            Layout::Dwindle,
        ];
        for area in areas {
            for layout in layouts {
                for gap in [0, 1, 2, 7, 8, 40] {
                    for n in 0..=12 {
                        let tiles =
                            tile(layout, area, n, gap).expect("a tiling layout places windows");
                        assert_eq!(tiles.len(), n, "{layout:?} area={area:?} gap={gap} n={n}");
                        assert_within(&tiles, area);
                        if layout != Layout::Monocle {
                            assert_no_overlap(&tiles);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn degenerate_gap_keeps_each_window_on_its_own_slot() {
        // A 10x10 area with an 8 px gap has no room for an inset tile. Each slot keeps its
        // un-inset rect, so the window order holds and the slots still partition the area.
        let area = Rect::new(0, 0, 10, 10);
        assert_eq!(monocle(area, 3, 8), vec![area; 3]);
        assert_eq!(
            columns(area, 2, 2, 8),
            vec![Rect::new(0, 0, 5, 10), Rect::new(5, 0, 5, 10)]
        );
    }

    #[test]
    fn nan_factors_fall_back_to_the_defaults() {
        let area = Rect::new(0, 0, 1000, 600);
        assert_eq!(
            master_stack(area, 3, 1, f32::NAN, 0),
            master_stack(area, 3, 1, DEFAULT_MASTER_FACTOR, 0)
        );
        assert_eq!(
            dwindle(area, 3, f32::NAN, 0),
            dwindle(area, 3, DEFAULT_DWINDLE_RATIO, 0)
        );
    }

    #[test]
    fn workspace_tiles_partition_the_area_for_every_window_count() {
        let area = Rect::new(-12, 30, 1281, 801);
        for n in 1..=8 {
            let tiles = workspace_tiles(area, n);
            assert_eq!(tiles.len(), n, "n={n}");
            assert_no_overlap(&tiles);
            assert_fills_area(&tiles, area);
        }
        assert!(workspace_tiles(area, 0).is_empty());
        assert!(workspace_tiles(Rect::new(0, 0, 0, 10), 3).is_empty());
    }

    #[test]
    fn workspace_layout_is_a_master_on_the_left_and_a_stack_on_the_right() {
        let area = Rect::new(0, 0, 800, 600);
        assert_eq!(WORKSPACE_LAYOUT, Layout::MasterStack);
        assert_eq!(
            workspace_tiles(area, 3),
            vec![
                Rect::new(0, 0, 400, 600),
                Rect::new(400, 0, 400, 300),
                Rect::new(400, 300, 400, 300),
            ]
        );
    }

    #[test]
    fn nearest_snap_target_maps_each_canonical_snap_rect_to_itself() {
        use crate::SnapTarget::{
            BottomHalf, BottomLeftQuarter, BottomRightQuarter, LeftHalf, RightHalf, TopHalf,
            TopLeftQuarter, TopRightQuarter,
        };
        let work = Rect::new(3, 5, 1281, 801);
        for target in [
            LeftHalf,
            RightHalf,
            TopHalf,
            BottomHalf,
            TopLeftQuarter,
            TopRightQuarter,
            BottomLeftQuarter,
            BottomRightQuarter,
        ] {
            let tile = crate::snap_geometry(
                target,
                work,
                flamewm_api::Size::new(work.width, work.height),
            );
            assert_eq!(nearest_snap_target(tile, work), target, "{target:?}");
        }
    }

    #[test]
    fn nearest_snap_target_places_master_and_stack_quarters_on_their_snap_targets() {
        use crate::SnapTarget::{BottomRightQuarter, LeftHalf, TopRightQuarter};
        let area = Rect::new(0, 0, 800, 600);
        let tiles = workspace_tiles(area, 3);
        assert_eq!(nearest_snap_target(tiles[0], area), LeftHalf);
        assert_eq!(nearest_snap_target(tiles[1], area), TopRightQuarter);
        assert_eq!(nearest_snap_target(tiles[2], area), BottomRightQuarter);
    }

    #[test]
    fn nearest_snap_target_of_a_third_row_is_the_right_half() {
        // Middle third of the right column: the right half holds all of it (IoU 1/3), while each
        // quarter holds only a third of it (IoU 1/4), so the half wins.
        let area = Rect::new(0, 0, 800, 600);
        let middle_third = Rect::new(400, 200, 400, 200);
        assert_eq!(
            nearest_snap_target(middle_third, area),
            crate::SnapTarget::RightHalf
        );
    }

    #[test]
    fn rescale_tile_is_the_identity_on_the_same_area() {
        let area = Rect::new(-40, 24, 333, 101);
        let tile = Rect::new(-40, 24, 166, 101);
        assert_eq!(rescale_tile(tile, area, area), tile);
    }

    #[test]
    fn rescale_tile_follows_a_resized_and_moved_work_area() {
        let tile = Rect::new(10, 20, 30, 40);
        assert_eq!(
            rescale_tile(tile, Rect::new(0, 0, 100, 100), Rect::new(0, 0, 200, 200)),
            Rect::new(20, 40, 60, 80)
        );
        assert_eq!(
            rescale_tile(tile, Rect::new(0, 0, 100, 100), Rect::new(50, 50, 100, 100)),
            Rect::new(60, 70, 30, 40)
        );
        // An empty source area leaves the tile alone rather than dividing by zero.
        assert_eq!(
            rescale_tile(tile, Rect::new(0, 0, 0, 100), Rect::new(0, 0, 200, 200)),
            tile
        );
    }

    #[test]
    fn rescale_tile_keeps_shared_edges_shared() {
        let from = Rect::new(0, 0, 1000, 600);
        let to = Rect::new(7, 3, 1333, 777);
        let (a, b) = (
            Rect::new(0, 0, 333, 600),
            Rect::new(333, 0, 667, 600),
        );
        let (a, b) = (rescale_tile(a, from, to), rescale_tile(b, from, to));
        assert_eq!(a.right(), b.x);
        assert_eq!(a.x, to.x);
        assert_eq!(b.right(), to.right());
    }
}
