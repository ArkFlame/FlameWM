V21-DONE
# L514 finder ctrl-a select query

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first; do not touch const arrays whose length is pinned). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: if Ctrl+A in the search box does not select the whole query (or move caret to start), implement with the existing editing helpers; else check Ctrl+W word delete and implement if missing.

## Status
- Landed: Ctrl+W deletes the final query word and adjacent trailing whitespace, with Unicode whitespace handling. Ctrl+A/select-all was not added: Finder exposes a query string, not a caret or selection model.
- Changed `crates/flamewm-finder/src/keys.rs`: map Ctrl+W to a dedicated editing command.
- Changed `crates/flamewm-finder/src/input.rs`: apply word deletion only through the existing normal-overlay command route and refresh the query.
- Next worst problem: Ctrl+A cannot select/move a caret because query editing currently has no selection/caret state or consumer.
- Future acceptance observations (not tests): empty query remains empty; final word and trailing whitespace are removed; word boundary whitespace is retained; modal overlays continue to filter editing commands.
- Blockers: no source-only blocker for Ctrl+W. Build and tests were explicitly prohibited and not run.
