# L149 shared-hub request: clock-local damage

## Evidence and ownership

The clock tick is owned outside the assigned taskbar subtree. In
`crates/flamewm-shell/src/app/timers.rs`, `tick` updates each panel document and
calls `runtime.redraw(handle)` at lines 249–281 when clock text/date projection
changes. The single unchanged time text is already skipped (`time_changed` at
lines 243–278); a changed display causes a whole-surface redraw. Clock node
projection is likewise outside taskbar ownership. No useful, fully wired
change exists under `crates/flamewm-shell/src/taskbar/**` for this mechanism.

## Minimal requested change

In the clock tick caller (`crates/flamewm-shell/src/app/timers.rs`, clock
projection loop), retain each panel's clock element damage bounds from the
document after a successful text/date projection, and submit that rect through
the existing renderer damage API instead of `runtime.redraw(handle)`. Preserve
the current no-op behavior when text is unchanged, and include both time and
date bounds when the date projection changes. If no document/renderer API
exposes safe local damage end-to-end, provide the smallest typed API through
its canonical renderer owner and wire it here; do not add a taskbar-only helper
that is not on this call path.

## Constraints and follow-up evidence

Do not change minute scheduling, formatting, projection ownership, or renderer
transport from this taskbar unit. No `.vendor` taskbar/clock/damage files were
found by bounded filename search; no vendor precedent informed this request.
Source inspection only; no build, test, runtime, or renderer validation was
performed. Future acceptance: minute rollover changes only clock pixels on
each panel, date rollover includes date pixels, and unchanged text submits no
damage, with correct alpha/background restoration.
