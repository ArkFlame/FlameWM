V21-OPEN
# L695 task-manager column resize or hide

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: check header columns for a hide/show option via existing setting; record only unless a one-line wire is obvious.

## Evidence

- `crates/flamewm-task-manager/src/app.rs:779-823` (`paint_table`) always projects the Name, PID, CPU, and Memory sortable headers; its row projection is fixed to template fields.
- `ui/task-manager/task-manager.html:9-11` defines a fixed header and row columns, with no hide/show action.
- `rg` across `crates` for task-manager column visibility and `tm.column` found no existing setting or action. `crates/flamewm-explorer/src/app/menus.rs` has a Type-column option, but it belongs to Explorer and is not a task-manager setting.
- No one-line wiring to an existing setting is available. A real hide/show feature would need a new persisted setting and synchronized header/row visibility, outside the unit's "via existing setting" condition.

## Completion

- Status: partial (source investigation only; no production defect matching the requested existing-setting wire was found).
- Files changed: `docs/fusion/v21-units/L695-tm-columns.md` — records source evidence and the missing setting/action.
- Blockers: no existing task-manager column visibility setting or action to connect.
- Next worst problems found: none pursued; scope was the requested column visibility check.
- Future acceptance observations: confirm any new persisted column-visibility setting drives both corresponding header and row cells, preserves sorting and stable column alignment, and restores its saved choice.
- No production files changed. Read `Application::paint_table`, `Application::choose_sort`, and `Application::action`; left `V21-OPEN` because no useful production code could be landed.
