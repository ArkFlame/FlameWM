V21-OPEN
# L573 task-manager column header sort click

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths (hover, nth, paint); do not make error handling stricter or change which item is shown first; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: verify clicking a column header calls choose_sort and the header shows a sort arrow indicator for the active column; if the indicator is missing, add it in the existing header projection with a consumer.

## Evidence

- `crates/flamewm-task-manager/src/app.rs:992-1001`: `choose_sort` changes sort direction/state, marks hits dirty, reorders, and reveals the selected process.
- `crates/flamewm-task-manager/src/app.rs:809-823`: `paint_table` projects Name/PID/CPU/Memory labels with an up/down arrow on the active sort column.
- `crates/flamewm-task-manager/src/app.rs:1095-1100`: release actions for `tm.sort.{cpu,mem,pid,name}` call `choose_sort`.
- `ui/task-manager/task-manager.html:9`: Name/PID/CPU/Memory headers are buttons wired to those exact `data-action` names, and each has the label IDs consumed by `paint_table`.
- Inspected `app.rs` `paint_table`, `choose_sort`, and `action`, plus current `task-manager.html`; no source-confirmed gap remains. No production edit is warranted. No `.vendor` precedent needed because the requested behavior is already implemented.

## Status

Status: partial (no defect found; assigned implementation already present).
Files changed: this unit file only — records source evidence and findings.
Blockers: none.
Next worst problems found: none within this bounded sort-arrow check.
Future acceptance observations (not tests): click each header and observe active-column arrow and direction update; verify selected process remains visible after reorder.
