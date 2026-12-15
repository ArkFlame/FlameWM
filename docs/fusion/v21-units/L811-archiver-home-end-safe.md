V21-DONE
# L811 archiver Home/End safe

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists, and guard every arithmetic (no usize underflow, no stale indices). No builds/tests/git. Smallest coherent change (under ~40 changed lines, 2 files max). Do NOT change signatures/return types of any fn, tested comparators, constants, existing key semantics; do NOT edit ui/*.html that the render-compiler pins by size; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits, rewording, or new cursor/state fields that other code paths must keep in sync. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-archiver-app/src/window.rs key dispatch near line 650: add Home and End page jumps only, guarding pages()==0 with saturating_sub or an early return; no Enter binding, no status rewording.

## Evidence before edit

- `crates/flamewm-archiver-app/src/window.rs:637-657`: `key` handles only up/pageup and down/pagedown for navigation; add `"home"`/`"end"` in that same match without altering Enter behavior.
- `crates/flamewm-archiver-app/src/window.rs:676-678`: `pages()` currently clamps to at least one, but End uses `saturating_sub(1)` so it remains safe if that contract changes.
- `crates/flamewm-archiver-app/src/window.rs:668-674`: `turn` owns page navigation bounds; direct Home/End assignments to first/last page preserve that behavior.

## Completion

- Status: landed.
- Files changed:
  - `crates/flamewm-archiver-app/src/window.rs`: Home selects page zero; End selects the last page using saturating subtraction.
  - `docs/fusion/v21-units/L811-archiver-home-end-safe.md`: recorded source evidence, outcome, and future acceptance.
- Blockers: none.
- Next worst problems found: no additional source-confirmed defect in the inspected pagination/key-dispatch path.
- Future acceptance observations: Home from a nonzero page selects the first page; End selects the last page for empty, single-page, and multi-page archives; existing up/down/page-up/page-down behavior and Enter handling remain unchanged.
- Verification: source inspection only. No build or tests run, as required.
