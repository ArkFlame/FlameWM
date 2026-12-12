V21-DONE
# L139-settings-nav-keyed

## Ownership
May edit crates/flamewm-settings/src/app_impl_*.rs (preserve committed grouped-search code). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Settings nav hover: move one hover fill node; skip row rewrite when hovered row unchanged.

## Evidence

- Route: FlameWM source-first, semantic modularization, Rust systems; task is within the existing settings owner and introduces no new crate edge or native boundary.
- Current source: `app_impl_2.rs` `sync_nodes` and `keyed_section` show full sync previously moved `nav-selection` every time, while keyed nav rows already exclude hover state. `app_impl_1.rs::handle_action` returns before page projection for non-release actions, so nav hover does not rewrite page rows.
- Existing hover: `ui/settings.css` `.nav-row:hover` supplies hover fill directly; no settings application hover state is needed. Search of `.vendor` found no directly applicable settings-navigation mechanism to adapt.
- Decision: key the selection-position write on the active navigation index using the existing successful-projection cache; keep hover presentation and row projection separate.

## Status

Status: landed.

Files changed:
- `crates/flamewm-settings/src/app_impl_2.rs`: add a keyed navigation-selection-position projection shared by both sync paths.
- `crates/flamewm-settings/src/app_impl_1.rs`: use keyed projection for page-switch sync instead of unconditionally moving the selection node.
- `docs/fusion/v21-units/L139-settings-nav-keyed.md`: record evidence, outcome, and future observations.

Blockers: source-only task forbids compilation and tests; no runtime evidence was gathered. The existing per-application keyed cache assumes the settings document remains stable for the application's lifetime; if the document can be replaced independently, its revision must join the cache key or trigger cache invalidation.

Next worst problems found: none source-confirmed within this narrowly owned navigation path after row projection and selection-position writes are keyed. Hover uses renderer CSS and does not invoke the application sync path.

Future acceptance observations: repeated full/page syncs at one selected index leave the selection node untouched; changing the selected page positions it once; query filtering still hides the selection overlay as before; pointer hover changes only the row hover fill and does not rewrite navigation row projection.
