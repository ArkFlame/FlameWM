V21-DONE
# L152-terminal-tabs

## Ownership
May edit crates/flamewm-terminal/src/app/**, ui/terminal/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Terminal tab strip: stable hover fill, close button hit-testing, no relayout on pointer motion.

## Evidence

- Active owner: `crates/flamewm-terminal/src/app/tabs.rs` builds and caches tab rows/hit geometry; `app/pointer.rs` dispatches primary-button hits; `app/grid.rs` projects the cached row.
- Reference search: searched `.vendor/**` for tab-related source files and terminal/tab/hover/close terms; no applicable terminal-tab precedent was found, so no path/revision/license could be recorded.
- Routes loaded: `flamewm-source-first`, `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`; required skills per `.opencode/ROUTES.md`.

## Status: landed (source-only; nothing compiled or tested)

- `crates/flamewm-terminal/src/app/tabs.rs` — keeps immutable base row/hit geometry and projects a selection-color fill only for the current hovered hit area.
- `crates/flamewm-terminal/src/app/pointer.rs` — updates hover on bar motion/hover, clears it when pointer leaves the bar, and dispatches close hits by their rendered close-cell range.

## Blockers

- No implementation blocker found within assigned paths. Source-only restrictions prohibit build/check/test/runtime confirmation.

## Next worst source-confirmed problems

- Event delivery is through `main.rs`'s `UiControllerEvent::Action` to `App::pointer`; a true return requests repaint. `grid.rs` projects the cached row without changing grid dimensions.

## Future acceptance observations (not tests)

- Pointer motion among tab labels, close affordances and new-tab should update hover fill; empty bar space should clear it without changing tab boundaries or causing grid/PTY relayout.
- Pressing the close affordance should close its corresponding tab; adjacent close targets should remain aligned with rendered cells.
