V21-OPEN
# L503 terminal ctrl-shift-f find

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if Ctrl+Shift+F opening the existing pane search is unbound, add Shortcut variant bound to the existing search-open fn; update every exhaustive match.

## Evidence
- Current source already implements the requested shortcut: `src/keys.rs::shortcut`
  maps Ctrl+Shift+F to `Shortcut::Find`, and `src/app/keyboard.rs::shortcut`
  dispatches it to `open_find`.
- The keyboard path checks menu Escape and inline rename before shortcut routing;
  an open search receives other keys through `find_key`. `open_find` initializes
  pane search state, and `find_edit` recomputes matches through `search::find`.
- No reference material was needed because the requested behavior is already present.

## Status
- Status: partial; no production defect found within this assignment, so no code landed.
- Files changed: this unit file only — records source evidence and the unresolved task status.
- Blockers: requested Ctrl+Shift+F behavior is already wired; changing it would be speculative.
- Next worst problem found: find-query edits synchronously rescan all scrollback in
  `app/keyboard.rs::find_edit` via `search.rs::find`; evaluate only with a separately scoped
  performance/correctness brief.
- Future acceptance observations: Ctrl+Shift+F opens the focused pane's find bar;
  text edits, Enter/Shift+Enter navigation, Escape, and pane focus changes behave correctly.
