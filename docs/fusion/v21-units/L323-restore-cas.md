V21-DONE
# L323 restore compare-and-swap

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages or rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Quotas stay default off.

## Mission
crates/flamewm-integrations-linux/src/resource_*.rs: restore of a previous resource limit is not compare-and-swap, so it can overwrite a limit set by someone else meanwhile. Record the applied value in the journal and on restore only write when the current value still equals the applied one; otherwise drop the journal entry and report 'changed externally'.

## Evidence

- Current source reviewed: `resource_lease::decide_restore` compares current, original, and journaled applied values; `plan_sweep` maps external changes to `Yield`; `run_sweep` owns durable journal disposition and conflict reporting.
- Reference search: no relevant restore/CAS precedent was found in the available `.vendor/**` results; no vendor code informed this change.
- `resource_recovery::run_sweep` now increments the external-conflict count and removes a stale lease record without mutating the externally changed property. This prevents a permanent conflicting journal record while preserving the external value.

## Status

- Status: landed (source-only, not runtime-verified).
- Files changed:
  - `crates/flamewm-platform/src/resource_recovery.rs` — retire stale journal entries on external-value conflict while reporting the conflict.
- Blockers: systemd property writes are a separate read-then-write operation; they are not an atomic manager CAS, so an external mutation between `SystemdSweepIo::restore`'s verification and the property write remains a race.
- Next worst problems found: active-session release in `resource_runner::reconcile` restores the original weight without re-reading and comparing the current value.
- Future acceptance observations (not tests): verify external values remain untouched and conflicting journal entries are removed/reported; verify matching applied values restore the original; exercise the read/write race under an authorized runtime-validation phase.
