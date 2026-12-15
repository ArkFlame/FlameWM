V21-DONE
# L521 explorer f4 or ctrl-shift-t reopen

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/input.rs: if Ctrl+W closes the tab and Ctrl+Tab / Ctrl+Shift+Tab cycle tabs, verify; implement whichever of these three is missing using existing model tab fns.

## Evidence

- Active source: `crates/flamewm-explorer/src/app/input.rs` `key_inner` had Ctrl+W but no Ctrl+Tab arms; chooser, edit-field, and dialog modal handling return before the normal shortcut match. `crates/flamewm-explorer/src/lib.rs` `switch_tab` validates the index and releases the prior tab listing; the caller must rescan.
- Reference: `.vendor/vela-main/explorer/qml/Main.qml:113-114` advances and reverses the current tab index for Ctrl+Tab and Ctrl+Shift+Tab. Revision is unavailable without Git (forbidden); `.vendor/vela-main/README.md:17` identifies GPL-3.0-or-later. No code copied.

Status: landed

Files changed:
- `crates/flamewm-explorer/src/app/input.rs` — cycle tabs with Ctrl+Tab / Ctrl+Shift+Tab using `switch_tab` and rescan the activated tab.
- `docs/fusion/v21-units/L521-explorer-tab-keys.md` — record evidence, status, limits, and future acceptance observations.

Blockers: none for source implementation; compilation and runtime behavior remain unverified by instruction.

Next worst source-confirmed problem: Ctrl+W calls `scan()` even when the last remaining tab cannot be closed (`input.rs:476`, `lib.rs:888`); avoid the redundant rescan while preserving the single-tab window.

Future acceptance observations: with multiple tabs, Ctrl+Tab activates the next tab and Ctrl+Shift+Tab activates the previous tab, wrapping at either end; the active directory contents refresh after switching; modal and text-editing shortcuts retain precedence; Ctrl+W still closes tabs without closing the last explorer tab.
