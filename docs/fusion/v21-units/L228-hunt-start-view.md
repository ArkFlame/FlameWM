V21-OPEN
# L228-hunt-start-view

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in shell start_view.rs (query change, category switch, keyboard nav, scroll reset). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `no-adhoc-scripts`; V21 handoff sections 3–12 and the assigned ownership contract were read.
- Source reviewed: `crates/flamewm-shell/src/app/start_view.rs` (complete, lines 1–920); relevant selection and scroll helpers in `crates/flamewm-shell-core/src/selection.rs` and `crates/flamewm-shell/src/projection/start.rs`.
- Concrete defect fixed: `start_view.rs:234` (`move_start_selection`), input `delta == 0` with no current selection. The method previously iterated selectable rows and `ListSelection::step(0, count)` picked row zero, so a zero-direction navigation event unexpectedly highlighted the first application. It now returns without mutation.

## Status

Partial. One concrete defect fixed; the assignment requires three, and source review did not establish two more defects confidently enough to change behavior.

## Files changed

- `crates/flamewm-shell/src/app/start_view.rs`: make zero-delta keyboard navigation a no-op.

## Blockers

- No additional source-confirmed defect found within the assigned scope during this pass.

## Next worst problems found

- None established; continue targeted review of query changes, category switches, navigation, and scroll resets before claiming completion.

## Future acceptance observations (not tests)

- A zero-delta navigation request with no selection leaves the application rows unhighlighted; real up/down navigation still selects and moves among selectable rows.
- Complete the remaining two source-confirmed defect fixes before marking this unit done.
