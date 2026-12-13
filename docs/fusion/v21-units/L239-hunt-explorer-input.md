V21-DONE
# L239-hunt-explorer-input

## Ownership
May edit crates/flamewm-explorer/src/app/input.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer input.rs (keyboard shortcuts, drag, dialogs, edit modes). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts` loaded. Source-only constraints followed; no builds, tests, runs, Python, or Git commands.
- Reference-first: inspected available `.vendor` search results; no Explorer input behavior was used as precedent. No vendor revision or license claim is made.
- `crates/flamewm-explorer/src/app/input.rs:121`: repeated positive wheel input with `context_scroll == usize::MAX` could overflow in debug builds; use saturating increment.
- `crates/flamewm-explorer/src/app/input.rs:461`: Escape with an open overflow/place context menu cleared `context` but retained `menu_overflow` and `context_place`; a later menu open could toggle closed or retain the stale place target. Clear all menu state together.
- `crates/flamewm-explorer/src/app/input.rs:468-469`: Ctrl+T/Ctrl+W during a rubber-band selection changed the active tab without ending the gesture; later pointer motion/release could apply the old gesture to the new active tab. Cancel/restore band state before tab changes.
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs` — fix bounded wheel counter, context-menu Escape cleanup, and marquee lifecycle across tab changes.
  - `docs/fusion/v21-units/L239-hunt-explorer-input.md` — record evidence, outcomes, and future acceptance observations.
- Blockers: verification is prohibited by the brief. Source review only; nothing was compiled or tested.
- Next worst problems found: other gesture/edit-mode transitions that navigate or change listing state should be checked for stale gesture ownership; context-menu scroll bounds should be confirmed against its projection.
- Future acceptance observations (not tests): verify repeated wheel input stays bounded; Escape then reopening overflow/place menus opens correctly with no stale target; Ctrl+T/Ctrl+W during marquee restores prior selection and subsequent gestures affect only the active tab.
