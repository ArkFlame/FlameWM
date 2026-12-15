V21-DONE
# L532 terminal ctrl-shift-up prev prompt

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if Ctrl+Shift+Up/Down scrolls the viewport by one line (outside alt screen) and is unbound, bind via view_offset clamped to scrollback_len, cancel scroll animation like the Shift+PageUp arm.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-terminal/src/app/keyboard.rs`: bind Ctrl+Shift+Up/Down to one-line scrollback movement outside alternate screen; clamp offset and cancel active scroll animation.
- Blockers: none for the source change. Compilation and runtime behavior remain unverified under the source-only restriction.
- Next worst problems found: none evaluated; this bounded task did not continue subsystem discovery.
- Future acceptance observations: on the primary screen, Up advances one scrollback line and Down retreats one, bounded at both ends; alternate-screen and modified-key child input remain unaffected; active glide stops immediately.
