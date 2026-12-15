V21-OPEN
# L83x hot-path log audit wm-x11

You MAY and MUST edit the real production files named; re-read before each edit; verify every variable stays used after your edit. No builds/tests/git. Remove ONLY success-path or per-frame/per-event eprintln!/println!/dbg! that run on hot paths (timers, paint, input, tick, poll, projection); keep error-path logs, startup-once logs, logs behind a debug flag, and logs inside #[cfg(test)]. Each removal must leave no unused variable or import (check). Do not touch flamewm-render-x11 damage logic. Write file:line evidence per removal. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
rg -n 'eprintln!|println!|dbg!' crates/flamewm-wm-x11/src (exclude tests and bin startup); inspect callers' frequency; remove hot-path success logs.

## Evidence

- `crates/flamewm-wm-x11/src/window_config.rs:47-50`: load-time invalid/unreadable geometry error; retained.
- `crates/flamewm-wm-x11/src/window_config.rs:70,73-76`: rule parse/read failure logs; retained. `reload_rules` is called only when a matching inotify event touches the rules file (`window_config.rs:182-184`).
- `crates/flamewm-wm-x11/src/window_config.rs:109-110`: persistence failure log from debounced `flush_due`; retained because it is error-only.
- Search found no success-path `eprintln!`, `println!`, or `dbg!` in `crates/flamewm-wm-x11/src`.

## Completion

- Status: partial (no production defect found; no source code changed).
- Files changed: `docs/fusion/v21-units/L83-log-audit-wm-x11.md` — records the audit and findings.
- Blockers: none.
- Next worst problems found: none confirmed by this bounded log audit.
- Future acceptance observations: repeat the log search after subsequent WM X11 source changes; verify no hot-path success logging is introduced.
- Functions inspected: `WindowConfig::load`, `WindowConfig::reload_rules`, `WindowConfig::flush_due`, and the `watch_rules` inotify callback.
