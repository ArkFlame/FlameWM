V21-DONE
# L6x-settings-nav-cache

## Ownership
`crates/flamewm-settings/src/app_impl_1.rs` and `app_impl_2.rs`; source-only.

## Mission
Inspect settings navigation projection and its consumers after L56. Confirm
cache keys cover every visual input and that failed writes invalidate cached
sections; identify one next source-confirmed avoidable projection cost and
implement a complete bounded fix if safe.

## Constraints
No builds, tests, test authoring, application launches, profiling, Python, or
runtime claims. Do not widen ownership into shared UI or navigation contracts
without an exact hub request.

## Acceptance
Page changes with unchanged selected row/accent/query skip redundant nav-row
writes. Selection, query, accent, and failed document writes still cause
correct projection on the next eligible sync. Parent performs static review;
runtime acceptance remains deferred.

## Status

Landed and parent-review repair applied (source-only; runtime acceptance
deferred).

## Changed files

- `crates/flamewm-settings/src/app_impl_1.rs` — page-only projection shares
  `nav-rows` keyed section with full sync and projects both row visibility and
  selected-row ink before the key can be recorded; key includes selection,
  query, and accent.

## Evidence

- `app_impl_1.rs::sync_page` keys by selected page slug, filtering/query, and
  accent; it previously used separate `nav-page-rows` cache state.
- `app_impl_2.rs::sync_nodes` writes row visibility and selected-row foreground
  with matching inputs. `sync` clears section revisions on failed document
  writes, so the shared nav key retries after failure.
- Parent review identified that the first page-only closure projected ink only
  while marking the full nav key valid. Repaired it to project visibility and
  ink together, matching the full-sync projection.
- `nodes.rs::NodeFailures` records rejected writes while allowing remaining
  projection operations to proceed.
- Page/appearance-tab actions route through `sync_page`; query edits and
  settings changes route through settle/full sync.
- No useful `.vendor` settings-navigation precedent found in the bounded search;
  no reference-derived behavior was used.
- Route: source-first and Rust systems; parallel-execution loaded per route;
  no-adhoc-scripts loaded as required.

## Commands and verification

- Read-only source inspection with Read/rg; `.vendor` search timed out.
- No builds, tests, formatting, application launches, or runtime checks run
  (explicitly prohibited).

## Blockers and risks

- Static parent review remains required; correctness relies on the `nav-rows`
  key staying equivalent across both projection paths.

## Next source-confirmed issue

- `sync_nodes` unconditionally writes navigation selection position,
  selection visibility, empty-state visibility, and search text on every full
  sync. A keyed projection could avoid those writes, but needs a shared cache
  input contract for query and focus state; deferred from this bounded fix.

## Future observable acceptance

- Change pages repeatedly while selected row, accent, and query remain stable:
  the shared keyed section skips redundant writes only after complete projection.
- Change selection/query/accent and confirm the next sync updates rows.
- Reject one document row write and confirm the following eligible sync retries
  nav rows and restores correct visibility/ink.
