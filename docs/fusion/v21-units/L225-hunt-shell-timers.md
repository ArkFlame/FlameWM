V21-DONE
# L225-hunt-shell-timers

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in shell timers.rs (deadline math, overflow, missed wake, game-mode rearm). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- `crates/flamewm-shell/src/app/timers.rs:29`: `last == u64::MAX` panicked in debug builds when arming after clock visibility cycles; wrap the ID while reserving zero as the disarmed marker.
- `crates/flamewm-shell/src/app/timers.rs:177-190`: cached scheduler fullscreen verdict still eagerly acquired a shell snapshot on every tick; moved acquisition into the fallback scan closure.
- `crates/flamewm-shell/src/app/timers.rs:417-453`: wake publication fetched window snapshots independently for bounce expiry and arrival checks; a single per-publication count avoids repeated snapshot work and inconsistent counts.
- Reference review: no vendor precedent needed for these local timer-state and snapshot-read fixes; no vendor code used.

## Delivery

- Status: landed (source-only).
- Files changed:
  - `crates/flamewm-shell/src/app/timers.rs` — wrapped minute-chain IDs, deferred fallback snapshot reads, and reused one wake-publication window count.
- Blockers: none.
- Next worst problems found: none established from the assigned timer source; further claims need a new targeted trace.
- Future acceptance observations: exercise repeated clock hide/show through ID wrap boundaries; verify cached game-mode ticks do not scan snapshots; verify wake publication observes one stable window count while dock bounce is pending.
- Route evidence: loaded `flamewm-source-first` and `flamewm-rust-systems`; read the task brief, V21 handoff sections 3–12, architecture, harness/routes, agent README/contracts/jobs, and assigned unit. Workspace version script was read but not run because it invokes forbidden Python. No vendor source or tests used.
- Checks: source inspection only; compilation and tests expressly prohibited.
