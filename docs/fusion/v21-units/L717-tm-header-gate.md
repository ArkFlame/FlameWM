V21-DONE
# L717 task-manager header projection gate

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: static header labels/sort arrows re-set each projection; gate on sort-change using existing state; one fix.

## Evidence
- `crates/flamewm-task-manager/src/app.rs:126-148` owns `Application` sort state, with no cached emitted header key.
- `crates/flamewm-task-manager/src/app.rs:779-823` calls `doc.text_ref` for all four sort headers during every table projection, despite labels changing only with the active sort/direction.
- `crates/flamewm-task-manager/src/app.rs:772-778` already invalidates document paint caches when rows need re-emission; header cache should be invalidated at the same lifecycle boundary.
- `crates/flamewm-task-manager/src/app.rs:992-1000` changes sort/direction only through `choose_sort`.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`. Source-only constraints prohibit builds, tests, runtime, git, Python, and ad-hoc scripts.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-task-manager/src/app.rs` — cache the emitted `(sort, direction)` header key; emit header labels/arrows only when it changes, and invalidate the cache on resize/uncover.
  - `docs/fusion/v21-units/L717-tm-header-gate.md` — record source evidence and completion.
- Blockers: none. Nothing was compiled or tested, as required.
- Next worst problems found: none investigated; this unit called for one header-gate fix only.
- Future acceptance observations (not tests): unchanged projections should not issue the four header `text_ref` calls; sort/direction changes and resize/uncover should re-emit all headers; a failed partial header emission must be retried on the next projection.
