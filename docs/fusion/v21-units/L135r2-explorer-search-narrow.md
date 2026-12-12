V21-DONE
# L135r2-explorer-search-narrow

## Ownership (EXTENDED)
You may edit crates/flamewm-explorer/src/app/navigation.rs, crates/flamewm-explorer/src/search*.rs and crates/flamewm-explorer/src/app/mod.rs for wiring. Re-read first.

## Mission
At navigation.rs:41-43 a new query discards all visible rows and restarts the root walk. When the new query extends the previous one (starts_with, same root), keep the prior hits filtered by the new query immediately and still run the walk only to add late matches; an unrelated query starts fresh; late batches from a stale query id are ignored.

## Evidence

- Active source: `crates/flamewm-explorer/src/app/navigation.rs` owns query starts and streamed result projection; `crates/flamewm-explorer/src/search.rs` owns case-insensitive match semantics, worker root identity, cancellation IDs, and stale-event filtering.
- Refinement uses the exact prior worker root plus the existing case-insensitive query matching semantics. Previously displayed hits are immediately filtered; the replacement walk runs normally and duplicate paths are not appended. Both batch and completion events are checked against the current UI search ID.
- Reference-first check: searched `.vendor/plasma-desktop/desktoppackage/contents/explorer/WidgetExplorer.qml` for search behavior. It concerns widget search, not filesystem search, so no reference behavior was used or adapted; no revision/license claim is applicable.

## Completion

- Status: landed (source-only implementation; unverified).
- Files changed:
  - `crates/flamewm-explorer/src/app/navigation.rs` — preserve matching rows during same-root query refinement, merge late results by path, and explicitly reject stale events.
  - `crates/flamewm-explorer/src/search.rs` — expose case-insensitive query-extension semantics and retain exact worker root identity.
  - `docs/fusion/v21-units/L135r2-explorer-search-narrow.md` — record evidence, limits, and acceptance observations.
- Blockers: source-only brief prohibits builds and tests; no runtime validation was performed.
- Next worst problems found: none confirmed within this narrow search path.
- Future acceptance observations (not tests): refining on the same root immediately retains only matching old hits; the new walk adds unseen matches without duplicates; an unrelated query or different root shows no prior hits; a late batch/completion for an older ID cannot change current rows, status, or running state.
