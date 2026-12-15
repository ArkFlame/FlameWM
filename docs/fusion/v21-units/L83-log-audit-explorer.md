V21-OPEN
# L83x hot-path log audit explorer

You MAY and MUST edit the real production files named; re-read before each edit; verify every variable stays used after your edit. No builds/tests/git. Remove ONLY success-path or per-frame/per-event eprintln!/println!/dbg! that run on hot paths (timers, paint, input, tick, poll, projection); keep error-path logs, startup-once logs, logs behind a debug flag, and logs inside #[cfg(test)]. Each removal must leave no unused variable or import (check). Do not touch flamewm-render-x11 damage logic. Write file:line evidence per removal. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
rg -n 'eprintln!|println!|dbg!' crates/flamewm-explorer/src (exclude tests and bin startup); inspect callers' frequency; remove hot-path success logs.

## Evidence
- Route: `flamewm-source-first`, `no-adhoc-scripts`, and `lean-code` loaded.
- Version lookup not run: the repository's `scripts/version` invokes Python, forbidden by this brief.
- `crates/flamewm-explorer/src/workers.rs`: `JobPool::start` and `submit` only log failed thread creation/spawn, each guarded by `OnceLock`; no success-path logging.
- `crates/flamewm-explorer/src/app/scroll.rs`: `spawn_frame_ticker` and `spawn_hidden_grace` only log thread-start failures, each guarded by `OnceLock`; no per-tick logging.
- `crates/flamewm-explorer/src/app/lifecycle.rs`: `close` logs a transfer timeout and nonzero staging cleanup, not a success-path hot loop.
- `crates/flamewm-explorer/src/app/input.rs`: `publish_task_progress` logs request/update errors and clears stale job state on update failure; `finish_task_progress` logs termination errors. `handle_worker_result` logs notification-spawn failure after successful completion. These are failures, not removable success logs.
- `crates/flamewm-explorer/src/app/transfers.rs`: `publish_system_clipboard` logs clipboard connection failure only.
- `crates/flamewm-explorer/src/app/menus.rs`: wallpaper, notification, and path-clipboard logs report errors only; wallpaper/clipboard work is asynchronous.
- Remaining matches: `jobs.rs` diagnostics are in tests; `main.rs` reports startup failure and prints explicit help output; menu notification and clipboard matches are action/error paths. No hot-path success log was found.
- Reference-first lookup was unnecessary: no implementation defect or reference-dependent choice was identified.

## Status
- Status: partial (audit completed; no production code landed).
- Files changed:
  - `docs/fusion/v21-units/L83-log-audit-explorer.md` — records audit evidence and disposition.
- Blockers: none; current matches are errors, startup-once diagnostics, explicit help, or test diagnostics, all expressly retained by the brief.
- Next worst problems found: none established by this logging audit.
- Future acceptance observations (not tests): repeat the source audit after new Explorer logging is introduced; only remove logs proven to be success-path and hot-path, preserving failures and startup diagnostics.
- No tests, builds, or runtime checks were run, as required.
