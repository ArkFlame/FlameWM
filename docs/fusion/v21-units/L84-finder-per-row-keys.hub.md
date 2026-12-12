# L84 shared-hub request

Add `row_keys: [Option<paint::RowKey>; ROW_SLOTS]` to `Finder` in `crates/flamewm-finder/src/lib.rs`, adjacent to `rows_key`, with a comment identifying it as the previous per-visible-slot projection keys.

Initialize it in `Finder::new` in `crates/flamewm-finder/src/state.rs` as `[None; ROW_SLOTS]`. `paint::RowKey` must be `Copy` (or use `std::array::from_fn(|_| None)` if it cannot be Copy).

This field is necessary because `Finder` owns the retained document projection state; no storage in the assigned render/input files survives successive paint calls. The render implementation will define `pub(super) struct RowKey` and update/read this field in `paint_items`.
