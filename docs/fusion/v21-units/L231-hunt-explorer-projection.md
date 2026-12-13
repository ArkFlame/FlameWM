V21-OPEN
# L231-hunt-explorer-projection

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer projection.rs (row cache keys, scroll window, selection pass, icon slots). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
- Read `crates/flamewm-explorer/src/app/projection.rs` in full; traced row window and cache inputs at lines 231-247, 301-321, 477-492, 765-900, and icon-slot handling at 923-993.
- Caller/model traces: `app/navigation.rs:95-115` (`origin`, `entry_at`, visible rows); `app/input.rs:63-74,77-90,519-523` (selection sampling, revision, worker wake); `app/scroll.rs:76-90,114-126` (resize and scroll totals); `main.rs:311-376,560-678` (app state and projection dispatch); `lib.rs:69-73,83-95,290-356,576-613,904-944` (row mapping, entries, listing/revision/filter semantics); `thumbs.rs:691-761` (pending queue retention); `main.rs:729-745` (icon choice).
- `.vendor` glob inspection returned no files; no relevant local reference was available.

## Final
- Status: partial (record-only; no useful production code landed).
- Files: `docs/fusion/v21-units/L231-hunt-explorer-projection.md` — recorded evidence, blocker, leads, and future acceptance; `projection.rs` remains unchanged.
- Blockers: the scoped source was deeply traced, but no three projection defects could be proven from its contracts and caller data flow without assuming document persistence or unsupported event behavior. No speculative fix was applied.
- Next worst problems / concrete leads:
  - `projection.rs:850` uses the slot admission test `slot<=rows+1`, while computing indices with `row_slot_index(origin,slot)`; verify emitted slot boundaries for `rows == ROW_SLOTS` and a short final listing. `visible_rows` is clamped to `ROW_SLOTS` (`navigation.rs:110-115`), while `row_slot_index` maps slot zero to `origin-1` (`lib.rs:69-73`).
  - `projection.rs:491-492` sets the asynchronous fact window from `tab.scroll`, whereas row projection uses `origin()` and may use search results; trace the fact worker's intended coordinate domain before changing it.
  - `projection.rs:821-833` retains queued thumbnail work by window and tab revision; `Tab::apply_facts_for_sort` increments revision (`lib.rs:304-335`), so confirm cost/behavior for metadata-only revisions and search-row reorder before modifying the pass.
- Future acceptance observations: source review only; prohibited builds/tests/checks were not run. A future authorized runtime pass should exercise first/last scroll rows, filtered/search results, listing refreshes, one-row recycling with thumbnails pending, and undersized windows.
