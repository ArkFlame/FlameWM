V21-DONE
# L515 settings escape back

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first; do not touch const arrays whose length is pinned). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings*: if Escape inside a settings detail page returns to the list/clears search before closing, verify; if not, implement with the existing navigation state.

## Result

Status: landed. Escape clears the sidebar filter and exits search focus whether still in the search field or after navigating to a filtered settings page.

Files changed:
- `crates/flamewm-settings/src/app_impl_1.rs` — clear a retained sidebar query on Escape after navigation from search results.
- `docs/fusion/v21-units/L515-settings-escape-back.md` — record source evidence, outcome, and future acceptance.

Evidence: `handle_key_event` in `app_impl_1.rs` handles Escape on key release after monitor/canvas cancellation and before focused-control handling. `SettingsAction::Page` updates the current page without clearing `nav_query`; after a search-result navigation, `nav_search_focused` is false while the query remains, so Escape previously did not clear the filtered sidebar. The Escape arm now handles either that retained query or active search focus and settles the document. Existing `controller/tests/close.rs` documents Escape not closing the window and the cleared-search projection; no tests were run.

Blockers: no source-only blocker. Build and runtime behavior remain unverified by instruction.

Next worst source-confirmed problems found: none established in this targeted navigation path.

Future acceptance observations (not tests): search for a settings page, navigate to it, press Escape and confirm the sidebar filter clears while the selected detail page remains open; verify focused empty/nonempty search behavior and that Escape does not close the window.
