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

## V21 worker pass

- Current worker pass: partial; no code change was justified by rechecking the owned source paths. The resize timer is owed-work-only (`state/redraw.rs:512-549`), nested rendering returns on `NestedFrame::Idle` (`render/mod.rs:2001-2035`), and geometry timeout is tied to an outstanding transaction (`state/mod.rs:1709-1743`). Optional display-off timer implementation is outside the assigned paths (`state/mod.rs:808-813`).
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, and `no-adhoc-scripts`; reviewed the required governance docs and V21-HANDOFF sections 3–12. Did not execute `scripts/version` because its contents invoke Python, which is forbidden.
- Next worst source-confirmed issue remains the 1 Hz parked-probe fallback watchdog in `main.rs`, outside ownership; preserve freeze detection before any optimization. `.vendor/**` unavailable; no reference used.
- Blocker: no in-scope root-cause repair; runtime confirmation prohibited. No code/tests/builds authored or run.
- Future acceptance: quiet native/nested sessions should avoid needless timer wakes; the fallback watchdog must still detect freezes, and owed resize, deferred-build, geometry-ack, and configured display-off deadlines must execute.
- Status: partial; no production code landed because the owned source trace found no supported root-cause repair.
- Files changed:
  - `docs/fusion/v21-units/L142-wayland-idle-wake.md`: recorded the current scoped source review and unresolved timer ownership.
- Current source evidence: `state/redraw.rs:512-550` arms the resize-paint timer only for a bounded trailing resize slot or deferred scene build; `remaining()` is absent while idle and callback drops the one-shot timer. `render/mod.rs:2001-2035` consumes scene dirtiness and returns on `NestedFrame::Idle`. `state/mod.rs:808-813,1128` tracks optional display-off idle deadline and startup arming; implementation lives in `drm/outputs.rs`, outside this unit's owned paths. `state/mod.rs:1711-1739` has a bounded geometry-ack deadline that drops after firing. These are owed-work timers, not an unconditional idle repaint source.
- Outside-scope finding: `main.rs:731-751` runs a recurring watchdog when parked-state probing is available; the prior unit evidence identifies a 1 Hz conditional fallback when it is unavailable. `main.rs` is not an owned path, and the watchdog must not be disabled without preserving freeze detection. Diagnostic dump and scripted motion/drag timers are opt-in and bounded (`main.rs:565-694`); startup content deadline is conditional on autostart (`main.rs:696-721`).
- Reference evidence: no vendor precedent used; the earlier unit inspection found no `.vendor` tree. The attempted `fd` availability check failed because `fd` is not installed.
- Blockers: no change to the conditional watchdog is permitted within this unit's owned paths; source-only rules prohibit runtime confirmation. The exact required handoff sections 3-12 were read; their idle rule explicitly disallows periodic timers without a consumer.
- Next worst source-confirmed problem: establish supported-host impact of the 1 Hz parked-probe fallback watchdog and preserve freeze detection before any optimization; ownership currently lies outside this unit.
- Future acceptance observations: observe a quiet nested and DRM session parked without repaint/timer wakes where parked probing is supported; confirm fallback freeze detection remains functional on unsupported hosts; confirm owed resize, scene-build, geometry-ack and configured display-off deadlines still fire.
