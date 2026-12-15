V21-OPEN
# L688 task-manager end task confirm text

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: confirm dialog for Terminate/Kill should name the process and PID; check text projection and add the name/pid if generic.

## Evidence
- `crates/flamewm-task-manager/src/app.rs:916-979` (`paint_menus`) projects both confirmation variants with process name and PID: `Terminate {name} (PID {pid})?` and `Force kill {name} (PID {pid})?`.
- `crates/flamewm-task-manager/src/app.rs:492-545` (`selected_process`, confirmation dispatch) binds confirmation to the selected process identity and action.
- `crates/flamewm-task-manager/src/app.rs:1109-1116` routes cancel, both confirmation openings, and each matching confirm action.
- `crates/flamewm-task-manager/src/app.rs:1136-1153` (`key`) preserves Escape cancellation and Enter confirmation.
- `rg` of `crates/flamewm-task-manager` found the exact projection strings only in `app.rs`; no generic confirmation text remains in this subsystem.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`.

## Status: partial
- Files changed: this unit file — records source evidence and explains why the assigned production change is already present.
- Production files changed: none; the requested behavior is implemented in the current source.
- Blockers: none. No defect was found in the assigned confirmation-text path.
- Next worst problems found: none established within this narrow task-manager confirmation-text scope.
- Future acceptance observations (not tests): visually verify both dialog variants show the currently selected process name and PID; confirm stale process identity closes the dialog rather than retargeting it.
- Functions read: `paint_menus`, `selected_process`, confirmation dispatch, `action`, and `key`.
