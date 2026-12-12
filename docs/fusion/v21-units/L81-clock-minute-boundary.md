V21-OPEN
# L81-clock-minute-boundary

## Ownership
Sole writer: crates/flamewm-shell-core/src/clock.rs and crates/flamewm-shell/src/taskbar/status/clock*.rs (if present, else the taskbar clock projection file). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Taskbar clock: arm one one-shot timer at the next minute (or second only when the format shows seconds), no periodic poll, DST/suspend-safe (use wall clock re-read on fire); project text only when the formatted string changed; none while the taskbar is hidden/covered.

## Handoff sections
9 (G01)

## Evidence
