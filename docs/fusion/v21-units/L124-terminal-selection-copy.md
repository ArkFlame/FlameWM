V21-DONE
# L124-terminal-selection-copy

## Ownership
May edit crates/flamewm-terminal/src/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code already committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Terminal mouse selection: drag selects by cell, double-click word, triple-click line, copy on Ctrl+Shift+C; repaint only affected rows.

## Evidence
No upstream reference consulted for this slice; the behavior was derived from the current source:
`crates/flamewm-terminal/src/app/pointer.rs`, `app/selection.rs`, `app/keyboard.rs`, `keys.rs`, `view.rs`
(`RunCache` selection diff already marks only rows whose selection columns changed).

## Status
landed (source-only; nothing compiled or tested)

## Files changed
- `crates/flamewm-terminal/src/app/selection.rs` - added `word_at` (word bounds of any absolute line for drag extension) and
  `word_chars` (a wide glyph's second cell carries the glyph, so double-clicking either half selects the whole character);
  `select_word` now uses it instead of collecting raw cell chars.
- `crates/flamewm-terminal/src/app/pointer.rs` - a double/triple press now anchors a drag too (`set_drag_anchor`), motion
  extends the selection by whole words (`word_drag_span`) or whole lines (`line_span`, `drag_span`), and release publishes
  the final span on PRIMARY once when it moved. Cell drags, plain-click clearing and button-3 behavior are unchanged.

## Blockers
None. Verification (build, fmt, tests) is deferred to the orchestrator's authorized phase.

## Next worst problems found
- Dragging past the pane edge does not auto-scroll, so extending a selection into scrollback needs a wheel scroll first.
  It needs the glide ticker plus handling pointer positions outside the grid, which the current early returns drop.
- Word selection does not join wrapped lines; history lines carry no wrapped-continuation flag.
- Click counting restarts on any cell movement (`next_click_count`), matching the existing test `slow_or_moved_presses_start_over`.
- `copy_selection_in` trims trailing blanks per line, so intentional trailing spaces are not copied.

## Future acceptance observations (not tests)
- Double-click a word, then drag right, left, up and down: the selection extends by whole words across rows; release publishes PRIMARY.
- Triple-click a line, then drag: whole lines; dragging upward extends above the anchor row.
- Double-click either half of a wide CJK glyph: the whole glyph is selected.
- During any of these drags only rows whose selection columns changed repaint (`RunCache` selection diff).
- Ctrl+Shift+C after the drag copies the final span; a plain click still clears the selection.
