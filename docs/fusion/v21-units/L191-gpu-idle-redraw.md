V21-OPEN
# L191-gpu-idle-redraw

## Ownership
May edit crates/flamewm-render-x11/src/events/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Idle: when no damage and no animation, the reactor loop must block without periodic redraw wakeups; find any fixed-interval timer and gate on pending work; cite file:line.

## Evidence
