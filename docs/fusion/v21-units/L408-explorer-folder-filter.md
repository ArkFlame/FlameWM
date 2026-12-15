V21-DONE
# L408 explorer search in folder

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: Ctrl+F filters the current folder listing live by case-insensitive substring in the existing model, Esc clears; find existing filter state and wire the missing key and projection.

## Evidence
- `crates/flamewm-explorer/src/lib.rs:581-668`: `Tab::search` already backs case-insensitive substring filtering, cached row indexes, and filtered navigation/selection.
- `crates/flamewm-explorer/src/app/input.rs:410-493`: Ctrl+F opened a search edit, but local listing filtering was not updated as keys changed; Escape only cleared recursive result state.
- `crates/flamewm-explorer/src/app/projection.rs:539-546`: search field and clear affordance were keyed to recursive search results, not the local listing query.
- Reference check: `.vendor/cosmic-epoch/cosmic-files/src/tab.rs` contains recursive-search mechanisms, not a matching folder filter contract; no behavior was borrowed. Exact source revision and license were not verified.

## Delivery
- Status: landed source changes; UNVERIFIED (source-only restriction).
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs` — update the existing folder filter on each search-field edit and clear it on Escape/clear action.
  - `crates/flamewm-explorer/src/app/editing.rs` — commit the search field to the current tab's filter rather than starting a recursive walk.
  - `crates/flamewm-explorer/src/app/projection.rs` — show the active local query and expose its clear control.
  - `docs/fusion/v21-units/L408-explorer-folder-filter.md` — record source evidence and delivery state.
- Blockers: none for source implementation; no compile or runtime confirmation permitted.
- Next worst source-confirmed problem: recursive Finder search currently shares the search field/state path with folder filtering; provide a distinct explicit affordance if recursive search must remain user-accessible.
- Future acceptance observations: Ctrl+F displays only current-folder names containing the query regardless of case; rows update immediately as characters are inserted/deleted; selection/navigation use filtered row order; Escape and clear restore the full listing; changing folders clears the local query.
