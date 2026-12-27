//! Overview workspace grid geometry. The grid topology is owned by `flamewm_api::workspace`;
//! this module only divides a screen area into one thumbnail cell per workspace.

use flamewm_api::Rect;
use flamewm_api::workspace::{WORKSPACE_ROWS, grid_position, workspace_columns};

/// Thumbnail cells for `count` workspaces laid out in the two-row topology inside `area`.
///
/// Cell `index` is the rectangle at `grid_position(index, count)`. Cells are separated by `gap`
/// pixels. Cell sizes round down, so up to one pixel per column and row is left unused at the
/// right and bottom edges; the grid never overflows `area`.
#[must_use]
pub fn thumbnail_rects(count: usize, area: Rect, gap: i32) -> Vec<Rect> {
    // Intermediate math runs in i64 so a huge `gap` or `area` cannot overflow; cell positions
    // saturate to the i32 range instead of wrapping or panicking.
    let columns = i64::from(workspace_columns(count) as i32);
    let rows = i64::from(WORKSPACE_ROWS as i32);
    let gap = i64::from(gap.max(0));
    let cell_width = ((i64::from(area.width) - gap * (columns - 1)) / columns).max(0);
    let cell_height = ((i64::from(area.height) - gap * (rows - 1)) / rows).max(0);
    (0..count)
        .filter_map(|index| grid_position(index, count))
        .map(|position| {
            let column = position.column as i64;
            let row = position.row as i64;
            Rect::new(
                saturate_i32(i64::from(area.x) + column * (cell_width + gap)),
                saturate_i32(i64::from(area.y) + row * (cell_height + gap)),
                saturate_i32(cell_width),
                saturate_i32(cell_height),
            )
        })
        .collect()
}

fn saturate_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1000, 500);

    #[test]
    fn one_row_pair_of_cells_for_two_workspaces() {
        // Two workspaces -> one column, two rows.
        let cells = thumbnail_rects(2, AREA, 10);
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0], Rect::new(0, 0, 1000, 245));
        assert_eq!(cells[1], Rect::new(0, 255, 1000, 245));
    }

    #[test]
    fn four_workspaces_read_as_two_by_two() {
        let cells = thumbnail_rects(4, AREA, 10);
        assert_eq!(cells[0], Rect::new(0, 0, 495, 245));
        assert_eq!(cells[1], Rect::new(505, 0, 495, 245));
        assert_eq!(cells[2], Rect::new(0, 255, 495, 245));
        assert_eq!(cells[3], Rect::new(505, 255, 495, 245));
    }

    #[test]
    fn odd_count_wraps_last_workspace_to_lower_row() {
        // Three workspaces: two columns; index 2 wraps to row 1, column 0.
        let cells = thumbnail_rects(3, AREA, 0);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[2], Rect::new(0, 250, 500, 250));
    }

    #[test]
    fn cells_stay_inside_area_for_max_workspaces() {
        let area = Rect::new(7, 9, 1001, 503);
        let cells = thumbnail_rects(flamewm_api::workspace::MAX_WORKSPACES, area, 6);
        assert_eq!(cells.len(), flamewm_api::workspace::MAX_WORKSPACES);
        for cell in &cells {
            assert!(cell.is_valid());
            assert!(cell.x >= area.x && cell.y >= area.y);
            assert!(cell.x + cell.width <= area.x + area.width);
            assert!(cell.y + cell.height <= area.y + area.height);
        }
    }

    #[test]
    fn huge_gap_and_origin_saturate_instead_of_overflowing() {
        let cells = thumbnail_rects(4, Rect::new(i32::MAX - 10, 0, 100, 100), i32::MAX);
        assert_eq!(cells.len(), 4);
        assert!(cells.iter().all(|cell| cell.width >= 0 && cell.height >= 0));
    }

    #[test]
    fn zero_workspaces_yield_no_cells() {
        assert_eq!(thumbnail_rects(0, AREA, 10), []);
    }
}
