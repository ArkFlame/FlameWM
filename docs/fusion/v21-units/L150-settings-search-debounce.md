V21-OPEN
# L150-settings-search-debounce

## Ownership
May edit crates/flamewm-settings/src/search_field.rs and app_impl_*.rs after re-reading (others edit these). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Settings search typing: one projection per input burst, cache lowercase haystacks per field.

## Evidence and outcome
- Read the live search source at `crates/flamewm-settings/src/search_field.rs:286-332`: `FIELD_SEARCH` terms are already lowercase string literals. There are no field haystack folds to cache, so adding a folded-index alias would duplicate the same representation and was not retained.
- `crates/flamewm-settings/src/app_impl_2.rs:1005-1020` keys the navigation-row section by selected page, query, and accent; `keyed_section` skips its projection when the key is unchanged (`app_impl_2.rs:938-954`). This already avoids repeat row projection for identical inputs.
- Remaining work is outside a safe, source-confirmed fix in this unit: verify whether the live input dispatch coalesces a burst before `sync` and, if not, implement a deferred trailing projection at its actual event-loop owner. No caller was changed because this requires tracing dispatch ownership and lifecycle.
- No production code change landed. Status remains `V21-OPEN`; do not mark done.
- Next worst source-confirmed issue: search projections still traverse static page/field terms independently for groups, row visibility, focus target, and empty state (`app_impl_2.rs:1007-1077`). Consider a single query-result projection only after confirming it preserves row visibility, counts, focus, and error/retry behavior.

## Future acceptance observations
- For a rapid multi-character input burst, observe one navigation projection after the burst and ensure the final query is represented even if typing pauses immediately.
- Verify cached normalized haystacks are built once per field and invalidated only when their source changes; fields are static today.
- Preserve matching, group counts, focus movement, empty state, Escape/Enter behavior, and retry after document write failure.
- No compilation, tests, builds, or runtime checks were run or permitted for this source-only task.

## Evidence
- Status: partial; no useful production code landed, so `V21-OPEN` remains.
- Files changed: `docs/fusion/v21-units/L150-settings-search-debounce.md` — recorded source evidence, blocker, and future acceptance observations.
- Blockers: source evidence shows static field terms are already lowercase and unchanged navigation inputs already skip projection; tracing burst coalescing requires following dispatch to its event-loop owner.
- No source files changed. The next worst source-confirmed issue and future acceptance observations are recorded above.
