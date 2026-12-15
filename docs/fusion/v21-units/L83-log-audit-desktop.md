V21-OPEN
# L83x hot-path log audit desktop

You MAY and MUST edit the real production files named; re-read before each edit; verify every variable stays used after your edit. No builds/tests/git. Remove ONLY success-path or per-frame/per-event eprintln!/println!/dbg! that run on hot paths (timers, paint, input, tick, poll, projection); keep error-path logs, startup-once logs, logs behind a debug flag, and logs inside #[cfg(test)]. Each removal must leave no unused variable or import (check). Do not touch flamewm-render-x11 damage logic. Write file:line evidence per removal. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
 rg -n 'eprintln!|println!|dbg!' crates/flamewm-desktop/src (exclude tests and bin startup); inspect callers' frequency; remove hot-path success logs.

## Evidence

- Route skills loaded: `flamewm-source-first`, `no-adhoc-scripts`.
- Read the V21 handoff contract (sections 3–12), architecture, workspace instructions, and assigned unit.
- Source scan: `crates/flamewm-desktop/src` contains 76 matches in 12 files. The matching production logs inspected are startup/degraded/error diagnostics, failure-only wake drains, or guarded/one-shot reporting. `main.rs:333-345` is explicitly behind `flamewm_profiler::enabled()`. `rubber.rs:703-716` logs each marquee mode at most once. `projection.rs:396-405` logs request drops at most once. Periodic desktop refresh reaches `wallpaper_loader.poll()` in `refresh.rs:273-287`; its log is emitted only for `PollOutcome::Failed`. Downloads baseline partial/unreadable messages in `downloads.rs:341-373` report degraded/error outcomes, not successful per-event activity. No removable hot-path success log was found.
- No relevant `.vendor` precedent was needed: the requested change is removal of noisy logs only, and no candidate met the removal criteria.

## Completion

- Status: partial (audit complete; no source defect matching the removal criteria was found).
- Files changed: none.
- Blockers: none; task remains open because no useful production code change was justified.
- Next worst problems found: none within this narrowly scoped log audit.
- Future acceptance observations (not tests): repeat the source audit after future desktop hot-path changes; remove only newly introduced success-path logs that execute per event/frame.
