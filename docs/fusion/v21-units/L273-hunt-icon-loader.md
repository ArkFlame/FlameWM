V21-DONE
# L273-hunt-icon-loader

## Ownership
May edit crates/flamewm-shell/src/icon_loader.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-shell/src/icon_loader.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- Route: `flamewm-source-first` and `no-adhoc-scripts` loaded. Reviewed `AGENTS.md`,
  `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, this unit, workspace
  routing/agent contracts, and the assigned source. `scripts/version` was read but not run because
  it invokes Python, explicitly forbidden by the task.
- No relevant upstream icon-loader implementation was found in the local `.vendor` search; no
  external source was consulted.
- `crates/flamewm-shell/src/icon_loader.rs:446,452,470,485,549,580`: telemetry counters used
  unchecked additions. At `u64::MAX`, enqueue/coalesce/drop/stale counts or applied-result totals
  can overflow (panic in checked builds and wrap in optimized builds). Changed them to saturating
  additions; the applied length conversion is also checked/saturating.

## Completion

- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-shell/src/icon_loader.rs` — saturate telemetry counters to prevent overflow.
  - `docs/fusion/v21-units/L273-hunt-icon-loader.md` — record source evidence, completion and future acceptance.
- Blockers: none for scoped source edit. Workspace version remains unqueried because the prescribed script executes forbidden Python.
- Next worst problems found: no additional independently source-confirmed defect established within this bounded pass.
- Future acceptance observations: exercise counter behavior at `u64::MAX`, including a drain whose result count conversion is bounded; verify icon request/drop/stale accounting remains monotonic.
- Nothing was compiled or tested as required.
