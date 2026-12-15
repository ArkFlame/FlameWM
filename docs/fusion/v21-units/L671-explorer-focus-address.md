V21-DONE
# L671 explorer ctrl+l focus path

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: verify Ctrl+L and Alt+D focus the address bar editing mode; add the missing one(s) by calling the same function F4/Ctrl+L uses.

Evidence before edit: `crates/flamewm-explorer/src/app/input.rs:468-483` routes Ctrl+L and F6 to `begin_path_edit` but has no Alt+D arm; `crates/flamewm-explorer/src/app/address_bar.rs:3-13` defines the shared path-edit operation. Ctrl+L already works; Alt+D is the missing shortcut. `.vendor/**` has no files available to consult, so no upstream precedent was used.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs`: route Alt+D to the existing address-bar editing operation.
  - `docs/fusion/v21-units/L671-explorer-focus-address.md`: record source evidence and completion.
- Blockers: none.
- Next worst problems found: none assessed; this pass was limited to the address focus shortcut.
- Future acceptance observations: Alt+D enters the same editing mode as Ctrl+L/F6; existing active-path selection behavior remains intact. Verify interactively when runtime verification is permitted.
- Verification: source inspection only. Nothing was compiled or tested.
