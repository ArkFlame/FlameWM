V21-DONE
# L704 task-manager row format audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager: per-sample row text formatting (format!/to_string for cpu/mem columns); find a safe skip when the value is unchanged vs the previously projected text (compare numbers before formatting) in the existing projection; one fix.

## Evidence before edit
- `crates/flamewm-task-manager/src/app.rs:779-785, 850-895`: `paint_table` calls `RowText::update` for every visible row before projecting cached CPU/memory text.
- `crates/flamewm-task-manager/src/ui_state.rs:68-79, 137-152`: raw CPU/RSS values gate formatting, so changed samples that round to identical displayed text still format.
- Current `RowText::update` caller: `crates/flamewm-task-manager/src/app.rs:867`. Display formats are one decimal percent, one decimal MB, and two decimal GB.

## Completion
- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-task-manager/src/ui_state.rs` — cache quantized display keys and format CPU/memory text only when the rounded projection changes.
  - `docs/fusion/v21-units/L704-tm-row-format-skip.md` — record source evidence and completion.
- Blockers: none.
- Next worst problems found: row document calls still occur when underlying CPU/RSS changes although displayed text is unchanged; paint inputs include raw CPU heat and row-level cache semantics, so further call suppression needs a separate safe paint diff.
- Future acceptance observations: repeated samples with changed-but-same-rounded CPU and memory values retain correct displayed text; crossing a display rounding boundary updates it; PID/start-time replacement refreshes every formatted cell.
- Reference check: no `.vendor/**` Task.qml files found; this numeric cache change required no vendor precedent.
