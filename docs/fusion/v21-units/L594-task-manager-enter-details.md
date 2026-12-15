V21-OPEN
# L594 task-manager details pane key

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not add cross-cutting counters/generations across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: if Enter on the selected process opens a details view/panel and is unbound while a details projection exists (rg details, detail), bind to the existing toggle; else record.

## Evidence

- `crates/flamewm-task-manager/src/app.rs:1136-1273`, `Application::key`: Return/Enter only route to confirmation acceptance when confirming or search deactivation while searching; in the normal view there is no Enter/Return arm.
- `crates/flamewm-task-manager/src/app.rs:155-185`, `Application`: selection/context/confirmation state exists, but no details-view state.
- `rg "details|detail" crates/flamewm-task-manager`: only finds process sampling/detail cache (`model.rs:97-100`, `detail_due`, and `model.rs:708`) plus its tests; no details projection or view toggle exists.
- Therefore the task's conditional prerequisite is absent: there is no existing details view/panel to bind. No production source change is warranted; Enter remains unbound rather than inventing a new navigation action.

## Status

- Status: partial (no eligible production fix found; leave `V21-OPEN`).
- Files changed: this unit file — records source evidence and the unmet conditional prerequisite.
- Blockers: no details projection/view toggle exists in the current task-manager source.
- Next worst problems found: none assessed; this bounded assignment covered only the Enter-to-details binding.
- Future acceptance observations (not tests): if a real details projection and toggle are added, Enter on a selected process should invoke that existing toggle without changing selection, sort, or navigation behavior.
- Functions read: `Application::new`, `Application::accept`, and `Application::key` in `crates/flamewm-task-manager/src/app.rs`; `detail_due` was located in `model.rs`.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; no route ledger created because the task expressly limits edits to the unit and production source, and no source change was eligible.
- Checks: source searches and bounded reads only. No compilation or tests were run, as required.
