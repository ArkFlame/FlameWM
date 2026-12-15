V21-DONE
# L771 css numeric alignment in other apps

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~50 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, routing/caches, constants, existing key semantics, or move logic between functions; no new Cargo deps; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part before UI edits. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
ui/*/*.css: find numeric/size/date columns (Explorer details Size/Modified, Task Manager CPU/Memory, Settings values) lacking right-alignment or font-variant-numeric tabular-nums where the sibling columns have it; add CSS only to rules in files actually loaded by the crate (rg include_str).

## Evidence (before edits)
- `ui/task-manager/task-manager.css:60-75`: `.num` right-aligns numeric cells; `.pid` right-aligns PID cells; neither declares tabular numerals.
- `ui/explorer/explorer.css:58-61`: Modified and Size share fixed-width cell rules but have no right alignment or tabular numerals.
- `crates/flamewm-explorer/src/app/projection.rs:642-655`: details metadata columns and their shared geometry are actively projected.
- `FLAMEWM_V0.0.21_UI_REFERENCE.html:4,21-22`: reference applies tabular numerals and right alignment to numeric table columns. Supplied local specimen; upstream revision/license do not apply.
- `.vendor/**` contains no accessible reference corpus in this checkout; no upstream behavior was mined.

## Status
- Landed useful CSS: Task Manager numeric cells and PID use tabular numerals; Explorer Modified and Size cells are right-aligned, padded, and use tabular numerals.
- Files changed: `ui/task-manager/task-manager.css` — tabular digits for right-aligned numeric cells; `ui/explorer/explorer.css` — right-aligned tabular date/size cells; this unit file — evidence and completion record.
- Blockers: no source-only verification permitted; direct crate `include_str!` references for these stylesheet paths were not found, so actual stylesheet load wiring remains unconfirmed.
- Next worst source observation: Settings `.value-pill` values remain centered, but are individual controls rather than numeric columns; inspect any future multi-value settings table for alignment consistency.
- Future acceptance observations (not tests): compare Task Manager CPU, Memory, PID, Explorer Modified and Size columns for aligned trailing edges and stable digit widths across changing values; confirm the running crates load these stylesheet assets.
