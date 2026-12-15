V21-DONE
# L431 resource runner restore is CAS

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, throttles or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it; edit only templates that the code actually loads (rg the include_str!/loader before touching any ui/*.html, never ui/index.html mock). Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-integrations-linux/src/resource_runner.rs: reconcile releases an active session and restores the limit WITHOUT re-reading the current value. Before each restore write, re-read the current property/limit and write only if it still equals the value the supervisor set (compare-and-set); if it changed externally, retire the lease record without writing and count it. Reuse the existing 'externally changed limit retires its lease record' path from commit 7fbf8272f (rg retire in resource_supervisor.rs and resource_recovery.rs) instead of inventing a new one.

## Evidence
- Current source: `resource_runner.rs` weight and quota reconciliation, completion handling, `UnitProps`, and `OwnedUnit` identity accessors.
- Current recovery precedent: `crates/flamewm-platform/src/resource_recovery.rs` `SweepDecision::Yield` preserves external changes while retiring stale lease records. No local `.vendor` source was available for this mechanism.

## Status: landed (UNBUILT / UNTESTED)
- `crates/flamewm-integrations-linux/src/resource_runner.rs` — reads back and identity-checks CPU weight/quota before restore; mismatches retire their lease records, set the conflict status, and avoid overwriting external values.
- `docs/fusion/v21-units/L431-runner-restore-cas.md` — records source evidence, implementation, and deferred acceptance.
- Blockers: restore writes are preceded by an asynchronous read, not an atomic systemd compare-and-set; an external write between read and write remains a race.
- Next worst source-confirmed problem: `resource_runner.rs` does not provide atomic CAS at the backend boundary; resolve only if the systemd API/backend can support it without weakening ownership and restore gates.
- Future acceptance observations: release a weight and quota lease after an external property change and confirm the external value survives, the lease is retired, conflict status is surfaced, and unchanged values restore correctly; include property read failure and unit identity replacement.
