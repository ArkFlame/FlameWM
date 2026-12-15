V21-DONE
# L541 explorer f3 find

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings that can steal typing). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/input.rs: if F3 does not open the search edit like Ctrl+F, bind it to the same begin_edit(EditMode::Search...) call; else bind Alt+Home to go to the home folder via the existing home navigation fn.

## Completion
- Status: landed (source-only; uncompiled and untested).
- Changed paths:
  - `crates/flamewm-explorer/src/app/input.rs` — F3 now opens the same search edit as Ctrl+F, preserving current search text.
  - `docs/fusion/v21-units/L541-explorer-f3-home.md` — recorded completion and source evidence.
- Evidence: current key-routing match was read after modal/editor handling; it had Ctrl+F but no F3 arm. `.vendor/**` was absent, so no external precedent consulted.
- Blockers: no source blocker. Required V21 workspace routing/version files `.opencode/HARNESS.md`, `.opencode/ROUTES.md` were absent; repository version was not executed because the supplied `scripts/version` invokes prohibited Python. No compile, tests, git, or runtime checks per brief.
- Next worst problems found: none investigated; scope was the specified F3/home fallback.
- Future acceptance observations: F3 and Ctrl+F should both focus the search editor with the current query; modal dialogs and active text edits must continue to retain key priority.
