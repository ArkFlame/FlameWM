V21-DONE
# L502 task-manager end-task key

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-task-manager/src/app.rs: if Delete on the selected process does not open the existing end-task confirmation (reuse the same confirm path as the button), wire it inside the non-search key match.

Status: landed.
Files changed:
- `crates/flamewm-task-manager/src/app.rs` — map Delete in non-search mode to the existing terminate confirmation.
Blockers: none.
Next worst problems found: none investigated; scope was limited to this key binding.
Future acceptance observations: with a process selected, Delete opens the same identity-bound terminate confirmation as the existing end-task action; search and already-open confirmation handling remain unchanged.
