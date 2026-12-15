V21-DONE
# L531 explorer ctrl-i invert selection

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/input.rs + lib.rs: if Ctrl+Shift+A / Ctrl+I invert-selection is missing, add it next to select_all_filtered using the same Tab selection set; each new fn needs a caller.

Status: landed.
Files changed:
- `crates/flamewm-explorer/src/lib.rs` — added filtered-selection inversion while preserving selected paths outside the active filter; updates focus and range anchor.
- `crates/flamewm-explorer/src/app/input.rs` — wired Ctrl+Shift+A and Ctrl+I after edit and modal guards.
Evidence: inspected current `Tab::select_all_filtered` and `ExplorerApp::key_inner`; no inversion method or shortcuts existed. `.vendor` search found no applicable file-selection inversion precedent.
Blockers: none.
Next worst source-confirmed problems: none investigated beyond the assigned missing shortcut.
Future acceptance observations (not tests): with and without a search filter, invert only matching rows; preserve nonmatching selections; focus/anchor remains selected where possible; shortcuts do not act in edit or modal modes.
