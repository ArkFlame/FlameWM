V21-DONE
# L28-explorer-r2

## Ownership
flamewm-explorer/**, flamewm-finder/**. Read L09 unit file and the diff of finder/search.rs.

## Mission
E01-E05: marquee selection diff reuse, virtualized rows, incremental watch diffs, bounded off-thread stat/thumbnail I/O with cancellation, Finder incremental search. Land substantial code.

## Handoff sections
9, 11 (E01-E05)

## Evidence

- Route: FlameWM source-first, Rust systems, semantic modularization, reference mining; lean-code and no-adhoc-scripts.
- Scan: Explorer already owns virtualized rows (`ROW_SLOTS = 24` with `RowsKey`/`ROW_OCCUPANCY` reuse), an
  identity-safe live-refresh merge (`merge_refresh`), a bounded thumbnail queue with in-flight cancellation
  (`ThumbQueue::retain`/`wants`), a cooperative `ScanGate`, a generation-cancelling search worker, and an
  exact old/new marquee step (`project_rubber_step`). Finder already reuses the previous match pool when the
  query narrows (`search::narrows`, `rank_pool`), caches quick rows by inputs, and bounds preview and watch work.
- Reference: `crates/flamewm-desktop-core/src/selection.rs` (`blank_press_clears`, `blank_release_keeps_selection`) is the
  proven local marquee modifier contract; no `.vendor` copy was needed.

## Landed

- `crates/flamewm-explorer/src/lib.rs`:
  - `BandDrag` records whether the drag is additive; `band_begin(additive)` (previously never called with `true`)
    now has a real caller and `band_additive()` exposes it to the release path.
  - `band_release` computes the focus row from the band actually applied (clamped to the painted window) and falls
    back to a kept selected row, so a band ending past the last row can no longer set `selected`/`anchor` to an
    unselected row.
- `crates/flamewm-explorer/src/app/input.rs`:
  - A blank press now mirrors the desktop contract: Ctrl/Shift keep the selection as the band base
    (`band_begin(e.ctrl_down() || e.shift_down())`), a plain press replaces it.
  - A modified press that never moved keeps the selection on release (`band_cancel`), while a plain click clears it.
  - A blank press clears stale double-click tracking, so a row clicked before the blank press cannot turn the next
    row click into a double click.
- `crates/flamewm-finder/src/state.rs`:
  - `rerank` keeps `selected` and the painted window (`first`) consistent when a watcher batch or a late
    app/frecency answer shrinks the list; previously `first` could stay past the end and paint blank rows.

## Status
landed (source-only; nothing was compiled or tested).

## Blockers
- Auto-scroll during a marquee drag is not implemented. The band model stores window slots relative to the scroll
  offset, so scrolling under a fixed press point would slide the anchor and a scroll-triggered rewrite would drop
  rows that left the window. Doing it correctly needs an absolute-row band (anchor + absolute range, diffed against
  the previous absolute range) and a ticker that drives the scroll; the overlay can stay screen-anchored.

## Next worst problems found
- Explorer has no grid/tile view at all (`view_mode`/grid is absent), so E01's "list/grid views" half has no source
  to extend yet.
- `project_rows` rewrites every painted slot when the scroll origin advances one row during a wheel glide; a
  retained shift that rebinds only the entering row would cut the per-frame work further.
- The fact-fill window is published from `tab.scroll` even while search results replace the listing, so during a
  search the worker prioritizes listing rows that are not the ones on screen.

## Future acceptance observations (not tests)
- Ctrl+drag and Shift+drag on blank space add to the selection; a plain drag replaces it.
- A Ctrl/Shift click on blank space keeps the selection; a plain click clears it.
- Clicking a row, then blank space, then the same row within 500 ms does not open it.
- Dragging a band past the last visible row selects nothing there and leaves no selection anchor on an unselected row.
- In Finder, removing files through the watcher while scrolled down keeps the painted rows non-empty and the selection visible.
- Verification: source-only static review of the changed functions and their callers; no build, test, runtime or formatter command was run.
