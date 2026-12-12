V21-DONE
# L218-hunt-shell-launcher

## Ownership
May edit crates/flamewm-shell/src/launcher.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in launcher.rs (selection, paging, window, query edit). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems` loaded; task is a launcher reducer source-only defect hunt.
- Read `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, repository contracts, and the complete current `launcher.rs`.
- Reference scan: `.vendor` search found COSMIC `pop-launcher` sources but did not establish a directly relevant behavior precedent; no vendor implementation was used.

## Status

- Status: landed (source-only; not compiled or tested).
- `crates/flamewm-shell/src/launcher.rs`: prevent overflow on untrusted hover slots, clear stale transient hover when the pointer targets an empty/out-of-range row, and remove the duplicate highlight visibility write.
- `docs/fusion/v21-units/L218-hunt-shell-launcher.md`: record evidence, changes, blockers, and future observations.
- Defects and failing inputs: line 91 previously added `first + slot` before validating slot; `slot = usize::MAX` could overflow. Line 91 previously left `hovered_slot` set when moving to an empty visible slot; after hovering a populated row then entering an empty row, the old row remained highlighted. Line 282 previously set `launcher-highlight` visibility immediately before `project_highlight` set it again; every full projection duplicated the same document mutation.
- Blockers: none for the requested source edits. Version command was not run because it invokes Python, forbidden by this task.
- Next worst problems found: none confidently source-confirmed within the assigned file after these fixes.
- Future acceptance observations (not tests): verify empty-row pointer entry clears the old highlight, `usize::MAX` slot input does not overflow, and full projection writes highlight visibility once while preserving keyboard selection visibility.
