V21-OPEN
# L89-taskmgr-sticky-header

## Ownership
Sole writer: crates/flamewm-task-manager/src/app.rs and ui/task-manager/task-manager.{html,css}. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Task Manager column header must stay fixed while rows scroll (sticky header) and sorted column shows direction glyph; clicking a header toggles sort; selection by PID is preserved across re-sort.

## Evidence
