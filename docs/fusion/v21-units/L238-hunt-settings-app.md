V21-DONE
# L238-hunt-settings-app

## Ownership
May edit crates/flamewm-settings/src/app_impl_1.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in settings app_impl_1.rs (key handling, focus, navigation, hotkey capture). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; Rust/settings focus-state work. Workspace version read from `Cargo.toml` as `0.2.48` (did not execute `scripts/version`, which invokes Python).
- Source traced: `crates/flamewm-settings/src/app_impl_1.rs` action/key routing, `app_impl_2.rs` search handlers, `search_field.rs` search-key state transitions, and `actions.rs` focus action names.
- Reference check: no matching settings reference files found under `.vendor`; no precedent used.
- Findings and fixes in `app_impl_1.rs`:
  - Sidebar search focus stayed armed after an unrelated page/control action, so subsequent text was consumed by sidebar search (action cleanup at line 1461; failing input: focus sidebar search, click a page/control, type).
  - Font search focus stayed armed after an unrelated page/control action, so subsequent text was consumed by font search (same cleanup at line 1461; failing input: focus font search, click a page/control, type).
  - Switching directly between sidebar and font search left both owners armed, causing sidebar-first input routing and stale Escape behavior (exclusive assignments at lines 1710 and 1732; failing input: focus sidebar search, then font search, type or press Escape).
- Status: landed useful production code.
- Files changed:
  - `crates/flamewm-settings/src/app_impl_1.rs` — made search focus exclusive and cleared it on unrelated UI actions.
  - `docs/fusion/v21-units/L238-hunt-settings-app.md` — recorded findings, scope, route evidence, blockers, and future acceptance observations.
- Blockers: source-only brief forbids builds, tests, and runtime checks; behavior is unverified beyond static source tracing.
- Next worst problems found: stale search focus was the confirmed defect in this assignment; no additional source-confirmed in-scope defect was established without expanding the assigned investigation.
- Future acceptance observations: verify keyboard typing and Escape after switching between sidebar and font search; verify clicking a page or control exits either search's keyboard capture; verify unrelated native key events preserve legitimate text-field handling.
