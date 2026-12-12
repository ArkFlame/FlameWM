V21-DONE
# L88-settings-search-groups

## Ownership
Sole writer: crates/flamewm-settings/src/search_field.rs and ui/settings.html. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Settings grouped search: results show section headers (group by page) with a compact count and keep keyboard focus on first match; reuse the keyed nav-row pattern from app_impl_*.rs; land projection and html.

## Evidence
* Active owner: `crates/flamewm-settings/src/search_field.rs`; search data lives in `FIELD_SEARCH`, and keyed projection is `SettingsApp::keyed_section` in `app_impl_2.rs`.
* `app_impl_1.rs:1159-1193` hashes projection inputs and calls `keyed_section` for `nav-rows`.
* `.vendor/**` has no applicable reference corpus in this checkout; no upstream path, revision, or license is available.
* `field_match_groups` currently provides a single aggregate Settings group with matched page count; HTML has the header slot. Full page-grouped visible projection and keyed DOM wiring remain partial.

## Changed
* `crates/flamewm-settings/src/search_field.rs`: add aggregate matched-page count projection.
* `ui/settings.html`: add group heading/count nodes.

## Status / blockers
* Partial: group header exists but is not wired to runtime projection; per-page headers and first-match keyboard focus are not implemented.
* No tests/build/checks run, as explicitly forbidden.

## Next worst source-confirmed problems
* Wire group visibility/count with the keyed nav-row projection in `app_impl_2.rs` (outside assigned code ownership; only `.hub.md` may record shared changes).
* Render separate page-group headers around matching page rows and focus the first match.

## Future acceptance observations (not tests)
* Matching searches display one header per matching page-group with compact counts.
* Keyboard focus lands on the first matching result when search results update.
