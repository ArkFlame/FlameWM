V21-OPEN
# L83x hot-path log audit terminal

You MAY and MUST edit the real production files named; re-read before each edit; verify every variable stays used after your edit. No builds/tests/git. Remove ONLY success-path or per-frame/per-event eprintln!/println!/dbg! that run on hot paths (timers, paint, input, tick, poll, projection); keep error-path logs, startup-once logs, logs behind a debug flag, and logs inside #[cfg(test)]. Each removal must leave no unused variable or import (check). Do not touch flamewm-render-x11 damage logic. Write file:line evidence per removal. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
rg -n 'eprintln!|println!|dbg!' crates/flamewm-terminal/src (exclude tests and bin startup); inspect callers' frequency; remove hot-path success logs.

## Status

Status: partial (no qualifying production hot-path success log found; no production code changed). V21-OPEN remains because no useful code was landed.

Evidence: `rg -n 'eprintln!|println!|dbg!' crates/flamewm-terminal/src` found:
- `src/ui.rs:835,887` and `src/view.rs:818`: benchmark/counter output inside tests.
- `src/main.rs:60,373`, `src/fetch.rs:181`, `src/app/scroll.rs:30`: startup/failure diagnostics (scroll ticker warning is once-only).
- `src/drop_target.rs:118,143,167`, `src/app/selection.rs:164,238,248,262`, `src/suggest.rs:511`: operation failures; history append diagnostic is once per process.
- `src/main.rs:79,85` and `src/fetch.rs:193,199`: explicit CLI help/version output.

Current callers inspected: `app/scroll.rs::spawn_frame_ticker` logs only when thread creation fails and guards it with `OnceLock`; `main.rs::spawn_settings_fetch` likewise reports only spawn failure once. `drop_target.rs::poll_ark_drops` logs only completed extraction failures. Selection logs are conditional on clipboard errors during explicit copy/paste/selection actions. `suggest.rs::run_store_writer` emits only on append failure and only once per process. No hot-path success logging was identified.

Files changed:
- `docs/fusion/v21-units/L83-log-audit-terminal.md` — records audit evidence and disposition.

Blockers: None. No production defect within this unit's criterion was found.

Next worst problems found: None in scope; all matches were covered by the allowed test, startup, CLI, or error-path categories.

Future acceptance observations (not tests): repeat the source audit after future terminal changes; any new per-event success logging must be removed without suppressing actionable failures.

Route evidence: `flamewm-source-first` and `flamewm-rust-systems` loaded. Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, and this unit file. `scripts/version` was read but not executed because it invokes Python, forbidden by the task.

Verification: source inspection only; no build, check, test, runtime, or git commands run, as prohibited.
