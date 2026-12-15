V21-DONE
# L364 explorer rename invalid chars

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/editing.rs: reject names that are empty, '.', '..', or contain '/' or NUL with an inline editor message before spawning the rename worker; keep editor open. Find existing validation and extend.

## Evidence
- `crates/flamewm-desktop-core/src/file_actions.rs:109-126`: shared validator already rejects all required invalid forms before either backend dispatches.
- `crates/flamewm-explorer/src/app/input.rs:124-133`: blur-triggered rename commit leaves `EditMode::Rename` active.
- No vendor precedent consulted; this uses the existing local validation-message path.

## Status: landed
- `crates/flamewm-explorer/src/app/editing.rs` — supplies an actionable invalid-name message; validation remains before dispatch and does not close the editor.
- Blockers: none.
- Next worst source-confirmed problems found: none investigated beyond this bounded unit.
- Future acceptance observations (not tests): for empty, `.`, `..`, slash, and NUL inputs, confirm the message is visible, typed text remains in the editor, and no rename operation is issued.
- Verification: source inspection only; no build or tests permitted.
