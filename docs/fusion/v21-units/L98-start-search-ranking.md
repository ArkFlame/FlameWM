V21-DONE
# L98-start-search-ranking

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs (search part) and crates/flamewm-shell-core/src/start*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Start menu search: ranking is by plain substring? Implement prefix > word-start > substring > fuzzy scoring for app names and keywords, stable tie-break by recent use then name, recompute only when the query string changes (memo last query + results).

## Evidence

- `crates/flamewm-shell-core/src/start_menu.rs`: `filter_view`, `filtered_count`, `filtered_nth`, `filter_view_into`, `filter_indices`, and the free slice search now use the shared per-entry ranking. Start projection reaches these through `query_view` / `filter_view` and `filtered_nth`; alphabetical category and all-program listings remain unchanged.
- `StartModel::ranked_indices` memoizes normalized query + category + ordered indices. Repeated visible-row lookups reuse the ranking; category is part of the key, and app replacement / favorites changes invalidate the cache.
- Recent-launch ids are available to the launcher as a parameter, but there is no recency field/API in `StartModel` or the start-menu projection flow. No synthetic recency was added.
- No usable local `.vendor` precedent was present. The source comment points to `.vendor/vela-main/settings/qml/Main.qml`, but that path was absent.

## Completion capsule

- Status: partial; query ranking and memoization are wired throughout StartModel query APIs.
- Files changed: `crates/flamewm-shell-core/src/start_menu.rs` — added shared ranking and last normalized query/category result memo, invalidated by application/favorites changes; this unit document records evidence and the recency blocker.
- Blockers: no authoritative recent-use source is present in the StartModel/start projection APIs, so recency tie-breaking was not fabricated.
- Next worst problems: pass an owned recent-use ordering into StartModel query ranking once an authoritative source/API is available.
- Future acceptance observations: prefix results precede word-start, substring and fuzzy results across names/keywords; subsequence matching preserves character order; ties remain deterministic; unchanged queries do not recompute; replacing applications invalidates cached results; recent-use ties only change order when genuine recency data is supplied.
- Verification: nothing compiled or tested, per task constraints.
