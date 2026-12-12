V21-DONE
# L98-start-search-ranking

## Ownership
Sole writer: crates/flamewm-shell/src/app/start_view.rs (search part) and crates/flamewm-shell-core/src/start*.rs. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Start menu search: ranking is by plain substring? Implement prefix > word-start > substring > fuzzy scoring for app names and keywords, stable tie-break by recent use then name, recompute only when the query string changes (memo last query + results).

## Evidence

- `crates/flamewm-shell-core/src/start_menu.rs`: `filter_indices` now ranks application-name and keyword matches as prefix, word-start, substring, then ordered-subsequence fuzzy; score ties use name, id, then original index.
- `crates/flamewm-shell/src/launcher.rs::ordered_indices` sends non-empty launcher search through `filter_indices`. Start-menu search projection instead calls `query_view` / `filter_view`; it remains alphabetic and is not yet wired to ranking.
- Recent-launch ids are available to the launcher as a parameter, but there is no recency field/API in `StartModel` or the start-menu projection flow. No synthetic recency was added.
- No usable local `.vendor` precedent was present. The source comment points to `.vendor/vela-main/settings/qml/Main.qml`, but that path was absent.

## Completion capsule

- Status: partial; production ranking landed for launcher search only.
- Files changed: `crates/flamewm-shell-core/src/start_menu.rs` — added per-entry scoring and deterministic ranked `filter_indices`; this is wired to launcher search.
- Blockers: start-menu query APIs still use their prior alphabetic matching path; last-query/result memoization is not implemented; recent-use ranking has no authoritative source in the model/projection API.
- Next worst problems: unify start-menu query projection and launcher search on one ranked index path; add an owned cache invalidated by application-set changes; pass real recent-use authority into ranked results.
- Future acceptance observations: prefix results precede word-start, substring and fuzzy results across names/keywords; subsequence matching preserves character order; ties remain deterministic; unchanged queries do not recompute; replacing applications invalidates cached results; recent-use ties only change order when genuine recency data is supplied.
- Verification: nothing compiled or tested, per task constraints.
