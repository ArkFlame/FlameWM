//! Pure keyed viewport model: bounded scrolling, row visibility, and keyboard
//! ensure-visible behavior. Painting and hit testing consume its clipped range.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualListModel {
    pub row_count: usize,
    pub row_height: u32,
    pub viewport_height: u32,
    pub scroll_offset: u32,
}

impl VirtualListModel {
    /// Clamp the pixel offset to the content extent.
    #[must_use]
    pub fn clamped_offset(self) -> u32 {
        self.scroll_offset
            .min(self.content_height().saturating_sub(self.viewport_height))
    }

    /// Total content extent in pixels, saturating rather than overflowing.
    #[must_use]
    pub fn content_height(self) -> u32 {
        self.row_height
            .saturating_mul(self.row_count.min(u32::MAX as usize) as u32)
    }

    /// The visible row interval, clamped to content and nonempty only when the viewport is usable.
    #[must_use]
    pub fn visible_range(self) -> (usize, usize) {
        if self.row_count == 0 || self.row_height == 0 || self.viewport_height == 0 {
            return (0, 0);
        }
        let offset = self.clamped_offset();
        let first = ((offset / self.row_height) as usize).min(self.row_count);
        // The last partially visible row counts too: with an unaligned offset,
        // `first + ceil(viewport / row_height)` can exclude a row that the
        // viewport's bottom edge cuts through.
        let end = offset.saturating_add(self.viewport_height);
        let last = (end.div_ceil(self.row_height) as usize)
            .min(self.row_count)
            .max(first);
        (first, last)
    }

    /// Return a model whose offset minimally reveals `row`.
    #[must_use]
    pub fn ensure_row_visible(self, row: usize) -> Self {
        if self.row_height == 0 || self.viewport_height == 0 || self.row_count == 0 {
            return Self {
                scroll_offset: 0,
                ..self
            };
        }
        let row = row.min(self.row_count - 1);
        let top = (row.min(u32::MAX as usize) as u32).saturating_mul(self.row_height);
        let bottom = top.saturating_add(self.row_height);
        let offset = self.clamped_offset();
        let next = if top < offset {
            top
        } else if bottom > offset.saturating_add(self.viewport_height) {
            bottom.saturating_sub(self.viewport_height)
        } else {
            offset
        };
        Self {
            scroll_offset: next,
            ..self
        }
    }

    /// Resolve a stable row key against the current projection and reveal it.
    #[must_use]
    pub fn ensure_key_visible<K: Eq>(self, keys: &[K], key: &K) -> Self {
        keys.iter().position(|candidate| candidate == key).map_or(
            Self {
                scroll_offset: self.clamped_offset(),
                ..self
            },
            |row| self.ensure_row_visible(row),
        )
    }

    /// Visible row range as a range suitable for both paint and hit-test projection.
    #[must_use]
    pub fn visible_rows(self) -> Range<usize> {
        let (start, end) = self.visible_range();
        start..end
    }

    /// Whether a point in viewport-local coordinates is inside its clipped bounds.
    #[must_use]
    pub fn contains_viewport_point(self, x: u32, y: u32, width: u32) -> bool {
        x < width && y < self.viewport_height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(
        row_count: usize,
        row_height: u32,
        viewport_height: u32,
        scroll_offset: u32,
    ) -> VirtualListModel {
        VirtualListModel {
            row_count,
            row_height,
            viewport_height,
            scroll_offset,
        }
    }

    #[test]
    fn degenerate_inputs_yield_empty_range() {
        assert_eq!(model(0, 20, 100, 0).visible_range(), (0, 0));
        assert_eq!(model(5, 0, 100, 0).visible_range(), (0, 0));
        assert_eq!(model(5, 20, 0, 0).visible_range(), (0, 0));
    }

    #[test]
    fn offset_past_end_after_shrink_is_clamped_to_last_page() {
        // 3 rows of 20px in a 40px view: content 60, max offset 20.
        assert_eq!(model(3, 20, 40, 500).visible_range(), (1, 3));
    }

    #[test]
    fn viewport_larger_than_content_shows_every_row() {
        assert_eq!(model(2, 20, 300, 0).visible_range(), (0, 2));
    }

    #[test]
    fn unaligned_offset_keeps_partially_visible_bottom_row() {
        // offset 25 in 20px rows: row 1 is cut, rows 1..=3 touch a 50px viewport (25..75).
        assert_eq!(model(10, 20, 50, 25).visible_range(), (1, 4));
    }
}
