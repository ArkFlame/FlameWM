V21-DONE
# L513 terminal ctrl-shift-minus split-less zoom

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first; do not touch const arrays whose length is pinned). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: if Ctrl+Minus / Ctrl+Plus font size shortcuts exist already (they do for change_font_size) skip; instead check Ctrl+Shift+K clear-scrollback: if unbound, bind to the existing scrollback clear fn (rg clear_scrollback).

## Evidence

- Route: FlameWM source-first; Rust systems; lean-code. Loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`.
- Version: `Cargo.toml` reports 0.2.48; `scripts/version` was read but not run because it invokes prohibited Python.
- Source scan: `crates/flamewm-terminal/src/keys.rs`, `app/keyboard.rs`, `screen.rs`, and `screen/history.rs`; `clear_scrollback` did not exist. Existing font shortcuts are in `app/keyboard.rs`.
- No `.vendor` precedent used; this is a local keybinding and screen-history operation.

## Status

- Status: landed (source-only; no verification runs permitted).
- Files changed:
  - `crates/flamewm-terminal/src/keys.rs` — maps Ctrl+Shift+K to `ClearScrollback`.
  - `crates/flamewm-terminal/src/app/keyboard.rs` — dispatches after menu/rename/search/settings handling; clears focused pane scroll view/selection and refreshes active find matches.
  - `crates/flamewm-terminal/src/screen.rs` — reclaims cleared history buffers and invalidates screen generation.
  - `docs/fusion/v21-units/L513-terminal-clear-scrollback.md` — records evidence and completion.
- Blockers: none.
- Next worst source-confirmed problems found: none assessed beyond this assigned shortcut; no broader terminal scan performed.
- Future acceptance observations (not tests): verify Ctrl+Shift+K clears primary scrollback, resets the viewport and selection, preserves live-grid contents, updates any open find results, and remains available while menu, rename, find, and settings modes retain their own key handling.
