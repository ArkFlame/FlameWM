V21-DONE
# L631 finder empty-state text

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit/WM shortcuts; no whitespace-only edits; only edit templates the code actually loads. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: when a non-empty query has zero results, ensure a visible 'No results for <query>' row/text is projected; add if absent.

## Evidence before source edit
- `crates/flamewm-finder/src/paint.rs:324-335`: `paint_items` makes `#empty` visible when the list item count is zero, but projects the generic `"No files match"` for a non-empty file query.
- `ui/finder/finder.html:18`: the loaded `#empty-text` node exists inside `#empty`, so the current template already supports a query-specific visible message.

## Delivery
- Status: landed.
- Files changed:
  - `crates/flamewm-finder/src/paint.rs`: projects `No results for <query>` in the visible empty row when a non-empty Files-mode query has no rows; preserves the indexing message while a fresh empty index is being built.
  - `docs/fusion/v21-units/L631-finder-empty-state.md`: records source evidence, delivery status and deferred acceptance.
- Blockers: none. Version was not read because `scripts/version` invokes prohibited Python; no route evidence JSON was written because the task allows only owned unit documentation and production source.
- Next worst source-confirmed problems found: none within the assigned empty-state behavior. The separate count badge still says `No results` without the query, but the requested visible empty row now supplies the query-specific text.
- Future acceptance observations (not tests): enter a non-empty file query with zero rows and confirm the visible empty row says `No results for <query>`; clear the query and confirm the recent-view empty text; verify command/scope empty messages and the indexing message remain distinct.
