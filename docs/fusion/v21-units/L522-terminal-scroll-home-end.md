V21-DONE
# L522 terminal ctrl-shift-up down jump prompt

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if Ctrl+Shift+Home / Ctrl+Shift+End jump the viewport to top of scrollback / bottom are unbound outside the alternate screen, bind them via view_offset using scrollback_len.

## Evidence and completion

- Source: `crates/flamewm-terminal/src/app/keyboard.rs`, `App::key`; Ctrl+Shift+Home/End now set `view_offset` to `scrollback_len()`/0 outside alternate screen and cancel pending scroll.
- Source: `crates/flamewm-terminal/src/keys.rs`, `shortcut`; these key chords were not consumed as existing shortcuts.
- Existing route order preserved: modal/search/settings handling occurs before the new key handling.
- Reference scan: no relevant terminal scroll implementation found in `.vendor` (`rg --files .vendor | rg -i 'terminal|konsole|vte'`); no upstream precedent used.
- Status: landed.
- Files changed: `crates/flamewm-terminal/src/app/keyboard.rs` — bind Ctrl+Shift+Home/End to scrollback top/live bottom; `docs/fusion/v21-units/L522-terminal-scroll-home-end.md` — record completion.
- Blockers: none.
- Next worst problems found: none in this bounded keyboard path.
- Future acceptance observations (not tests): Ctrl+Shift+Home reaches the oldest retained line; Ctrl+Shift+End returns to live bottom; both leave alternate-screen behavior untouched and cancel pending scroll.
- Verification: source inspection only; compilation and tests were forbidden and not run.
