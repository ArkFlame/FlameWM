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

## V21 worker pass

- Status: partial; no useful production code landed. `V21-OPEN` remains unchanged.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, and `flamewm-reference-mining` loaded.
- Current-source findings: no clock/damage mechanism exists under
  `crates/flamewm-shell/src/taskbar/**`; `taskbar/status/mod.rs:16-39` projects
  status views/popovers and avoids popup row/string construction in its tray-only
  `views` path. `taskbar/status/network.rs:75-116` calculates AP count and then
  iterates the APs again to select visible rows; no evidence here proves this is
  on a hot path or is a regression, so it was not changed.
- Cross-owner blocker: the requested behavior resides in
  `crates/flamewm-shell/src/app/timers.rs` and the canonical renderer damage
  owner, both outside this unit's allowed paths. The exact minimal hub request
  remains in `docs/fusion/v21-units/L149-taskbar-clock-damage.hub.md`.
- Reference evidence: bounded `.vendor/**` filename search for taskbar, clock,
  or damage returned no files; no reference informed implementation.
- Files changed: this unit file — recorded current source evidence, ownership
  blocker, and future acceptance observations.
- Blockers: caller and renderer damage API require shared-owner work; no taskbar-
  only helper can satisfy the mission without being unwired.
- Next worst source-confirmed problem: the clock tick's whole-surface redraw on
  changed text/date, as already specified in the hub request. The AP double scan
  above is a further candidate, but must be traced to a real caller/hot path
  before modifying it.
- Future acceptance observations: time rollover damages only clock pixels;
  date rollover damages both time/date bounds; identical projected text submits
  no damage; alpha/background restoration remains correct.
- No build, test, runtime, or renderer validation was performed, as prohibited.
