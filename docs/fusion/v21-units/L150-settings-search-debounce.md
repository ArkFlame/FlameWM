V21-OPEN
# L150-settings-search-debounce

## Ownership
May edit crates/flamewm-settings/src/search_field.rs and app_impl_*.rs after re-reading (others edit these). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Settings search typing: one projection per input burst, cache lowercase haystacks per field.

## Evidence and outcome
- Current source trace: `app_impl_1.rs:205-210` sends each keyboard input event to `nav_search_text` and immediately calls `settle`; `app_impl_2.rs:340-347` mutates the query; `app_impl_2.rs:978-1052` projects it. Thus each input event reaches settle; source does not establish that multiple events are delivered in one batch.
- `SearchNeedle` folds/splits the query once (`search_field.rs:283-295`), and `FIELD_SEARCH` entries are already lowercase literals (`search_field.rs:7-274`), so a folded-haystack cache would duplicate static data.
- `project_nav_search` keys row projection on selection/query/accent (`app_impl_2.rs:987-1029`); `keyed_section` retries failed projection and skips unchanged revisions (`app_impl_2.rs:937-954`). It still separately computes counts, row match visibility, first focus match, and empty-state matching (`app_impl_2.rs:998-1045`).
- A real trailing debounce needs an event-loop scheduling/cancellation owner and lifecycle integration. The assigned paths do not expose that owner; adding a timer only in these search/projection helpers would not safely defer or flush `settle`, and could lose final query/focus/error behavior. No source change is safe on the evidence found.
- No production code change landed. Status remains `V21-OPEN`.
- Next worst source-confirmed issue: independently recomputed query results in `app_impl_2.rs:998-1045`. A shared per-query result projection may remove repeated static scans, but preserve counts, focus retargeting and write-failure retry semantics.

## Future acceptance observations
- For a rapid multi-character input burst, observe one navigation projection after the burst and ensure the final query is represented even if typing pauses immediately; this needs an event-loop-owned trailing schedule and cancellation path.
- Verify cached normalized haystacks are built once per field and invalidated only when their source changes; fields are static today.
- Preserve matching, group counts, focus movement, empty state, Escape/Enter behavior, and retry after document write failure.
- No compilation, tests, builds, or runtime checks were run or permitted for this source-only task.

## Evidence
- Status: partial; no useful production code landed, so `V21-OPEN` remains.
- Files changed: `docs/fusion/v21-units/L150-settings-search-debounce.md` — refreshed source trace, blocker, and future acceptance observations.
- Blockers: the input handler immediately settles per event; safe trailing coalescing requires an event-loop scheduling owner and lifecycle path beyond the assigned source helpers.
- Reference check: `.vendor/` contains no clearly relevant settings-search implementation inspected; no external precedent informed this result.
- No source files changed. The next worst source-confirmed issue and future acceptance observations are recorded above.
