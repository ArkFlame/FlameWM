V21-DONE
# L263-hunt-finder-index

## Ownership
May edit crates/flamewm-finder/src/index.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in finder index build/cache. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `.opencode/ROUTES.md` required `flamewm-source-first` and `flamewm-rust-systems` for this
  Rust change; also loaded `lean-code`, `flamewm-reference-mining`, and `no-adhoc-scripts`.
- Read the V21 handoff contract (sections 3–12), architecture, repository agent contracts, and the
  complete current `crates/flamewm-finder/src/index.rs`. Current code performs a bounded breadth-first
  walk; `walk_entries` previously reported completion when it skipped a directory at the depth
  boundary, or silently skipped a directory/read-entry/metadata error.
- Reference-first search found no `.vendor` tree; no vendor precedent applies or was used.

## Completion

- Status: landed (source-only; not compiled or tested).
- Files changed:
  - `crates/flamewm-finder/src/index.rs`: mark depth-limited walks and directory iteration/read
    failures as truncated, preventing incomplete indexes from being reported or cached as complete.
  - `docs/fusion/v21-units/L263-hunt-finder-index.md`: record route, source findings, blockers, and
    future acceptance observations.
- Three source-confirmed defects and failing inputs:
  - `walk_entries`, depth-boundary branch: a root containing a child directory with `max_depth = 1`
    omitted the child's contents but returned `truncated = false`.
  - `walk_entries`, `read_dir`: an unreadable/nonexistent root silently produced a complete empty
    index instead of indicating incomplete coverage.
  - `walk_entries`, directory iterator/`metadata`: per-entry errors were discarded, allowing an
    index to be marked complete after the OS failed to enumerate or inspect an entry.
- Blockers: compilation and all tests are prohibited by the task.
- Next worst problems found: none investigated beyond this bounded defect hunt; a fresh source scan
  is needed before assigning a next issue.
- Future acceptance observations (not tests): depth-limited trees and any read/enumeration/metadata
  failures remain marked truncated, while fully readable trees within configured limits are not;
  persisted caches preserve the incomplete marker.
