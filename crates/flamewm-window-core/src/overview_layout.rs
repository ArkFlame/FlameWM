//! Present Windows overview grid: thumbnail rectangles for the windows of one desktop, plus the
//! hit test and arrow-key neighbour rules that go with them. Pure geometry, no display, shared by
//! both WM backends.
//!
//! The packing follows `KWin`'s expo layout (`.vendor/kwin/src/plugins/private/expolayout.cpp`): each
//! thumbnail keeps its window's aspect ratio, the screen is filled as far as the windows allow, and
//! the best packing is the one with the most total thumbnail area. `KWin` packs by strips and searches
//! the strip width; this uses a uniform grid and searches the column count, which is the same
//! trade-off for the few-window counts a desktop shows.

use flamewm_api::{Point, Rect, Size};

use crate::keyboard_tile::Direction;

/// Space kept between the outermost thumbnails and the screen edge.
pub const SCREEN_MARGIN: i32 = 48;
/// Space between neighbouring thumbnails, horizontally and vertically.
pub const CELL_GAP: i32 = 24;

/// Thumbnail rectangles for windows with content sizes `sizes`, in the order given, inside `screen`.
///
/// Every rectangle keeps its window's aspect ratio (to within one pixel), sits centred in its grid
/// cell, and no two overlap. The column count is the one that gives the largest total thumbnail
/// area; the last row is centred. Returns one rectangle per size, or an empty vector when there are
/// no sizes or no packing fits the screen.
#[must_use]
pub fn grid_layout(sizes: &[Size], screen: Rect) -> Vec<Rect> {
    let count = sizes.len();
    if count == 0 || !screen.is_valid() {
        return Vec::new();
    }
    let inner = inset(screen);

    let mut best: Option<(i64, usize)> = None;
    for cols in 1..=count {
        let Some((cell_w, cell_h)) = cell_size(inner, cols, count.div_ceil(cols)) else {
            continue;
        };
        let area: i64 = sizes
            .iter()
            .map(|size| {
                let (w, h) = thumb_size(*size, cell_w, cell_h);
                i64::from(w) * i64::from(h)
            })
            .sum();
        if best.is_none_or(|(best_area, _)| area > best_area) {
            best = Some((area, cols));
        }
    }
    let Some((_, cols)) = best else {
        return Vec::new();
    };

    let rows = count.div_ceil(cols);
    let Some((cell_w, cell_h)) = cell_size(inner, cols, rows) else {
        return Vec::new();
    };
    // `cell_size` accepted `cols` and `rows`, so both fit in `i32`.
    let used_h = rows as i32 * cell_h + (rows as i32 - 1) * CELL_GAP;
    let top = inner.y + (inner.height - used_h) / 2;

    sizes
        .iter()
        .enumerate()
        .map(|(index, size)| {
            let row = index / cols;
            let col = index % cols;
            let row_count = if row + 1 == rows {
                count - row * cols
            } else {
                cols
            };
            let row_w = row_count as i32 * cell_w + (row_count as i32 - 1) * CELL_GAP;
            let left = inner.x + (inner.width - row_w) / 2;
            let cell_x = left + col as i32 * (cell_w + CELL_GAP);
            let cell_y = top + row as i32 * (cell_h + CELL_GAP);
            let (w, h) = thumb_size(*size, cell_w, cell_h);
            Rect::new(cell_x + (cell_w - w) / 2, cell_y + (cell_h - h) / 2, w, h)
        })
        .collect()
}

/// Index of the thumbnail under `point`, if any. Thumbnails are disjoint, so at most one matches.
#[must_use]
pub fn thumb_at(thumbs: &[Rect], point: Point) -> Option<usize> {
    thumbs.iter().position(|thumb| thumb.contains(point))
}

/// The thumbnail an arrow key moves the highlight to, from thumbnail `from`.
///
/// Candidates must lie strictly beyond `from`'s centre in `dir`. The score is the distance along the
/// direction plus twice the offset across it, so a thumbnail in the same row or column beats a
/// diagonal one. Ties go to the lower index. `None` when nothing lies that way.
#[must_use]
pub fn neighbor(thumbs: &[Rect], from: usize, dir: Direction) -> Option<usize> {
    let (ox, oy) = center(*thumbs.get(from)?);
    thumbs
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != from)
        .filter_map(|(index, thumb)| {
            let (cx, cy) = center(*thumb);
            let (along, across) = match dir {
                Direction::Left => (ox - cx, (cy - oy).abs()),
                Direction::Right => (cx - ox, (cy - oy).abs()),
                Direction::Up => (oy - cy, (cx - ox).abs()),
                Direction::Down => (cy - oy, (cx - ox).abs()),
            };
            (along > 0).then_some((along + 2 * across, index))
        })
        .min()
        .map(|(_, index)| index)
}

/// The screen with [`SCREEN_MARGIN`] taken from each side. A screen too small for the margin keeps
/// no margin rather than producing an empty area.
fn inset(screen: Rect) -> Rect {
    let margin = if screen.width > 2 * SCREEN_MARGIN && screen.height > 2 * SCREEN_MARGIN {
        SCREEN_MARGIN
    } else {
        0
    };
    Rect::new(
        screen.x + margin,
        screen.y + margin,
        screen.width - 2 * margin,
        screen.height - 2 * margin,
    )
}

/// Cell width and height for `cols` by `rows` cells with [`CELL_GAP`] between them, or `None` when
/// a cell would have no pixels or the counts do not fit in `i32`.
fn cell_size(inner: Rect, cols: usize, rows: usize) -> Option<(i32, i32)> {
    let cols = i32::try_from(cols).ok()?;
    let rows = i32::try_from(rows).ok()?;
    let w = (inner.width - CELL_GAP * (cols - 1)) / cols;
    let h = (inner.height - CELL_GAP * (rows - 1)) / rows;
    (w > 0 && h > 0).then_some((w, h))
}

