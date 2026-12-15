V21-DONE
# L373 explorer rename error keeps detail

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never discard error text/diagnostics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/editing.rs: for invalid names (empty, '.', '..', '/' or NUL) show a specific message BEFORE calling rename; for IO errors keep e.to_string(). Do not replace existing error text.

Status: UNVERIFIED — invalid names now show a specific validation message before remote/local rename dispatch; other validation errors retain their existing display text.
Changed paths: `crates/flamewm-explorer/src/app/editing.rs` (specific invalid-name status); this unit ledger.
Blockers: Checks and compilation were expressly prohibited.
Next worst problems: None identified within this narrow brief.
Future acceptance: Confirm empty, '.', '..', '/', and NUL each surface the validation message without dispatch; confirm filesystem and remote rename failures retain their detailed errors.
