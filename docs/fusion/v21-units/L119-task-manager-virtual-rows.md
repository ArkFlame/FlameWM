V21-OPEN
# L119-task-manager-virtual-rows

## Ownership
May edit crates/flamewm-task-manager/src/app.rs (preserve the committed nearest-row selection after exit and the cpu_sort_keys hysteresis) and ui/task-manager/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Verify bounded scroll/virtual rows: scroll offset clamps after a shrinking snapshot, wheel step is whole rows, thumb size proportional; fix any gap.

## Evidence