/// The largest size with `size`'s aspect ratio that fits a `cell_w` by `cell_h` cell.
fn thumb_size(size: Size, cell_w: i32, cell_h: i32) -> (i32, i32) {
    let w = f64::from(size.width.max(1));
    let h = f64::from(size.height.max(1));
    let scale = (f64::from(cell_w) / w).min(f64::from(cell_h) / h);
    let tw = ((w * scale).round() as i32).clamp(1, cell_w);
    let th = ((h * scale).round() as i32).clamp(1, cell_h);
    (tw, th)
}

fn center(rect: Rect) -> (i64, i64) {
    (
        i64::from(rect.x) + i64::from(rect.width) / 2,
        i64::from(rect.y) + i64::from(rect.height) / 2,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);

    fn sizes_of(count: usize) -> Vec<Size> {
        // Mixed aspect ratios, so the packing cannot rely on identical windows.
        const SHAPES: [(i32, i32); 4] = [(1920, 1080), (1280, 1024), (800, 600), (1366, 768)];
        (0..count)
            .map(|index| {
                let (w, h) = SHAPES[index % SHAPES.len()];
                Size::new(w, h)
            })
            .collect()
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    fn inside(rect: Rect, screen: Rect) -> bool {
        rect.x >= screen.x
            && rect.y >= screen.y
            && rect.right() <= screen.right()
            && rect.bottom() <= screen.bottom()
    }

    #[test]
    fn counts_1_2_5_9_17_fit_disjoint_inside_the_screen() {
        for count in [1, 2, 5, 9, 17] {
            let sizes = sizes_of(count);
            let thumbs = grid_layout(&sizes, SCREEN);
            assert_eq!(thumbs.len(), count, "count {count}");
            for (index, thumb) in thumbs.iter().enumerate() {
                assert!(
                    thumb.width > 0 && thumb.height > 0,
                    "count {count} index {index}"
                );
                assert!(
                    inside(*thumb, SCREEN),
                    "count {count} index {index}: {thumb:?}"
                );
                for other in &thumbs[index + 1..] {
                    assert!(
                        !overlaps(*thumb, *other),
                        "count {count}: {thumb:?} vs {other:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn thumbnails_keep_their_window_aspect_ratio() {
        let sizes = sizes_of(9);
        for (size, thumb) in sizes.iter().zip(grid_layout(&sizes, SCREEN)) {
            let want = f64::from(size.width) / f64::from(size.height);
            let got = f64::from(thumb.width) / f64::from(thumb.height);
            assert!((got / want - 1.0).abs() < 0.02, "{size:?} -> {thumb:?}");
        }
    }

    #[test]
    fn a_single_window_fills_the_screen_inside_the_margin() {
        let thumbs = grid_layout(&[Size::new(1920, 1080)], SCREEN);
        let [thumb] = thumbs.as_slice() else {
            panic!("one thumbnail expected");
        };
        assert!(thumb.height >= 1080 - 2 * SCREEN_MARGIN - 4, "{thumb:?}");
        assert!(thumb.width <= 1920 - 2 * SCREEN_MARGIN, "{thumb:?}");
    }

    #[test]
    fn empty_input_and_empty_screen_give_nothing() {
        assert_eq!(grid_layout(&[], SCREEN).len(), 0);
        assert_eq!(grid_layout(&sizes_of(3), Rect::new(0, 0, 0, 0)).len(), 0);
    }

    #[test]
    fn the_screen_origin_is_respected() {
        let screen = Rect::new(2560, -200, 1920, 1080);
        let thumbs = grid_layout(&sizes_of(5), screen);
        assert_eq!(thumbs.len(), 5);
        assert!(thumbs.iter().all(|thumb| inside(*thumb, screen)));
    }

    #[test]
    fn thumb_at_hits_only_the_thumbnail_under_the_point() {
        let thumbs = grid_layout(&sizes_of(4), SCREEN);
        for (index, thumb) in thumbs.iter().enumerate() {
            assert_eq!(thumb_at(&thumbs, Point::new(thumb.x, thumb.y)), Some(index));
        }
        assert_eq!(thumb_at(&thumbs, Point::new(0, 0)), None);
    }

    #[test]
    fn arrows_move_along_rows_and_columns_and_stop_at_the_edges() {
        // Two rows: 0 1 / 2, with 2 centred under the gap of the row above.
        let thumbs = [
            Rect::new(0, 0, 100, 100),
            Rect::new(200, 0, 100, 100),
            Rect::new(100, 200, 100, 100),
        ];
        assert_eq!(neighbor(&thumbs, 0, Direction::Right), Some(1));
        assert_eq!(neighbor(&thumbs, 1, Direction::Left), Some(0));
        assert_eq!(neighbor(&thumbs, 0, Direction::Down), Some(2));
        assert_eq!(neighbor(&thumbs, 2, Direction::Up), Some(0));
        assert_eq!(neighbor(&thumbs, 0, Direction::Left), None);
        assert_eq!(neighbor(&thumbs, 1, Direction::Down), Some(2));
        assert_eq!(neighbor(&thumbs, 9, Direction::Right), None);
    }

    #[test]
    fn a_thumbnail_in_the_same_row_beats_a_nearer_diagonal() {
        let thumbs = [
            Rect::new(0, 0, 100, 100),
            Rect::new(300, 0, 100, 100),
            Rect::new(110, 150, 100, 100),
        ];
        assert_eq!(neighbor(&thumbs, 0, Direction::Right), Some(1));
    }
}
