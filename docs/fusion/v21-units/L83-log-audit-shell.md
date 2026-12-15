V21-OPEN
# L83x hot-path log audit shell

You MAY and MUST edit the real production files named; re-read before each edit; verify every variable stays used after your edit. No builds/tests/git. Remove ONLY success-path or per-frame/per-event eprintln!/println!/dbg! that run on hot paths (timers, paint, input, tick, poll, projection); keep error-path logs, startup-once logs, logs behind a debug flag, and logs inside #[cfg(test)]. Each removal must leave no unused variable or import (check). Do not touch flamewm-render-x11 damage logic. Write file:line evidence per removal. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
rg -n 'eprintln!|println!|dbg!' crates/flamewm-shell/src (exclude tests and bin startup); inspect callers' frequency; remove hot-path success logs.

## Evidence
- Scope reviewed: Rust-source log-macro matches under `crates/flamewm-shell/src` (excluding tests and bin startup); two candidates found. No eligible success-path/per-frame/per-event log was source-confirmed.
- `crates/flamewm-shell/src/app/dock.rs:756`, `App` dock projection path (within the dock projection/update region, lines 730-759): `eprintln!` runs only when `runtime.with_document(...)` returns `Err(error)`, so it is a projection error diagnostic and is preserved.
- `crates/flamewm-shell/src/quick_controls/host/surfaces.rs:140-153`, `poll_supervisor_nonfatal`: `eprintln!` at lines 145-147 reports `RestartBudgetExhausted`, and line 150 reports another `supervisor.poll()` error. Both are failure-path diagnostics and are preserved.

## Status
- partial/open
- changed paths: none
- blockers: no eligible source defect found in the reviewed scope; production source unchanged.
- next worst problems found: none source-confirmed in this audit.
- future acceptance observations (not tests): a later source audit should record and remove only a success-path log shown to execute on a hot path; preserve these failure diagnostics.
