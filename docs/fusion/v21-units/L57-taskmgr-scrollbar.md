V21-DONE
# L57-taskmgr-scrollbar

## Ownership
ui/ task-manager template + CSS, flamewm-task-manager scroll/event geometry, flamewm-ui/src/components/scroll_view.rs (L48 consumes it; re-read). Read docs/fusion/v21-units/L29-settings-taskmgr-r2.hub.md and APPLY it yourself.

## Mission
Land the bounded process-table viewport end to end: fixed header, scrollbar thumb with drag, wheel, PageUp/Down/Home/End, clamped offset using flamewm-ui-core VirtualListModel (clamped_offset, ensure_row_visible), visible-rows-only row nodes, geometry and hit-test clipped to the viewport. Read the UI reference HTML (Task Manager panel) first. Update every caller.

## Handoff sections
6, 11 (T01, T05)

## Evidence

- `docs/fusion/v21-units/L29-settings-taskmgr-r2.hub.md`: applied the track/thumb template, CSS and the drag/page contract.
- `crates/flamewm-ui-core/src/virtual_list.rs`: `VirtualListModel` is now the single clamp/ensure-visible authority for the process table.
- `crates/flamewm-ui/src/components/scroll_view.rs`: re-read; `ScrollViewport::model` already returns the clamped model and `hit_row` already uses `visible_rows`/`contains_viewport_point`. Left unedited to avoid duplicating L48's in-flight work on the same path.

## Status

landed (source only; nothing compiled or tested)

## Files changed

- `ui/task-manager/task-manager.html`: added `#process-scroll-track`/`#process-scroll-thumb` inside the positioned process body; reordered table headers to Virt, CPU, Memory so each header sits over its row column.
- `ui/task-manager/task-manager.css`: made `.process-list` the positioned ancestor, added track/thumb styles; the track spans the row viewport (`top:4px` is the list padding, so it starts at the first row).
- `crates/flamewm-task-manager/src/app.rs`: `ScrollbarGeometry`/`PaintedScrollbar`, thumb drag and track paging, `VirtualListModel` clamp/ensure-visible (`clamp_first`, `reveal`), viewport paging when nothing is selected, throttled thumb paint.

## Blockers

None. Cargo work is owned by the parent; this unit is source-only.

## Next worst problems found

- `LIST_TOP`/`FIXED_HEIGHT` ignore the 1px body border, so the wheel threshold and track height can be 1-2px off at some window heights.
- `ROWS = 40` caps the visible row slots; a very tall window cannot show more than 40 rows.
- After a selected process exits, `selected` keeps the stale identity until the next row click; Up/Down then restart from the first row instead of the nearest row.
- Fixed column widths overflow at small window widths; the command column collapses first.

## Future acceptance observations (not tests)

- With thousands of rows the thumb shrinks to the 24px minimum, drag tracks the pointer, track click pages one viewport, and wheel/Page/Home/End all move the same clamped `first`.
- Filter, sort, resize and process exit never leave `first` beyond `hits - viewport`; the thumb hides when every row fits.
- Keyboard selection stays visible across reorder, and the header columns stay aligned with their row columns.
