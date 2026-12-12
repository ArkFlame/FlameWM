V21-OPEN
# L74-taskmgr-followups

## Ownership
Sole writer: crates/flamewm-task-manager/src/app.rs and its ui/task-manager html/css. Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Fix L57 follow-ups: (1) LIST_TOP/FIXED_HEIGHT ignore the 1px body border so wheel threshold and track height drift 1-2px: derive from one constant; (2) ROWS=40 caps visible slots: size slots from the window viewport up to a larger bound and project only visible; (3) after a selected process exits, keep nearest-row selection for Up/Down instead of restarting from first; (4) command column collapses first at small widths: give it the flexible width, fixed numeric columns.

## Handoff sections
6 (T01-T05)

## Evidence
