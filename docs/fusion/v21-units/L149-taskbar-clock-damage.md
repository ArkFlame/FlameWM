V21-OPEN
# L149-taskbar-clock-damage

## Ownership
May edit crates/flamewm-shell/src/taskbar/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Taskbar clock/tray: minute rollover repaints only the clock rect; no repaint when text unchanged.

## Evidence

## Completion status: partial — shared-owner implementation required

- No taskbar-owned clock producer/projection or renderer damage submission path
  was found; making a taskbar helper would be unwired.
- `crates/flamewm-shell/src/app/timers.rs:243-281` already formats once for
  panels and skips unchanged time text; changed clock/date projection calls
  `runtime.redraw(handle)`, which redraws the whole surface.
- Clock ticking/projection are outside this unit's allowed ownership. Exact
  caller and minimal damage API request are in
  `docs/fusion/v21-units/L149-taskbar-clock-damage.hub.md`.
- Vendor filename search found no taskbar/clock/damage reference; no vendor
  evidence informed implementation.
- No code landed; V21 remains OPEN. No tests/build/runtime checks were run
  (prohibited by the task contract).
- Next source-confirmed task: implement and wire local clock/date damage in the
  timer caller plus the canonical renderer damage owner. Acceptance: rollover
  changes only time rect (date rect too at date change); identical text causes
  no damage; alpha/background restoration remains correct.
