V21-DONE
# L752 wm-wayland idle wake audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, key semantics; no new Cargo deps; no startup-time connections; no cross-cutting counters; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-wm-wayland: same idle timer audit; one fix only if an event source already exists.

## Evidence before edit
- `state/mod.rs:1126-1128` arms the idle timer during State construction.
- `drm/outputs.rs:307-344` arms at startup and input; `arm_idle_timer` refuses to arm without idle candidates.
- `drm/outputs.rs:546-565` registers each successfully initialized output's power capability, but did not arm the timer after registration.
- Therefore a session that receives no input after output initialization never starts its idle-off timer.
- Current path checked: `init_output`'s successful `build_output` branch. `.vendor` has no local files available for a relevant precedent.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-wm-wayland/src/drm/outputs.rs`: arm the existing idle timer when a DRM output is registered.
  - `docs/fusion/v21-units/L752-wm-wayland-idle-wake.md`: record source evidence, completion, and future acceptance.
- Blockers: no source blocker; compilation and runtime verification are prohibited by the source-only contract.
- Next worst problems found: none confirmed in the bounded idle timer/output-registration path.
- Future acceptance observations: with idle display-off enabled and no input after compositor startup, verify the output powers off at the configured deadline; verify input wakes an idle-off output and later inactivity starts a fresh deadline; verify an idle inhibitor suppresses off and its release schedules the remaining deadline.
