V21-DONE
# L119-task-manager-virtual-rows

## Ownership
May edit crates/flamewm-task-manager/src/app.rs (preserve the committed nearest-row selection after exit and the cpu_sort_keys hysteresis) and ui/task-manager/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Verify bounded scroll/virtual rows: scroll offset clamps after a shrinking snapshot, wheel step is whole rows, thumb size proportional; fix any gap.

## Evidence

Source-only review of `crates/flamewm-task-manager/src/app.rs` and `ui/task-manager/*` (2026-12-12).
No `.vendor/**` precedent was needed: the defect is an internal disagreement between the row
projection and the scroll actions, not a vendor mechanism.

Three source-confirmed gaps, all in `app.rs`:

1. `list_model` used the raw window viewport while only `ROWS = 40` row slots exist in
   `row_text` and the template. `visible_rows` already clamps to 40 (see its test), so on a tall
   window the model claimed more visible rows than could ever be painted; `max_first` then sat
   below the real end and the last painted rows were unreachable.
2. Wheel, thumb drag, track click and page clamp used `hits.len() - self.viewport`, where
   `self.viewport` is the floor row count (15 at the default 805 px window) while the model
   projects `div_ceil` rows (16). The extra row made `first` overshoot, the next paint snapped it
   back, and the thumb could never reach the track end at maximum scroll.
3. Thumb size used the floor row count instead of the viewport's exact pixel share of the
   content, so it understated the visible fraction and its travel did not match the scrollable
   extent.

## Status: landed (source-only; nothing compiled or tested)

Files changed:

- `crates/flamewm-task-manager/src/app.rs` - cap the virtual-list viewport at the 40 paintable
  slots; add `max_first`; derive wheel, thumb drag, track click and thumb geometry from the
  shared `VirtualListModel`; name the wheel step `WHEEL_ROWS`; bound `first` when a snapshot
  shrinks.

Blockers: none.

Next worst problems found (not fixed):

- `Application::viewport` (set from `visible_rows` on resize, floor-clamped) still drives page
  steps and therefore overlaps the model's window by one row; unifying it would touch `lib.rs`,
  which is outside this unit.
- Wheel scrolling fires anywhere below `LIST_TOP`, including over the footer and status bar.

Future acceptance observations (not tests):

- On a window taller than 40 rows, the last process row is reachable and the thumb reflects 40
  visible rows, not the whole window height.
- At maximum scroll on the default window, the thumb bottom coincides with the track bottom.
- Dragging the thumb to the bottom leaves it there after the next paint (no snap-back).
- Thumb height equals track × viewport / content (until the 24 px usability floor).
