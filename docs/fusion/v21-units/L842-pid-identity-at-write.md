V21-DONE
# L842 PID identity at write

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, trait bound, import and caller; guard arithmetic. No builds/tests/git. Smallest coherent change (under ~60 changed lines, 3 files max). Quotas and adaptive priority stay default OFF; keep existing security and permission gates; do not change any fn signature used by tests; never touch flamewm-render-x11 damage logic. Read docs/fusion/V21-HANDOFF.md section 1 first. Write file:line evidence of the concrete race/gap BEFORE editing, and why the change closes it. If the gap is already closed, record exact lines proving it and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
same crates: before any priority or scope write for a PID, re-check start-time identity (the cached PID/starttime pair) immediately before the write, not only at selection; find the write sites and add the check where missing using the existing identity helper.

## Evidence before edit
- `crates/flamewm-task-manager/src/model.rs:824-832`: `change_nice` verifies `check_identity(pid, start)` before preparing and launching external `renice`; there is no identity recheck adjacent to the priority write (`Command::output`).
- `crates/flamewm-task-manager/src/model.rs:801-821`: existing bounded `check_identity(pid, start)` helper validates the live `/proc/<pid>/stat` start time.
- This leaves an avoidable window between selection-time validation and the write. Revalidate immediately before launching the renice command; preserve existing bounds, error and permission behavior.

## Completion
- Status: landed.
- `crates/flamewm-task-manager/src/model.rs`: retain the initial validation and re-check PID/starttime immediately before invoking `renice`.
- `docs/fusion/v21-units/L842-pid-identity-at-write.md`: record source evidence, outcome, residual risks, and future acceptance.
- Blockers: source-only authorization forbids compilation and tests.
- Next worst issue: `renice` still resolves a numeric PID after the final check, leaving an unavoidable check-to-use window with this command-line interface; investigate an identity-pinned priority API in a later authorized implementation.
- Scope mutations in `resource_runner.rs:1288-1299` target an owned systemd unit, not a PID at the write site; no cached PID/starttime pair is available there. `resource_sweep_io.rs:147-175` proves cgroup membership against each live identity during recovery.
- Future acceptance observations: stale or reused PID rejected at the final pre-launch check; valid PID behavior and permission errors remain unchanged. No tests were authored or run.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; inspected the source and handoff as specified. No vendor precedent was needed for this localized existing-helper use.
- Commands/checks: no shell commands, builds, tests, or runtime actions run; changes were reviewed by reading the edited source region.
- Residual risk: no identity-pinned renice operation is used, so PID reuse after the final check but before the child resolves its target remains possible.
