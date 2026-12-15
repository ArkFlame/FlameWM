V21-DONE
# L775 finder result count

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~50 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, routing/caches, constants, existing key semantics, or move logic between functions; no new Cargo deps; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part before UI edits. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Finder: show 'N results' text in an existing status/footer node if one exists and count is already known at paint; do not add new allocations per paint (cache string on query change).

Evidence before edits: `crates/flamewm-finder/src/paint.rs:215-264` shows `paint_query` already writes the existing `count` node but constructs a fresh `String` every paint; `crates/flamewm-finder/src/lib.rs:218-231` is the `Finder` cache-field owner; `crates/flamewm-finder/src/state.rs:242-258` updates query/results and exposes the currently known counts. `paint_query` is called only by `paint` (`paint.rs:216-219`). The reference HTML has no Finder panel; its panels are illustrative and require no UI change.

Status: landed.

Files changed:
- `crates/flamewm-finder/src/lib.rs`: added cached count key and label storage to `Finder`.
- `crates/flamewm-finder/src/state.rs`: initialized the count cache.
- `crates/flamewm-finder/src/paint.rs`: reused count text across paints and rebuilt it only when query or known count changes.

Blockers: none for this source-only change. Nothing was compiled or tested.

Next worst source-confirmed problem: `paint_query` still calls `item_count()` for every paint; in scope mode that computes folder choices and may touch filesystem state. Investigate a bounded cached scope count and its invalidation before changing behavior.

Future acceptance observations: repeated paints with unchanged query/count retain the same cached label without a new count-string allocation; query edits and asynchronous result-count changes update the label; zero, singular, plural, command, folder, and empty-query presentations remain accurate.
