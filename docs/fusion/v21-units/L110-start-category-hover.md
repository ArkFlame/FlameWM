V21-OPEN
# L110-start-category-hover

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs (uncommitted edits exist: re-read, keep them) and ui/shell/start*.html. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
Start categories/apps: ensure exactly one semantic hover fill node per list moves between rows (no per-row fills left behind), cleared on pointer leave, no ghost trail when scrolling under a still cursor.

## Evidence
