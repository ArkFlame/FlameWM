V21-DONE
# L546 explorer ctrl-shift-h or f10

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings that can steal typing). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/input.rs: if Alt+Enter opens properties for the selection and is unbound, bind to action_menu("properties") (single selection check exists in action_menu).

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs` — route Alt+Enter to the shared properties action, including its single-selection validation.
  - `docs/fusion/v21-units/L546-explorer-alt-enter-properties.md` — record completion and future acceptance observations.
- Blockers: none.
- Next worst problems found: none assessed; scope was this keybinding.
- Future acceptance observations: Alt+Enter on one selected item opens its properties; on multiple items it reports the existing single-item requirement; no selection remains a no-op. Modal and edit handling continues to take precedence.
- Evidence: current source showed the existing Alt+Enter branch directly called `open_properties` after `selected()`, while `action_menu` enforces the multi-selection constraint for `properties`. `.vendor/vela-main/explorer/qml/TabPage.qml` also contains an Alt+Enter properties action; exact vendor revision and license were not established, so no implementation detail was borrowed.
