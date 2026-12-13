V21-DONE
# L243-hunt-explorer-listing

## Ownership
May edit crates/flamewm-explorer/src/lib.rs (re-read; recently changed). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in explorer listing/metadata/selection. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route evidence: loaded `flamewm-source-first`, `flamewm-semantic-modularization`, and
  `flamewm-rust-systems` from `.opencode/ROUTES.md`; `lean-code` also loaded. Workspace version:
  `0.2.48` (`Cargo.toml`). Read `AGENTS.md`, V21 handoff sections 3–12, architecture, harness,
  routes, and `.agents` contracts; searched architecture exceptions for explorer entries. `.vendor`
  scan returned no files; no upstream precedent used.
- `crates/flamewm-explorer/src/lib.rs:304-338`: empty or stale metadata batches previously bumped
  listing revision and invalidated caches although no row accepted the facts. Empty input and a
  `(wrong_index, unrelated_path)` batch now leave revision unchanged; revision changes only when a
  fact lands on a matching row.
- `crates/flamewm-explorer/src/lib.rs:609-613`: `reveal(usize::MAX, 1)` previously overflowed at
  `index + 1`, and `start + rows` could overflow for extreme row counts. Difference-based visibility
  comparison and saturating row-end adjustment prevent both overflows.
- `crates/flamewm-explorer/src/lib.rs:901-905`: a remote chunk arriving after `finish_listing`
  with the same generation and path was previously appended to a completed listing. A chunk now
  requires the tab to still be loading.

## Delivery

- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-explorer/src/lib.rs` — avoid invalid cache revisions, make reveal arithmetic
    overflow-safe, and reject late remote listing chunks.
  - `docs/fusion/v21-units/L243-hunt-explorer-listing.md` — record route/evidence and completion.
- Blockers: none for source edits; compile and runtime behavior remain unverified under the source-only ban.
- Next worst source-confirmed problem: `list_directory_streamed_cancellable` stops at
  `MAX_LISTED_ENTRIES` and returns success without exposing that the listing was truncated.
- Future acceptance observations: verify empty/stale metadata batches preserve cache revision; extreme
  reveal indexes do not overflow; chunks after listing completion are rejected; separately verify
  how listings above the cap are surfaced. No tests were written or run.
