V21-DONE
# L501 explorer ctrl-shift-c copy path

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/input.rs: if Ctrl+Shift+C (copy selected path to clipboard) is unbound, bind it to the existing copy-path menu command (rg copypath / copy_path in menus.rs); else pick Ctrl+D duplicate.

Status: landed. Added Ctrl+Shift+C to route through a new `copy_path` action; its worker publishes selected full paths as newline-separated text using the existing clipboard text API. Remote folders permit the same path-copy action.

Files changed:
- `crates/flamewm-explorer/src/app/input.rs` — bind Ctrl+Shift+C after modal/edit routing to copy selected paths.
- `crates/flamewm-explorer/src/app/menus.rs` — implement async system-text-clipboard publication for selected paths.
- `crates/flamewm-explorer/src/main.rs` — allow copy-path action in remote folders.
- `docs/fusion/v21-units/L501-explorer-copy-path-key.md` — record unit outcome and deferred acceptance.

Blockers: no compilation or runtime checks are permitted in this unit. No relevant `.vendor` precedent was found/used; the active clipboard API already provides `Clipboard::set_text`.

Next worst problems found: none investigated beyond the assigned shortcut.

Future acceptance observations (not tests): with no selection, the shortcut leaves clipboard and status unchanged; one or multiple selected local and remote entries publish their full paths as text; existing Ctrl+C continues to publish file-list clipboard data; modal/edit key handling remains dominant.
