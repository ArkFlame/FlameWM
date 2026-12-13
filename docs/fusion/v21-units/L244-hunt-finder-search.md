V21-DONE
# L244-hunt-finder-search

## Ownership
May edit crates/flamewm-finder/src/search.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in finder search ranking and query edge cases. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first` (current path, callers, and ownership inspected); `flamewm-semantic-modularization` (kept behavior in existing `flamewm-finder::search` owner); `lean-code`; `no-adhoc-scripts`. Rust/search logic required no new dependencies or shared API.
- Version/constraints: workspace `0.2.48`, Rust 2024, MSRV 1.89. Source-only restrictions followed; no build, test, runtime, profiling, Python, or Git command.
- Current source: `crates/flamewm-finder/src/search.rs` (whole file), `crates/flamewm-finder/src/index.rs`, and `crates/flamewm-finder/src/state.rs`. `Finder::rerank` passes cached match indices; `Index` exposes `entries`, `docs`, and `recent` publicly.
- Defects fixed in `crates/flamewm-finder/src/search.rs`:
  - `term_score` previously sliced `lower[name_at..]` unchecked. A malformed/publicly-mutated entry with `name_at > lower.len()` (or inside a UTF-8 code point) panicked during a nonempty search. `get` now returns `None`.
  - Empty-query ranking copied document indices without deduplicating them. `docs = [0, 0]` yielded the same file twice. Document positions now enter the result once.
  - Empty-query ranking trusted externally stale/out-of-range `docs` and `recent` positions. For `entries.len() == 1` and either vector containing `1`, the result exposed an invalid position; both projections now discard out-of-range entries.
- Reference-first check: inspected `.vendor/plasma-desktop/kcms/baloo/filteredfoldermodel.cpp`; header identifies LGPL-2.1-or-later. It was not relevant to these pure ranking/index-integrity defects, so no behavior was adopted. Exact vendor revision was not inspected because Git commands are prohibited.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-finder/src/search.rs` — bound malformed name offsets and make empty-query document/recent projections unique and index-safe.
  - `docs/fusion/v21-units/L244-hunt-finder-search.md` — record scope, evidence, fixes, and deferred acceptance.
- Blockers: compilation and tests explicitly prohibited by the task; runtime behavior remains unverified.
- Next worst source-confirmed problems: no additional independently actionable defect confirmed within the assigned search module in this pass. Existing query/score ranking policy and cache-generation behavior need future validation against user-facing edge cases.
- Future acceptance observations (not tests): malformed name offsets return no score instead of panicking; duplicate recent-document positions display once; stale out-of-range recent/document positions never escape as hits; typed search retains full-scan and narrowed-pool equivalence.
