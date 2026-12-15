V21-OPEN
# L345 explorer marquee metadata

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder or move existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/**: rubber-band marquee selection must update only rows whose intersection state changed, and per-row metadata (size/date) must come from the already scanned entry without a stat per frame. Find a per-frame stat or full-row loop in the marquee path and replace it with a changed-rows update, wired to callers.

## Evidence
- `crates/flamewm-explorer/src/lib.rs:502-550` (`Tab::band_update`) uses `span_diff` on valid band moves and retrieves only the entering/leaving ranges via `visible_paths`; unchanged rows return early.
- `crates/flamewm-explorer/src/app/marquee.rs:25-79` clamps inclusive row spans, computes bounded symmetric differences, and reads only the selected filtered slices.
- `crates/flamewm-explorer/src/main.rs:564-592` invokes the marquee-only projection path only on a motion changing band rows and captures pre-event selection state.
- `crates/flamewm-explorer/src/app/input.rs:51-74, 201-206` avoids selection work when row coverage is unchanged and updates the tab band on actual motion.
- `crates/flamewm-explorer/src/app/projection.rs:293-339, 396-423` caches size/date labels by the scanned `Entry` fields, and updates row backgrounds only when sampled selection state changed; no filesystem metadata lookup occurs in this path.
- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`; source-only/no-compile constraints honored. Version script was inspected but not executed because it invokes forbidden Python.

## Status
- No production defect remained in the assigned hot path: current implementation already uses changed span ranges for selection, repaints only rows whose selection flips, and derives metadata from scanned entries with cached labels. No production edit made; left `V21-OPEN` as required when no source defect is found.
- Functions read: `Tab::band_update`, `clamp_span`, `span_diff`, `visible_paths`, `ExplorerApp::rubber_rows_move`, `ExplorerApp::marquee_selected_slots`, `ExplorerApp::project_rubber_step`, `ExplorerApp::row_labels`, and the `UiControllerEvent::Action` dispatch and `ExplorerApp::event` marquee branch.
- Files changed: this unit file only — source evidence and completion state.
- Blockers: none; no unaddressed defect was source-confirmed.
- Next worst problems found: none within this unit's marquee/metadata hot path.
- Future acceptance observations: confirm marquee correctness across modifiers, scrolling, row recycling, filtered listings, and release coordinates; verify metadata labels update after fact-fill batches without per-frame filesystem calls.
- Verification: not run by instruction; nothing compiled or tested.
