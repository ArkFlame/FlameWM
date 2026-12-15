V21-OPEN
# L333 terminal dirty rows

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages, never change renderer damage semantics (no full-dirty on scroll), never rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal/src/**: track dirty rows per PTY output batch (set bits for rows touched by print/erase/scroll) and repaint only dirty rows; identical output (same bytes causing no cell change) must not mark dirty. Find the first path that marks the whole screen dirty (rg dirty, full) for a small write and narrow it.

## Evidence
- No `.vendor` precedent used; current source already implements row-granular dirty tracking and unchanged ASCII-run suppression.
- Read `crates/flamewm-terminal/src/screen.rs` functions `row_mut`, `take_dirty_into`, `mark_all`, `Perform::print`, `Perform::print_ascii`; read `crates/flamewm-terminal/src/view.rs` `RunCache::update`. `print_ascii` compares incoming cells before calling `row_mut`; `take_dirty_into` forwards exact rows; `RunCache::update` consumes those rows for partial rebuilds. Full invalidation is reserved for wholesale screen changes.

## Status
- Status: partial (no production defect was source-confirmed; no code landed).
- Files changed: none.
- Blockers: no actionable whole-screen dirty mark was found for a small unchanged/ordinary ASCII write in the inspected path. PTY batch/callers and all erase/scroll paths were not exhaustively traced.
- Next worst problems found: complete caller tracing from PTY output batching through render submission; inspect cell-level Unicode/erase paths for false dirty marking.
- Future acceptance observations: identical PTY bytes leave dirty rows empty; a small write/erase rebuilds only affected rows; scroll preserves existing renderer damage semantics; visible terminal updates remain immediate.
