V21-OPEN
# L245-hunt-shell-timers

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in shell timers. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first` and `lean-code` loaded; source-only limits honored. Read `AGENTS.md`, `scripts/version` (its Python invocation was not run), `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, and `docs/ARCHITECTURE.md`.
- Inspected current `crates/flamewm-shell/src/app/timers.rs` (717 lines), `crates/flamewm-shell/src/app/dock.rs:1394-1431`, and `crates/flamewm-reactor/src/lib.rs:291-335`. No useful vendor precedent was established.
- Candidate observed: `tick_dock_bounce` returns without clearing the bounce if the saved slot/icon index is no longer present (`dock.rs:1420-1421`). This may retain stale animation state after a dock rebuild, but current source reviewed here does not establish all rebuild paths or a safe recovery action. Not changed because the unit requires three confirmed defects, not speculative fixes.

## Completion

- Status: partial (no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L245-hunt-shell-timers.md` — records bounded source evidence and blocker.
- Blockers: Only one plausible candidate surfaced, and its stale-state impact and recovery semantics are not sufficiently confirmed to edit safely. The required three concrete defect/failing-input pairs were not established.
- Next worst problems found: Verify dock-bounce slot identity across dock rebuilds and inspect timer owner lifecycle/error paths in the current shell call sites.
- Future acceptance observations (not tests): Rapid dock rebuild/removal during a launch hop must not leave a stale lifted icon or an orphaned bounce; clock and shared wakes should remain responsive without stale deadlines.
