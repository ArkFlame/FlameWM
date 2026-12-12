# L88 shared implementation request

Owner: `crates/flamewm-settings/src/app_impl_2.rs` and `app_impl_1.rs`.

1. Import/use `field_match_groups` in `sync_nodes`. In the existing `nav-rows` `keyed_section`, hash the current query (already included) and project every `nav-group-{slug}` visibility and `nav-group-count-{slug}` compact count text from matching page groups; hide all groups for empty query. The query key must ensure group state is refreshed with row state.
2. Before processing changed `nav-rows`, capture whether `focused_action()` belongs to a `settings.page.*` row. After projecting visibility, if filtering and the prior focus was a page row (or the search field owns focus), call `set_focus_node(Some("nav-{slug}"))` for `nav_first_match(query).or_else(|| field_first_match(query))`. Do not steal focus from unrelated controls. Ensure `NodeFailures` forwards `set_focus_node` if this projection uses it.
3. In `sync_page`, use the same keyed `nav-rows` section to project group visibility/count, matching `sync_nodes` semantics.

Current unit scope forbids editing those shared Rust files. This exact integration is necessary to activate the page grouping/count nodes and first-match keyboard focus.
