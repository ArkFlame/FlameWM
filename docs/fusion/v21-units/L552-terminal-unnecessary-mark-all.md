V21-OPEN
# L552 terminal dirty rows

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Never trade visible cadence for CPU. Every change must be provably behavior-preserving or a clear user-visible fix, with the exact file:line evidence of the defect written in the unit file BEFORE editing. If you cannot find a real defect after bounded reading (max 6 files), record exactly what you read and leave the unit V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: find where a full-grid repaint or full row-hash is done although screen tracks dirty rows (rg mark_all, dirty); remove ONE unnecessary mark_all/full-iteration call site only if the dirty set is already authoritative there (read the callers). Record evidence first.

## Evidence

- Route: loaded `no-adhoc-scripts`, `flamewm-source-first`, `lean-code`, and `flamewm-rust-systems`. Source-only limits followed; no build, test, run, git, Python, or reference corpus operation.
- Read `crates/flamewm-terminal/src/screen.rs` (dirty tracking and `clear_scrollback`, `resize`, `switch_alt`), `view.rs` (`RunCache::update`, `top_line`), `app/keyboard.rs` (`clear_scrollback` caller), and `app/overlay.rs` (generation-keyed find-highlight cache).
- `screen.rs:279`: `clear_scrollback` changes scrollback/absolute row mapping and calls `mark_all`. Its caller resets view offset and selection, but `RunCache` may have cached history rows; `view.rs` only reuses on offset movement when its row mapping is valid. The full invalidation is therefore required when the prior viewport included history. `generation` also invalidates the find-highlight cache (`overlay.rs:269`).
- `screen.rs:461` resize and `screen.rs:732` alternate-screen switch remap/replace every visible line; their full invalidations are required. `take_dirty_into` scans the per-row bitmap to enumerate dirty indices (`screen.rs:221-233`); callers consume that list in `RunCache::update` (`view.rs:282, 379-381`). The scan is part of the current bitmap representation, not a redundant full-row hash/repaint site.
- No source-confirmed unnecessary `mark_all` or redundant full iteration was found in this bounded inspection. No production source was edited. `.vendor` precedent was not needed because no implementation change was justified.
- Version value was not executed/read from `scripts/version`: its command invokes Python, prohibited by this assignment.

## Status

- Status: partial (no production defect found; intentionally left `V21-OPEN`).
- Files changed:
  - `docs/fusion/v21-units/L552-terminal-unnecessary-mark-all.md` — records source review, route, and rationale for leaving the unit open.
- Blockers: none; bounded source inspection found no safe candidate.
- Next worst problems found: none established by this targeted review.
- Future acceptance observations (not tests): only consider changing `clear_scrollback` invalidation if the caller/API can prove the visible viewport contains only unchanged live rows; preserve correct history-to-live row remapping, selection cleanup, and generation-based overlay invalidation.
