V21-OPEN
# L88-settings-search-groups

## Ownership
Sole writer: crates/flamewm-settings/src/search_field.rs and ui/settings.html. Re-read before each edit; minimal coherent change; land code and wire every caller; if a needed file is outside this list and no other unit names it, you may edit it (record it). Never stop for permission.

## Mission
Settings grouped search: results show section headers (group by page) with a compact count and keep keyboard focus on first match; reuse the keyed nav-row pattern from app_impl_*.rs; land projection and html.

## Evidence
* Active owner: `crates/flamewm-settings/src/search_field.rs`; search data lives in `FIELD_SEARCH`, and keyed projection is `SettingsApp::keyed_section` in `app_impl_2.rs`.
* `app_impl_1.rs:1159-1193` hashes projection inputs and calls `keyed_section` for `nav-rows`.
* `.vendor/**` has no applicable reference corpus in this checkout; no upstream path, revision, or license is available.
* Search row projection and shared `keyed_section` live in `app_impl_2.rs`, outside source ownership; first-match selection lives in `app_impl_2.rs`/`app_impl_1.rs`. Shared implementation request is in the unit hub.

## Changed
* `crates/flamewm-settings/src/search_field.rs`: project matching pages with titles and compact counts.
* `ui/settings.html`: add per-page group heading/count nodes.

## Status / blockers
* Partial pending hub integration: group nodes exist but require keyed runtime projection and first-match focus wiring.
* No tests/build/checks run, as explicitly forbidden. Nothing compiled or tested.

## Next worst source-confirmed problems
* Apply the shared Rust integration specified in `L88-settings-search-groups.hub.md`.

## Future acceptance observations (not tests)
* Matching searches display one header per matching page-group with compact counts.
* Keyboard focus lands on the first matching result when search results update.
