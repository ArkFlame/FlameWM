V21-OPEN
# L143-task-manager-actions

## Ownership
May edit crates/flamewm-task-manager/src/app.rs (preserve committed selection/sort/scroll code) and ui/task-manager/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Safe process actions: End task / Force kill ask confirmation, refuse PID 1 and the shell's own PID, show the result line; context menu closes on action.

## Evidence
