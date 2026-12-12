#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollView {
    pub offset: i32,
}

/// Geometry and stable-key projection for a clipped, fixed-row viewport.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScrollViewport {
    pub scroll_offset: u32,
    pub row_height: u32,
    pub viewport_height: u32,
}

impl ScrollViewport {
    /// Clamp the current offset and return the shared row-window model.
    #[must_use]
    pub fn model(&self, row_count: usize) -> flamewm_ui_core::virtual_list::VirtualListModel {
        let model = flamewm_ui_core::virtual_list::VirtualListModel {
            row_count,
            row_height: self.row_height,
            viewport_height: self.viewport_height,
            scroll_offset: self.scroll_offset,
        };
        flamewm_ui_core::virtual_list::VirtualListModel {
            scroll_offset: model.clamped_offset(),
            ..model
        }
    }

    /// Return the clipped row interval used by viewport painting.
    #[must_use]
    pub fn visible_rows(&self, row_count: usize) -> std::ops::Range<usize> {
        self.model(row_count).visible_rows()
    }

    /// Canonical pixel offset after content and viewport bounds are applied.
    #[must_use]
    pub fn clamped_offset(&self, row_count: usize) -> u32 {
        self.model(row_count).clamped_offset()
    }

    /// Retain the current row by identity when the list is reordered or filtered.
    pub fn retain_key<K: Eq>(&mut self, keys: &[K], key: &K) {
        let model = self.model(keys.len()).ensure_key_visible(keys, key);
        self.scroll_offset = model.clamped_offset();
    }

    /// Map a viewport-local pointer coordinate to a visible row for hit testing.
    #[must_use]
    pub fn hit_row(
        &self,
        row_count: usize,
        local_y: u32,
        width: u32,
        local_x: u32,
    ) -> Option<usize> {
        let model = self.model(row_count);
        if !model.contains_viewport_point(local_x, local_y, width) || self.row_height == 0 {
            return None;
        }
        let row = model.scroll_offset.saturating_add(local_y) / self.row_height;
        let row = row as usize;
        model.visible_rows().contains(&row).then_some(row)
    }
}
