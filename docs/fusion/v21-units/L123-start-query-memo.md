V21-DONE
# L123-start-query-memo

## Ownership
May edit crates/flamewm-shell/src/app/start_view.rs and flamewm-shell-core start code. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Memoize Start search results per query string and apps revision; typing a char reuses the narrowed prior result set.

## Evidence
- `crates/flamewm-shell-core/src/start_menu.rs:342-352, 506-539`: one ranked-query cache keyed by normalized query and category; app/favorite changes invalidate it and model generations change.
- `crates/flamewm-shell-core/src/start_menu.rs:515-539`: typed-prefix continuation now scores and reranks only indices from the immediately previous matching query; query shortening, replacement, or category changes use the full sorted index. Scores are recomputed, preserving ranking.
- Reference consulted: `.vendor/vela-main/settings/qml/Main.qml` (revision/license not recorded locally); normalize once and filter a precomputed index. Used only as design precedent, not copied.
- Route evidence: FlameWM source-first and no-adhoc-scripts skills loaded; L123 source-only brief; no build/test/runtime operations permitted.

## Completion
- Status: landed (source change; unverified by design).
- Files changed:
  - `crates/flamewm-shell-core/src/start_menu.rs` — continue ranked searches from prior results when the normalized query grows by a prefix.
  - `docs/fusion/v21-units/L123-start-query-memo.md` — record source evidence, scope, and future acceptance observations.
- Blockers: no source blocker; compile/runtime verification is expressly prohibited by the brief.
- Next worst problems found: no additional issue assessed within this brief.
- Future acceptance observations (not tests): typing successive characters in one category should narrow candidate scoring while preserving exact result order; shortening/replacing query or changing category must use full candidates; app-set/favorites changes must not reuse stale indices; empty query must restore complete results.
