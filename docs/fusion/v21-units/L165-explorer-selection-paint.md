V21-OPEN
# L165-explorer-selection-paint

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs (re-read; recently changed) . Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer selection change: repaint only rows whose selected state flipped (use ROW_WRITTEN slot map), not the full window.

## Evidence
