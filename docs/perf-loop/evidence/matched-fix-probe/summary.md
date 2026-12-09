# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-probe/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-probe/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-probe/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-probe/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-probe/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.218s (elapsed_ms=1218), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=10 epoch_ms=1796778331502 overlap_ms=365
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=2.9
 wmwayland.dispatch.wayland share=0.1
 wmwayland.dispatch.flush share=0.0
 wmwayland.timer share=0.0
 wait share=97.0
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(2.9%) wmwayland.dispatch.wayland(0.1%) wmwayland.timer(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=114 total_dctxt=983
1018529 timeout dticks=0 dctxt=0
1018533 flamewm-wayland dticks=105 dctxt=828
1018615 timeout dticks=0 dctxt=0
1018617 flamewm-desktop dticks=9 dctxt=155
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=3.8% self_wall=380.48ms
 icon.queue.wait share=1.0% self_wall=103.89ms
 render.layout share=0.5% self_wall=47.61ms
 render.draw share=0.3% self_wall=30.61ms
 render.paint share=0.2% self_wall=15.11ms
 render.region share=0.1% self_wall=14.15ms
 icon.first_raster share=0.1% self_wall=6.78ms
 icon.result.wake_to_apply share=0.1% self_wall=6.42ms
 wait share=93.9% wall=9388.70ms
COUNTERS:
 desktop.selection.visible value=52
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(3.8%) icon.queue.wait(1.0%) render.layout(0.5%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
