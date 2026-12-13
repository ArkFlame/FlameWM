V21-DONE
# L261-hunt-task-manager-model

## Ownership
May edit crates/flamewm-task-manager/src/model.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in task manager sampling/sort/model. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

### Completion
- Landed production fixes in `crates/flamewm-task-manager/src/model.rs`:
  - `cpu_ticks` rejects overflowing or inconsistent `/proc/stat` counters rather than panicking or wrapping (`model.rs:189-195`); failing input: `cpu 0 0 0 18446744073709551615 1` (sum overflow) or idle exceeds total.
  - CPU sampling tick saturates at `u64::MAX` instead of overflowing in debug builds (`model.rs:573`); failing input/state: a sampler whose tick is `u64::MAX`.
  - Running-task tally recognizes Linux lowercase `r` state as runnable (`model.rs:610`); failing input: proc stat state field `r`.
  - Tree depth traversal stops on self-loop parent records (`model.rs:790`); failing input: process PID 30 with PPID 30.
- Caller flow inspected: `lib.rs:146-174` runs one `Sampler::collect` on the worker; `model.rs:594-617` builds the snapshot and derived counts; `app.rs` consumes/sorts snapshot processes.
- No `.vendor` precedent consulted; these are procfs-model validation and scheduling edge cases.
- Status: partial mission; fixes landed, but third fix requirement was met by four fixes, source-only review. No builds or tests run or authored, as explicitly prohibited.
- Blockers: no source-only blockers. Parent owns verification and repository state.
- Next worst problems: the app's CPU-sort hysteresis and the static-field cache behavior need separate source review; no specific defect confirmed here.
- Future acceptance observations: malformed CPU counters are omitted; saturated tick remains non-panicking; `r` state increments running count; self-parent depth remains zero.
