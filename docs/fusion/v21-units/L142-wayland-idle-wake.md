V21-OPEN
# L142-wayland-idle-wake

## Ownership
May edit crates/flamewm-wm-wayland/src/state/**, render/mod.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland idle: list every repeating timer source; gate on animation/dirty state so a quiet session has no wake.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`; required source-first and Rust-system routes, plus coding/tooling constraints loaded for this assignment.
- Source inspection: `state/redraw.rs` has one-shot timers for resize/trailing dirty work and nested-frame pacing; `state/mod.rs` has a geometry-ack deadline timer. `main.rs` also arms feature/condition-scoped sources: dump retries, scripted drag/motion, startup content deadline and a 1 Hz watchdog only when parked probing is unavailable. `profile::install_compose_dump` is profiling-only. The timers reschedule for a bounded outstanding condition or explicit diagnostic workload; none is an unconditional compositor animation ticker. TTY output flips/event-driven redraw and the loop's parked marker do not create a recurring timer.
- `render/mod.rs` stamps nested frame cadence and returns early for a clean frame (`render_frame`, around lines 2001–2034); `state/redraw.rs` only requests nested redraw after work and limits requests by the frame interval. `frame_pacing.rs::plan_frame` returns `Idle` without dirty/callback work; source docs explicitly state idle needs no periodic timer.
- No `.vendor` tree was available at the inspected path; no external reference was used.
- Changed source: none. Static trace found no unconditional production repaint/wake source within the assigned ownership. The 1 Hz fallback watchdog is outside assigned files and is intentionally conditional on unavailable parked-state probing, so changing it here would violate ownership and watchdog safety.
- Blocker: no useful code repair supported by this bounded source trace; source-only constraints exclude runtime confirmation.
- Next source-confirmed issues: watchdog fallback can wake once per second on hosts where parked probing is unavailable; determine supported-host impact and preserve freeze detection before any future optimization. The animation spring module is explicitly unused; only wire it when a real visible animation consumer exists.
- Future acceptance observations: in authorized runtime work, verify a quiet native and nested session parks without compositor timer wakeups when parked probing is available; verify diagnostic/profile timers are absent unless enabled, and that resize/deferred scene deadlines and watchdog fallback still wake when owed.
