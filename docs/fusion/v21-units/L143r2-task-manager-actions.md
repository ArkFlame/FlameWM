V21-OPEN
# L143r2-task-manager-actions

## Ownership (EXTENDED)
May edit crates/flamewm-task-manager/src/app.rs with the Edit tool ONLY (small targeted edits; NEVER Write/overwrite/delete/move app.rs; a prior attempt deleted it). Also ui/task-manager/*. NEVER revert committed code.

## Mission
Process actions: End task sends TERM only after a confirm step; Force kill sends KILL after a separate confirm; refuse PID 1 and the task manager own PID; result line shows the real outcome; context menu closes on action. Inspect existing confirm/menu code first (confirm flag, menu_text) and extend it.

## Evidence
