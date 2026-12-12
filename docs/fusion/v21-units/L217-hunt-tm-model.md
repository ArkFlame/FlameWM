V21-DONE
# L217-hunt-tm-model

## Ownership
May edit crates/flamewm-task-manager/src/model.rs (Edit only). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in task-manager model.rs (proc parsing, sorting, signal paths, wrap-around counters). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Do not report that things already work; keep reading until you have three.

## Evidence

- Route: FlameWM source-first, Rust systems, semantic modularization; also loaded lean-code and no-adhoc-scripts.
- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`,
  `docs/ARCHITECTURE_EXCEPTIONS.toml`, and `.agents/{README,CONTRACTS,JOBS,PROTOCOL}.md`.
- Read `crates/flamewm-task-manager/src/model.rs` in full before editing. No `.vendor` task-manager
  reference files were available; no upstream precedent was used. No crate edges or architecture
  exceptions were added. `scripts/version` was read but not run because it invokes prohibited Python.

## Delivery

- Status: landed (source-only; unverified).
- `crates/flamewm-task-manager/src/model.rs`: reject `/proc/<pid>/stat` records whose embedded PID
  differs from the requested PID (line 288). Before: requesting PID 7 with an otherwise valid stat
  record beginning `8 (proc) ...` returned a `Process` labeled PID 7, accepting the wrong identity.
- `crates/flamewm-task-manager/src/model.rs`: split `/proc/net/dev` rows at the last colon (line 474).
  Before: `eth0:1: 100 ... 50 ...` split after `eth0`, then failed numeric parsing at `1:`, dropping
  all alias-interface traffic.
- `crates/flamewm-task-manager/src/model.rs`: reject non-finite and negative uptime values (line 518).
  Before: `NaN` parsed successfully and cast to zero, displaying false `0d 00:00:00`; positive
  infinity saturated to a false maximum uptime.
- Blockers: no tests were authored or run, and no compilation, formatting, runtime, or git operation
  was permitted. Workspace version could not be obtained because `scripts/version` runs Python.
- Next source-confirmed problems: none confirmed during this bounded three-defect hunt; continue
  with task-manager source review after this slice.
- Future acceptance observations (not tests): mismatched stat PIDs are rejected without changing
  valid stat parsing; colon-bearing interface names contribute their receive/transmit counters;
  malformed, negative, NaN, and infinite uptime render as `Unavailable`, while valid uptime remains
  formatted in days and clock fields.
