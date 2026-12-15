V21-DONE
# L356 settings search empty state

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings/src/** and ui/settings.html: a search with no matches must show a compact empty-state row ('No settings match') and restore the page when cleared. Find whether it exists; implement the missing part wired to the search handler.

## Evidence

- `crates/flamewm-settings/src/app_impl_2.rs`: `project_nav_search` already hides unmatched sidebar rows, shows `nav-empty` only for an active unmatched query, and restores rows when filtering clears.
- `crates/flamewm-settings/src/controller/tests/nav_search.rs` already specifies no-match visibility and restoration; not run or changed.
- No vendor reference was needed: the behavior existed and the missing contract was the empty-state label.

## Status: landed

- `ui/settings.html` — changed the existing compact, live `role="status"` empty-state row to “No settings match”.
- `docs/fusion/v21-units/L356-settings-search-empty.md` — recorded source evidence and completion.
- Blockers: none.
- Next worst source-confirmed problem: `search_field.rs` keeps a manually maintained control-label index which can drift from the rendered settings labels.
- Future acceptance observations: unmatched active query announces “No settings match”; clearing the query restores sidebar page rows and selection; a matching query does not show the empty state.
