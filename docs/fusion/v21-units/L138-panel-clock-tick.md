V21-OPEN
# L138-panel-clock-tick

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs, taskbar/status/clock*.rs. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Taskbar clock: arm one timer at the next minute boundary (or second only when seconds are shown); no per-frame poll.

## Evidence
