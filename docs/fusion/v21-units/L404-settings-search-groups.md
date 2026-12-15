V21-DONE
# L404 settings grouped search results

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: search should show matching rows grouped by page heading (page title, then matched rows) rather than a flat list; find the search filter and add group headings using existing row/nav classes.

## Evidence

- Route: FlameWM settings UI source/call-path work. Loaded `flamewm-source-first`,
  `flamewm-semantic-modularization`, `flamewm-rust-systems`, `flamewm-reference-mining`,
  `lean-code`, and `no-adhoc-scripts`.
- Current search owner: `crates/flamewm-settings/src/app_impl_2.rs::project_nav_search`
  projects per-page row visibility and group headings/counts; `search_field.rs::SearchNeedle`
  indexes page titles and setting-field terms. `app_impl_1.rs::sync_page` and
  `app_impl_2.rs::sync_nodes` call that projection. Prior markup placed all headings before
  every matching page row, so results were not visually grouped.
- Reference checked: `.vendor/plasma-desktop/applets/kickoff/SectionView.qml` (repository
  revision unavailable from permitted read-only source tools; file declares GPL-2.0-or-later).
  It renders section labels on grouped launcher delegates, but is not settings search and
  supplied no behavior to adapt.

## Status

Landed useful source change; no blockers to the scoped markup fix.

Files changed:
- `ui/settings.html` — place each existing page heading/count immediately before its matching
  navigable page row, preserving existing IDs, actions, and classes.
- `docs/fusion/v21-units/L404-settings-search-groups.md` — record evidence, status, and follow-up.

Next worst problems found:
- Search matches curated field-label terms but displays only the page navigation row; there are
  no per-setting result rows or deep links. Add those only with canonical setting identities and
  real navigation targets, not decorative or nonfunctional matches.

Future acceptance observations (not tests):
- Matching groups appear in page order, each heading immediately precedes its matching page row,
  and nonmatching groups stay hidden.
- Clearing the query restores the original compact sidebar and selected-row placement; unmatched
  queries retain the existing empty state and search focus behavior.
- Querying a setting label presents a truthful matched setting affordance or explicitly remains
  page-level navigation until deep links exist.

Verification: source inspection only. No builds, tests, or application runs were performed, as
required by the source-only brief.
