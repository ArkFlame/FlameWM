V21-DONE
# L216-hunt-finder-search

## Ownership
May edit crates/flamewm-finder/src/search.rs (or the file that ranks results). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in finder ranking and query parsing (unicode, empty query, prefix modes). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Do not report that things already work; keep reading until you have three.

## Evidence

- `crates/flamewm-finder/src/search.rs:338-368`: `highlight_ranges_into` previously checked only that the complete lowercase string had the same byte length as the original. For `name = "ẞİ"` and term `"i"`, lowercase is `"ßi\u{307}"`, also five bytes, but the term range starts inside the original `ẞ` UTF-8 encoding; slicing the original name at that byte offset could panic. Lowercase each scalar and skip highlighting if any scalar expands or changes byte width.
- `crates/flamewm-finder/src/search.rs:254-268`: the empty/recent view cloned and returned every indexed/document row, although `Hits` documents a display cap. With more than 200 recent/document entries, it needlessly retained and exposed every row to the display path. Preserve the full `total` while limiting displayed indices.
- `crates/flamewm-finder/src/search.rs:254-308`: `rank_pool` accepted any slice whose positions were a superset of the true matches, but repeated positions were visited repeatedly. For a pool `[0, 0]` matching entry 0, `total`, `matches`, and displayed hits could count that one entry twice. Deduplicate pool positions before scoring.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; handoff route is All FlameWM work plus Rust ownership; only `search.rs` and this assigned unit file are changed. Read the version source (`scripts/version`) but did not execute it because it invokes Python, which this brief forbids. No applicable Finder ranking precedent was found by the scoped `.vendor` search; no vendor behavior was used.

## Delivery

- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-finder/src/search.rs` — guard Unicode highlight byte boundaries, cap empty-view rows, and ignore duplicate pool positions.
  - `docs/fusion/v21-units/L216-hunt-finder-search.md` — record root causes, failing inputs, route evidence, and deferred acceptance.
- Blockers: none for source-only implementation; build and runtime behavior remain unverified by instruction.
- Next worst problems found: none claimed beyond the three defects above; further ranking/parsing defects need fresh source evidence.
- Future acceptance observations (not tests): `ẞİ` with term `i` must not panic or produce invalid UTF-8 ranges; an empty view over more than 200 entries must retain the accurate total while exposing at most 200 indices; duplicate pool positions must not inflate counts or repeat hits.
