V21-DONE
# L712 explorer status bar alloc

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/projection.rs: status/count/space text per projection: find format!/to_string per projection where inputs are unchanged and add compare-before-set using an existing cached string field; one fix.

Evidence before edit (source-only):
- `crates/flamewm-explorer/src/app/projection.rs:680-689`: `project` rebuilds `drag_status` with `format!` and `to_string_lossy` whenever a row drag targets the same folder, then writes `status-message`.
- `crates/flamewm-explorer/src/app/input.rs:170-185`: row motion updates `drop_folder` to the resolved target before projection; the target path is stable across motions within one folder.
- `crates/flamewm-explorer/src/app/projection.rs:190-201`: existing `FREE_TEXT` cache uses the input value to avoid rebuilding unchanged status-strip text; `COUNT_TEXT` at 176-188 follows same compare-before-build pattern.
- `crates/flamewm-explorer/src/main.rs:125-145`: row drag motion updates the pointer but source identity persists, confirming the status projection may recur without target change.

Status: landed.
Files changed:
- `crates/flamewm-explorer/src/app/projection.rs`: cache drop-target status text by folder path, avoiding repeated formatting and lossy filename conversion during motion projections over the same target.
- `docs/fusion/v21-units/L712-explorer-status-alloc.md`: recorded source evidence and completion observations.
Blockers: none. Nothing compiled or tested, as required by the source-only restriction.
Next worst source-confirmed problem: `projection.rs:691-694` reconstructs the drag-ghost label from the stable dragged source path during pointer motion; assess a path-keyed cache in a separate scoped unit.
Future acceptance observations (not tests): drag repeatedly within one target folder and confirm the status text remains correct; move between folders and outside all folders and confirm it changes/clears correctly; confirm non-UTF-8 folder names preserve the current lossy display behavior.
