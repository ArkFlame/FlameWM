V21-DONE
# L254-hunt-explorer-view

## Ownership
May edit crates/flamewm-explorer/src/view.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in explorer view sorting/grouping. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `no-adhoc-scripts`, `lean-code`.
- Read the active `view.rs` (626 lines), `lib.rs` listing/sort/merge/fact paths, `workers.rs` batch ordering, `app/input.rs` sorting call sites, architecture and V21 handoff sections 3–12.
- Reference-first search: `.vendor/**` search for explorer sorting/natural-name ordering found no matching implementation with relevant semantic precedent; irrelevant matches were not used.
- Confirmed defect fixed: `view.rs:85–96` previously used natural-number comparison only when both names were ASCII, but plain lowercased lexical comparison whenever either was non-ASCII. Failing triplet: `a9`, `a10`, `a1é`. Pairwise results formed a cycle (`a9 < a10`, `a10 < a1é`, `a1é < a9`), violating the comparator contract used by `sort_by`. Normalize both names when the Unicode path is needed, then use the same numeric-run comparator.
- Other candidate, not counted as a confirmed defect: `view.rs:170–179` orders type values by raw extension while `kind_name` (`view.rs:428–441`) maps `.desktop` to `Application`, source extensions to `Source file`, and PDF to `PDF Document`. The comparator description references a removed label, but no current sorting contract states that Type sorting must alphabetize rendered labels; no change made.
- Caller trace: `workers.rs:216–232` sorts batches and the complete listing; `lib.rs:350–358, 823–868` checks/merges refreshes; `lib.rs:304–339, 917–923` re-sorts when a selected sort key changes; `app/input.rs` invokes the same view sorter/check.
- Status: partial. One source-confirmed defect repaired; the requested three-defect threshold was not met. No tests were authored or run.
- Changed files: `crates/flamewm-explorer/src/view.rs` — keep ASCII fast path while unifying natural numeric comparison for mixed Unicode names; this has extra lowercase allocations on mixed/non-ASCII comparisons.
- Blockers: two additional independently defensible sorting/grouping defects were not established during source/caller trace.
- Next worst problem found: Type column's comparator semantics may diverge from rendered type labels as described above; resolve intended contract before changing it.
- Future acceptance observations (not tests): sorting any permutation of `a9`, `a10`, `a1é` must have a consistent strict ordering; verify behavior with larger mixed-Unicode listings, plus confirm intended Type-column ordering against its displayed labels and streamed/live-refresh paths.
- Commands/checks: only permitted source searches and reads; no build, check, test, formatter, or runtime command run.
