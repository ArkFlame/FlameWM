V21-OPEN
# L713 finder paint row text alloc

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (return-type changes break callers: avoid them). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators or ordering, delete or reorder routing/caches, or change tested constants/counts/fields/existing key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; no bare printable-key bindings; no whitespace-only edits; no rewording text; do not touch flamewm-render-x11 damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder/src/paint.rs: per-row text allocation per paint (format!/clone for name/path); use text_ref with borrowed data where Entry fields are stored; one fix, no signature changes.

## Evidence
- `crates/flamewm-finder/src/paint.rs:277-407` paints only changed rows, with reusable `RowScratch` buffers and a row key retaining prior state.
- `crates/flamewm-finder/src/paint.rs:409-514` borrows `Entry` via `ranked_entry`, paints name segments through borrowed `search::Segment` data, and uses `doc.text_ref` for parent/meta.
- `crates/flamewm-finder/src/paint.rs:516-541` borrows tile name with `entry.name()` and uses `text_ref`; tile metadata reuses a buffer.
- `crates/flamewm-finder/src/paint.rs:546-585` reuses icon ID buffers and paints text segments by reference.
- `.vendor` is present, but no upstream adaptation was needed: the assigned mechanism is already implemented in the live source.

## Status
- Status: partial (no production change; assigned defect not present).
- Files changed: none (this record only).
- Blockers: none; the requested allocation reduction already exists, so adding another source change would not address the cited root cause.
- Next worst problems found: `paint_items` still clones the query into `RowsKey` on each invocation and builds a command/scope `Vec` for those modes; these are outside the narrowly cited per-row name/path allocation and need separate source confirmation.
- Future acceptance observations: verify with allocation instrumentation that stable row paints allocate no per-row name/path strings and that changed-row scratch buffers reuse capacity; source-only inspection cannot establish runtime allocation counts.
