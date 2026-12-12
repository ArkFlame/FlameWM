V21-DONE
# L173-desktop-icons-grid

## Ownership
May edit crates/flamewm-desktop/src/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Desktop icon grid: drag-select marquee and icon hover repaint only affected cells; layout cached until resize.

## Evidence

- Current source already satisfies most of the mission. `crates/flamewm-desktop/src/rubber.rs` owns a bucket index (`GestureIndex`, `RUBBER_BUCKET`) that re-tests only the old/new band buckets, an `AppliedBand` basis keyed by selection revision (`diff_from_basis`), an equal-rect no-op, and outline writes only for changed tiles (`sync_selection_visuals`). `crates/flamewm-desktop/src/output_layout.rs` caches the projected layout with its exact inputs (`ProjectedCellsCache`) and re-resolves output layout only when the panel layout key changes (`PanelLayoutGate`).
- Remaining source-confirmed defect: several paths enumerated every model item and passed the index to `projection::item_slot_id`, whose table has exactly `SLOT_COUNT` entries (`crates/flamewm-desktop/src/state.rs:8`, `crates/flamewm-desktop/src/projection.rs:184`). A desktop directory with more than 128 entries makes `slot_ids_table()[index]` panic. Affected: `rubber_snapshot`, `repaint_outlines`, and the selection-diff position lookup in `sync_selection_visuals`. Local bounded-pass precedent: `crates/flamewm-desktop/src/sticky.rs:344` uses `.take(STICKY_SLOTS)`.
- Second gap: `rubber_snapshot` and the item press path called `projected_cells` directly even though the per-sync `ProjectedCellsCache` still matched, paying a full layout allocation per marquee start and per icon press.

## Completion

- Status: landed.
- Changed paths:
  - `crates/flamewm-desktop/src/output_layout.rs`: added `ProjectedCellsCache::cells_current`, which returns the cached cells as a `Cow` while the cache matches live state and falls back to one fresh projection otherwise.
  - `crates/flamewm-desktop/src/rubber.rs`: the rubber snapshot takes only the first `SLOT_COUNT` items, sizes its vector by that bound, and reuses `cells_current`; the outline repaint takes the same bound; the selection-diff position lookup drops indexes outside the slot table.
  - `crates/flamewm-desktop/src/events.rs`: the item press path reuses `cells_current` for drag anchors instead of re-projecting the whole model.
- Blockers: none for source. Compilation, tests, clippy and formatting were forbidden by the task, so all changes are statically reviewed only.
- Next worst source-confirmed problems: `apply_ready_icons` (`crates/flamewm-desktop/src/slots.rs:155`) still scans every slot per completed icon and calls `state.model.items().nth(index)` on a match; `selection_changes` (`crates/flamewm-desktop/src/rubber.rs:381`) resolves each changed id with a fresh linear model scan; `projected_cells` still lays out every model item on a cache miss even when only the visible prefix is needed; `update_gauges` (`crates/flamewm-desktop/src/refresh.rs:31`) walks the whole model on every sync to feed a profiler gauge.
- Future acceptance observations (not tests): a desktop directory with more than 128 entries starts and paints without a panic, marquee selects only visible tiles, and removing an earlier entry brings the next one into view; marquee start and icon press issue no `projected_cells` call while the per-sync cache is valid (the `PROJECTED_CELLS_CALLS` test counter is the observable) and produce identical cell values when it is not; outline sync on a large directory writes only the visible prefix and still converges after an external selection change.
