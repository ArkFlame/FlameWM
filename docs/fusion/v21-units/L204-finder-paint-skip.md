V21-DONE
# L204-finder-paint-skip

## Ownership
May edit crates/flamewm-finder/src/paint.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Finder: when only selection changes, repaint just the two affected rows; cite file:line.

## Evidence

- Current source (`crates/flamewm-finder/src/paint.rs`, re-read during the pass; another unit was editing the same file concurrently):
  - `RowsKey` and every `RowKey` carried the raw wall clock (`now`), so a selection move after any pause invalidated all eight visible slots and they all repainted.
  - A slot-key mismatch repainted the whole row: fill, icon variants, segments, parent and meta (`paint_row` / `paint_tile`), even when only `selected` flipped.
  - `row_keys.clone()` copied the eight cached keys (each with an owned query string) on every pass that entered the slot loop.
- Reference: `.vendor/plasma-desktop/applets/kickoff/AbstractKickoffItemDelegate.qml` (SPDX GPL-2.0-or-later; vendored snapshot, exact revision not recorded). It keeps the selection in the view's `currentIndex` (`onEntered` sets `root.view.currentIndex`, lines 212-232), so the highlight moves between delegates instead of rebuilding them. Adapted as a fill-only row update; no code copied.
- Concurrent work: another unit added footer caching to the same file (`SelectionKey` at paint.rs:166-176, `paint_status` at paint.rs:588-647). It was preserved, and it reuses the `age_step` helper landed here.

## Status

Landed (source-only; nothing compiled or tested). Changes, all in `crates/flamewm-finder/src/paint.rs`:

- `age_step` (paint.rs:182): mirrors the `format::relative_time_into` thresholds, so a row's `age` key changes exactly when its displayed age text would change. Selection moves after a pause no longer invalidate every row.
- `RowPaint` borrowed view, `RowKey::matches`, `RowKey::only_selection_differs` and `From<RowPaint> for RowKey` (paint.rs:109-164): skipped rows are compared without allocating; an owned key is built only for a slot that changed.
- `paint_items` slot loop (paint.rs:344-404): a cached slot that differs only in `selected` repaints one background through `paint_row_fill` instead of the full row; changed keys are committed after the index guard drops, so the eight-key array is no longer cloned.
- `paint_row_fill` (paint.rs:839): one owner for the fill node id and alpha, shared by the fast path and by `paint_row` / `paint_tile`.

## Blockers

None within source-only scope. No build, test, run or git command was executed; `scripts/version` was not run because it invokes python.

## Next worst problems found

- `RowsKey.now` is still the raw clock, so a paint after a second boundary enters the slot loop even when no age text changed; the loop is now allocation-free but still calls `item_at` once per slot.
- Command/scope modes rebuild `mode_items` (`palette::command_matches` / `scope_choices`) on every selection move before the slot loop; scope choices also re-stat folders per paint.
- `paint_query` and `paint_status` format their count/status strings on every paint before the document drops equal text.
- `age_step` duplicates the thresholds of `format::relative_time_into`; a shared helper in `format.rs` would remove the drift risk, but that file is outside this unit's ownership.

## Future acceptance observations (not tests)

- Move the selection with Up/Down/PageUp/PageDown/Home/End after an idle pause: only the old and new selected rows' fills may change; their text and icons must not be rewritten, and no other row may repaint.
- Move the selection across a minute boundary: only rows whose age text changed repaint once.
- Scroll by moving the selection past the eight-row viewport: a full window repaint is expected, and no stale fill may remain in a recycled slot.
- Toggle list/tile view and edit the query: every row repaints once and the selection stays clamped into view.

## Checks

None. The source-only constraint forbids build, test, run and git commands. `rustfmt --edition 2024 --check crates/flamewm-finder/src/paint.rs` exited 0, which is formatting only, not compilation. Nothing was compiled or tested.
