V21-DONE
# L83x hot-path log audit wm-wayland

You MAY and MUST edit the real production files named; re-read before each edit; verify every variable stays used after your edit. No builds/tests/git. Remove ONLY success-path or per-frame/per-event eprintln!/println!/dbg! that run on hot paths (timers, paint, input, tick, poll, projection); keep error-path logs, startup-once logs, logs behind a debug flag, and logs inside #[cfg(test)]. Each removal must leave no unused variable or import (check). Do not touch flamewm-render-x11 damage logic. Write file:line evidence per removal. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
rg -n 'eprintln!|println!|dbg!' crates/flamewm-wm-wayland/src (exclude tests and bin startup); inspect callers' frequency; remove hot-path success logs.

## Evidence and disposition

- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; source audit only.
- Workspace route: `All FlameWM work` requires `flamewm-source-first`; Rust ownership/events also requires `flamewm-rust-systems`; loaded both plus `lean-code` and `no-adhoc-scripts`.
- Version source: `scripts/version` exists; it was not run because it invokes prohibited Python.
- `crates/flamewm-wm-wayland/src/drm/frame_timing.rs:28-30,287-305`: per-flip summary logging is explicitly guarded by the cached `FLAMEWM_FLIP_TRACE` diagnostic switch; retained.
- `crates/flamewm-wm-wayland/src/render/backdrop.rs:527-548,575-586,1481,1599`: capture phase reporting is guarded by `FLAMEWM_BACKDROP_PROFILE`; retained.
- `crates/flamewm-wm-wayland/src/render/mod.rs:3034-3075`: successful PPM output message is emitted only after an explicit framebuffer file write, not in the ordinary frame path; retained.
- `crates/flamewm-wm-wayland/src/xwayland.rs:1174-1194,1464-1540`: inspected failure reporting and XWayland-ready startup reporting; no hot-path success log found.
- Scanned all `eprintln!`, `println!`, and `dbg!` occurrences under `crates/flamewm-wm-wayland/src`. Remaining inspected reports are error/failure paths, initialization, diagnostic-gated output, explicit probe output, or test code. No source-confirmed removable success-path hot log was found.
- Corrected finding: `crates/flamewm-wm-wayland/src/drm/mod.rs:2623-2641` invokes `log_gate` on every paint. On an ordinary active compositor its `gate` remains `None`; `log_gate` previously emitted `render gate open` each time, causing a success-path stderr log per paint/frame.
- Changed `crates/flamewm-wm-wayland/src/drm/mod.rs:3517-3526`: `log_gate` now logs only `Some(detail)` transitions, while always storing `closed`. Repeated open paints are silent; closed gate transitions remain deduplicated and a transition back to open resets state without output.
- Other hot-path log cases inspected in the same paint/draw flow: frame dump success is an explicit dump request (`3280-3289`); render-rejection, commit, retry, fence, and timer messages are failure/error paths (`3301-3343`, `3710-3717`, `3848-3855`, `3958-4009`); deferred/wedged reports are once-only (`4074-4086`); presentation counters suppress plain flips (`3511-3514`).
- Reference: no `.vendor` precedent needed; this is removing an unconditional success-path diagnostic, not adding behavior.

Status: landed (source-only hot-path log removal; not compiled or tested).
Files changed:
- `crates/flamewm-wm-wayland/src/drm/mod.rs` — removed repeated “render gate open” output from the per-paint path while preserving closed-gate transition reporting.
- `docs/fusion/v21-units/L83-log-audit-wm-wayland.md` — recorded route, source paths, root cause, and disposition.
Blockers: none for source edit; required compilation and runtime observations are explicitly prohibited in this unit.
Next worst problems found: none confirmed among inspected paint-path logs; broader non-DRM Wayland logs remain as initialization, failure, explicit-probe, or diagnostic-gated output.
Future acceptance observations: repeated paints with an open gate produce no gate line; closing a gate logs once per changed reason; reopening is silent; re-closing logs again. Do not claim verification until later authorized runtime observation.
