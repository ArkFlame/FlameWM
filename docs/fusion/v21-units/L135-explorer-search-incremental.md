V21-DONE
# L135-explorer-search-incremental

## Ownership
May edit crates/flamewm-explorer/src/search*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer search: narrow prior results when the query extends the previous one; cancel the stale scan on a new query.

## Evidence
`crates/flamewm-explorer/src/search.rs` owns matching (`name_matches`), scan cancellation (`ScanGate`), and latest-job filtering (`SearchWorker::poll`). `app/navigation.rs::start_search` currently resets rows and starts a whole-tree walk per distinct query; its caller is outside this unit's allowed source paths.

## Shared hub request
Please assign the owning navigation unit to wire incremental narrowing: when same root/hidden setting and new trimmed query case-insensitively extends the prior query, cancel the current `SearchWorker` job, retain only existing rows whose names match the new query, and mark the retained rows as the complete narrowed result rather than starting another tree walk. For any other changed query, cancel and start fresh. Guard against stale events through worker job ids and preserve current result/status ordering semantics. This must be implemented in `app/navigation.rs`, which is outside this unit's source ownership.

## Report
- Status: partial; worker already cancels old scans and filters stale events, but cannot wire candidate narrowing within assigned file ownership.
- Changed files: this unit report only; no production source changed.
- Blocker: caller state and rendered result ownership are in `crates/flamewm-explorer/src/app/navigation.rs`.
- Next source-confirmed problem: new query discards all currently visible rows and starts another root walk (`navigation.rs:41-43`).
- Future acceptance observations (not tests): extending a query should immediately reduce visible rows to matching prior hits without a full-tree scan; unrelated query starts a fresh scan; late batches from cancelled jobs never alter current rows.
