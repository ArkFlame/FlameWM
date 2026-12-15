V21-DONE
# L534 finder tab completes scope

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: if Tab with a Scope item highlighted writes the scope into the query (like Enter) and is unbound, bind via existing activate path; verify no conflict with focus cycling.

## Evidence

- Route: `flamewm-source-first` and `flamewm-rust-systems`; required source and Rust ownership routes loaded.
- Source: `input.rs::Finder::key` maps unshifted Tab to `Command::Actions` only after overlay permission checks; `keys.rs::command` keeps Shift+Tab as `Previous`; `state.rs::activate_selected` already routes `Item::Scope` to `set_query(choice.query)`.
- `.vendor/**` contained no files in the local reference search; no precedent used.

## Status

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-finder/src/input.rs` — activate highlighted Scope on unshifted Tab; retain existing Tab action-sheet behavior for other rows and Shift+Tab navigation.
  - `docs/fusion/v21-units/L534-finder-tab-complete.md` — record route, evidence, completion, and deferred acceptance.
- Blockers: none for source change; compilation and runtime behavior remain unverified by instruction.
- Next worst problems found: none investigated beyond this targeted assignment.
- Future acceptance observations (not tests): with a Scope selected, Tab updates query through the existing activation path; with Entry/App selected, Tab still opens/closes the action sheet; Shift+Tab still moves to the previous result; modal overlay key gating remains unchanged.
