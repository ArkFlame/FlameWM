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
* The `nav-rows` keyed projection owns row visibility in `app_impl_2.rs` and `app_impl_1.rs`; both now project group headings and counts using the same query key and move focus only from search or a page row to the first matching page.
* The shared integration was initially recorded in `L88-settings-search-groups.hub.md` and then applied by the parent; no external precedent was copied.

## Changed
* `crates/flamewm-settings/src/search_field.rs`: project matching pages with titles and compact counts.
* `ui/settings.html`: add per-page group heading/count nodes.
* `ui/settings.css`: style compact grouped-search headings.
* `crates/flamewm-settings/src/app_impl_2.rs`: project group visibility/count and first-match focus in `sync_nodes`.
* `crates/flamewm-settings/src/app_impl_1.rs`: keep page-switch `nav-rows` projection and focus behavior consistent.
* `crates/flamewm-settings/src/nodes.rs`: forward focus requests through failure-recording document access.
* `docs/fusion/v21-units/L88-settings-search-groups.hub.md`: record the shared integration request applied by the parent.

## Status / blockers
* Landed useful source implementation; `V21-DONE`.
* No source-only blockers remain. No tests/build/checks run, as explicitly forbidden. Nothing compiled or tested.

## Next worst source-confirmed problems
* Search metadata is a static `FIELD_SEARCH` index; keep it aligned with setting labels and keywords as pages evolve.

## Future acceptance observations (not tests)
* Matching searches display one header per matching page-group with compact counts.
* Keyboard focus lands on the first matching result when search results update.
* Unrelated focused controls retain focus, and empty/no-match searches clear all group headers without leaving stale counts.
