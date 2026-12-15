V21-OPEN
# L614 task-manager toolbar tooltips

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; no Alt+digit/WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
ui templates loaded by crates/flamewm-task-manager: check icon-only buttons (search, end task, refresh, view) have title attributes; add missing literal titles in the template the crate's build compiles.

## Evidence
- `crates/flamewm-task-manager/build.rs:8-21` compiles `../../ui/task-manager/task-manager.html`.
- `ui/task-manager/task-manager.html:2` Search is a text-labelled button (`Search processes`), not icon-only.
- `ui/task-manager/task-manager.html:9` sort buttons expose Name, PID, CPU and Memory labels.
- `ui/task-manager/task-manager.html:13-15` end-task, force-kill, cancel, and confirmation actions have visible text.
- No refresh or view button exists in the compiled template; no icon-only controls in scope were found.
- Route evidence: loaded `flamewm-source-first` and `flamewm-rust-systems` per `.opencode/ROUTES.md`; no `.vendor` precedent was needed because no implementation was warranted.

## Completion
- Status: partial (no production change; no source-confirmed icon-only title gap).
- Files changed: this unit file — records source findings and disposition.
- Blockers: none.
- Next worst problems found: none assessed within the bounded title-attribute mission.
- Future acceptance observations: if icon-only search, end-task, refresh, or view controls are added to the compiled template, give each an explicit literal `title` matching its action.
