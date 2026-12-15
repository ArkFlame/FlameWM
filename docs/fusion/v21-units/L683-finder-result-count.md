V21-OPEN
# L683 finder result count text

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: show a result count (e.g. '12 results') in an existing footer/status node when a query is non-empty, updated only when the count changes (compare to last projected usize). Skip if a count already exists.

## Evidence
- `crates/flamewm-finder/src/paint.rs:235-264` (`Finder::paint_query`): the existing `count` node shows the current result count for a non-empty query, including pluralization and no-result/singular cases, and is hidden for an empty query.
- `ui/finder/finder.html:4-6`: the `count` node is present beside the query field.
- `crates/flamewm-finder/src/paint.rs:588-605` (`Finder::paint_status`): footer `status` currently reports index walk/size state, cached by `(walking, truncated, len)`. The requested count is already displayed elsewhere, so the brief's skip condition applies.
- `crates/flamewm-finder/src/state.rs:78-177` (`Finder::rerank`) and `:241-258` (`Finder::set_query`, `Finder::item_count`): ranking and total current-view count paths read to confirm data flow; no additional count change required.
- Reference scan: no matching Finder result-count source was found under `.vendor/**`; no upstream behavior was used.

## Status
- Status: partial — no production change; the requested result-count behavior already exists in the query header, so adding it to the footer would duplicate it.
- Files changed:
  - `docs/fusion/v21-units/L683-finder-result-count.md` — recorded current-source evidence and outcome.
- Blockers: none; mission skipped by its explicit existing-count condition.
- Next worst problems found: none evaluated beyond this narrow count path.
- Future acceptance observations (not tests): on a non-empty query, confirm the displayed header count tracks current result changes and remains absent for the empty query; keep the footer focused on index status.
