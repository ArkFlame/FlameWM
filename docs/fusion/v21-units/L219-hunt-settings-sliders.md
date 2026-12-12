V21-DONE
# L219-hunt-settings-sliders

## Ownership
May edit crates/flamewm-settings/src/sliders.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in settings sliders.rs (hit-test, step rounding, drag capture). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`,
  `no-adhoc-scripts`. Read `AGENTS.md`, V21 handoff sections 3–12, architecture,
  architecture exceptions, harness/routes, agent contracts/jobs/protocol, this unit,
  and the complete current `sliders.rs`.
- `crates/flamewm-settings/src/sliders.rs:119-137`: fixed three concrete keyboard-target
  defects in one bounded change:
  1. `minimum > maximum` caused `clamp` to panic (e.g. Right, current 5, minimum 10,
     maximum 0); reversed bounds now return `None`.
  2. `current - minimum` overflowed for valid `i64` inputs (e.g. current `i64::MIN`,
     minimum `i64::MAX`); offset math now uses `i128`.
  3. stepped/page arithmetic in `i64` overflowed for a wide range/step (e.g. PageUp,
     current 0, minimum `i64::MIN`, maximum `i64::MAX`, step `i64::MAX`); calculation and
     clamp now stay wide until the result is within the original i64 bounds.
- Reference check: `.vendor/cosmic-epoch/cosmic-settings-daemon/src/main.rs:198-208`
  validates bounds before clamping device brightness. Its exact revision/license were
  not established; no code was copied and no reference behavior was introduced.
- Files changed: `crates/flamewm-settings/src/sliders.rs` (safe ordered-range and
  overflow-resistant stepped key targets); this unit file (evidence and completion).
- Blockers: source-only brief forbids compilation, tests, runtime checks, and git.
- Next worst source-confirmed problems: none established in the inspected slider module;
  inspect live pointer hit-testing/drag-capture callers in a separately scoped unit.
- Future acceptance observations: malformed bounds return no target; extreme i64
  endpoints and large legal steps yield bounded targets without panic/wrap; existing
  keyboard stepping and display-scale behavior remain unchanged.
- Verification: no tests authored or run; nothing compiled or tested.
