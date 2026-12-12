V21-OPEN
# L203-explorer-thumb-queue

## Ownership
May edit crates/flamewm-explorer/src/thumbs.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken existing comparisons documented as structural.

## Mission
Thumbnails: prioritize visible rows, cap concurrent decodes to 2, drop queue entries for rows scrolled away; cite file:line.

## Evidence

- Existing production path already satisfies this mission; no source edit was warranted:
  `crates/flamewm-explorer/src/app/projection.rs:816-833` computes visible row slots and
  retains only queued keys still projected in visible slots; `:983-994` enqueues misses only
  for in-view rows and clears the pending mark if the bounded queue rejects a request.
- `crates/flamewm-explorer/src/thumbs.rs:37-38` bounds queued requests to 64;
  `:507-517` owns the queue and one in-flight decode; `:519-557` enqueues uniquely and
  pops FIFO; `:619-651` drops stale queued and in-flight entries, with in-flight cancellation
  checked at `:589-606`.
- `crates/flamewm-explorer/src/workers.rs:68-90` has exactly one thumbnail worker and performs
  one decode at a time. This is below the requested concurrency ceiling of two; increasing it
  would add no correctness benefit and would require changing the worker owner outside this unit's
  permitted path.
- Visible requests are produced in row-slot order by the projection walk; off-view rows do not
  enqueue. Thus visible rows have priority over non-visible rows, and current row order is the
  queue's FIFO service order.
- Reference-first inspection: `.vendor/**` contains no files in this checkout; no upstream
  precedent was available to cite. No code was copied.
- Route evidence: required FlameWM source-first route and Rust-systems complement loaded; semantic
  modularization and reference-mining skills loaded for owner/reference boundaries. Lean-code and
  no-adhoc-scripts constraints also loaded. Workspace version script was inspected but not run
  because its implementation invokes prohibited Python.

## Delivery

- Status: partial; existing implementation satisfies the mission, but this unit landed no useful code.
- Changed files: `docs/fusion/v21-units/L203-explorer-thumb-queue.md` — records source-confirmed
  queue behavior and acceptance observations.
- Blockers: none for this unit. No `.vendor` reference corpus; no build or test permitted.
- Next worst source-confirmed problems: none identified within the assigned thumbnail scope.
- Future acceptance observations (not tests): rapid scrolling should show visible rows first;
  queue entries for rows that leave view should be discarded before decode; simultaneous active
  thumbnail decodes should never exceed two. Current source implements stricter single-worker
  serialization.
- No compilation, tests, runtime checks, git commands, or verification scripts were run.
