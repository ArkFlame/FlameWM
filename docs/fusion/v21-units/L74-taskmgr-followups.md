V21-DONE
# L74-taskmgr-followups

## Ownership
Sole writer: crates/flamewm-task-manager/src/app.rs and its ui/task-manager html/css. Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Fix L57 follow-ups: (1) LIST_TOP/FIXED_HEIGHT ignore the 1px body border so wheel threshold and track height drift 1-2px: derive from one constant; (2) ROWS=40 caps visible slots: size slots from the window viewport up to a larger bound and project only visible; (3) after a selected process exits, keep nearest-row selection for Up/Down instead of restarting from first; (4) command column collapses first at small widths: give it the flexible width, fixed numeric columns.

## Handoff sections
6 (T01-T05)

## Evidence

- `docs/fusion/V21-HANDOFF.md` sections 6 and 12: bounded task-manager viewport and source-only acceptance contract.
- `crates/flamewm-task-manager/src/app.rs`: current static 40-slot projection, viewport geometry, and sample/selection lifecycle.
- `ui/task-manager/task-manager.css`: row/header grid definitions; fixed columns now resist flex shrink so the command column takes remaining width.
- `.vendor`: no local `plasma-systemmonitor` or `libksysguard` source was present; no external mechanism was used.

## Status

partial (useful source changes landed; source-only, uncompiled and untested)

## Files changed

- `crates/flamewm-task-manager/src/app.rs`: include the body border in viewport/list geometry and retain nearest selected-row position when a selected process exits.
- `ui/task-manager/task-manager.css`: preserve fixed-width columns at narrow widths and assign the remaining flexible space to Command.
- `docs/fusion/v21-units/L74-taskmgr-followups.md`: record evidence, status, blocker, and future observations.

## Blockers

- The 40 row slots are statically declared in `ui/task-manager/task-manager.html` and the renderer has no identified row-cloning/template API in the assigned code. Raising `ROWS` alone would address nonexistent IDs. Keep the bound at 40 until a valid template mechanism or additional static slots are wired.

## Next worst problems found

- Resolve the static row-template ceiling with an established UI document cloning mechanism or add coordinated slots to the HTML and Rust cache.
- Narrow windows still cannot display the entire fixed set of numeric/name columns without horizontal overflow; this assignment only ensures Command is the flexible column.

## Future acceptance observations (not tests)

- At several window heights, row viewport height and scrollbar track should reflect the 1px body border without wheel/track drift.
- When a selected process exits between samples, Up/Down should continue from the nearest surviving row in sorted order; PID reuse must not retain selection.
- Narrow widths should preserve numeric column widths and leave Command as the first column to yield space.
- Tall windows remain capped by the 40 concrete HTML row nodes until the template blocker is resolved.
