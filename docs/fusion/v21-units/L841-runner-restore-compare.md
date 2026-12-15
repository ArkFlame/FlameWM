V21-OPEN
# L841 runner restore compare-and-write

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, trait bound, import and caller; guard arithmetic. No builds/tests/git. Smallest coherent change (under ~60 changed lines, 3 files max). Quotas and adaptive priority stay default OFF; keep existing security and permission gates; do not change any fn signature used by tests; never touch flamewm-render-x11 damage logic. Read docs/fusion/V21-HANDOFF.md section 1 first. Write file:line evidence of the concrete race/gap BEFORE editing, and why the change closes it. If the gap is already closed, record exact lines proving it and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-integrations-linux/src/resource_runner.rs and resource_supervisor.rs: when restoring a previously saved process priority/lease, verify the current value still equals the value this runner wrote (compare) before writing the saved value back, so a change made by the user or another tool in between is not clobbered. Find the restore path, the journal fields, and add the compare using fields already journaled.

## Evidence

- `crates/flamewm-integrations-linux/src/resource_runner.rs:917-963`: `Pending::RestoreRead` rejects missing results, verifies the control-group identity, compares `props.cpu_weight` to journaled `lease.target`, and only then submits `Op::RestoreWeight` with `lease.original`.
- `crates/flamewm-integrations-linux/src/resource_runner.rs:979-1012`: quota restore compares `props.cpu_quota_per_second` to journaled `entry.per_second_usec` before `Op::RestoreQuota`; a mismatch marks conflict and finishes the quota lease without a write.
- `crates/flamewm-integrations-linux/src/resource_sweep_io.rs:211-259`: `restore` verifies FlameWM scope and identity, compares current value to journaled `lease.applied`, and submits only the original value on equality; unknown/invalid properties retain state.
- `crates/flamewm-integrations-linux/src/resource_supervisor.rs:232-253,256-266`: `restore_stale` holds the journal lock through `sweep_clean` and delegates actual property restore to the supplied `SweepIo`.
- `crates/flamewm-platform/src/resource_lease.rs:140-157`: `decide_restore` restores only on equality with applied and carries the lease through `RestoreStep`.
- `crates/flamewm-integrations-linux/src/resource_systemd_backend.rs:219-229`: restore ops call `set_props` with only the requested restore value; this API has no expected-current argument. The runner/sweep reads and backend write are separate manager operations, so these paths cannot guarantee an atomic compare-and-write against a concurrent external writer.
- Reference search: no applicable `.vendor/**` source found in the bounded workspace search; no revision or license applies.

## Status

- Status: partial; no production change. The requested pre-write comparison is already present in the live runner and stale-journal paths; no actionable source defect beyond the separate manager read/write race was found.
- Files changed: this unit file only — records current-source evidence and remaining limitation.
- Blockers: no existing systemd backend/API conditional-write interface accepts an expected current property; no safe atomic mechanism can be implemented within current interfaces.
- Next worst problem found: an intervening external change after `RestoreRead`/`restore` comparison and before backend `set_props` may still be overwritten.
- Future acceptance observations (not tests): preserve external changes observed before restore; if a supported conditional manager primitive is added, ensure an intervening change before its write is rejected while permission, identity, and opt-in gates remain unchanged.
