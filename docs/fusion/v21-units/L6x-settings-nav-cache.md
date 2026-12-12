V21-OPEN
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
