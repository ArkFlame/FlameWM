V21-DONE
# L443 terminal dirty-row coalescing

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it; edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: confirm PTY read bursts mark dirty rows as a bitset/range and the renderer receives at most one damage per frame. Find any place that marks the full screen dirty on a single-line change (cursor blink, scroll by one) and narrow it to the changed rows without changing output.

Status: partial — source review found no confirmed dirty-tracking defect; no production code landed.

Files changed:
- `docs/fusion/v21-units/L443-terminal-narrow-dirty.md` — recorded source evidence, unresolved runtime acceptance, and next inspection lead.

Evidence: `screen.rs` `row_mut`, `take_dirty_into`, `mark_all`, `scroll_up`, and `scroll_down` use a reusable per-row bitmap, clear it on take, and mark only the affected region for partial-region scrolling. Full-screen primary scroll sets `dirty_all` while accumulating `scroll_shift`; this is consumed by `view.rs` `RunCache::update`, which reuses shifted rows and rebuilds exposed rows plus changed/cursor rows when its reuse conditions hold. Cursor/selection movement separately marks old and new visible rows stale. `app/grid.rs` `grid_frame` passes the pane screen through `RunCache::update`; current source shows no one-line cursor-blink full-grid dirty mark. No reference precedent was needed or used.

Blockers: no direct runtime or frame-damage evidence is permitted in this source-only task, so the claim that a PTY read burst produces at most one renderer damage submission per frame remains unverified. No production issue was source-confirmed; leave `V21-OPEN`.

Next worst source lead: `app/grid.rs` `grid_frame` clones each cached pane row into its per-frame input list; establish whether that remains necessary after composition before proposing a change.

Future acceptance observations: exercise multi-row PTY bursts and confirm the cache consumes their dirty rows in one frame update; confirm cursor blink rebuilds only its row; confirm one-line scroll reuses unaffected cached rows while repainting the exposed row; observe actual renderer damage submission count and ensure no output, selection, cursor, or scrollback artifacts.
