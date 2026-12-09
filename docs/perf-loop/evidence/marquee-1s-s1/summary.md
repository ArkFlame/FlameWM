# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-1s-s1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-1s-s1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-1s-s1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-1s-s1/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=33.4
 wmwayland.dispatch.wayland share=0.6
 wmwayland.dispatch.flush share=0.2
 wmwayland.timer share=0.0
 wait share=65.8
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(33.4%) wmwayland.dispatch.wayland(0.6%) wmwayland.dispatch.flush(0.2%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=121 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=7 total_dctxt=84
189547 timeout dticks=0 dctxt=0
189568 flamewm-wayland dticks=6 dctxt=61
189774 timeout dticks=0 dctxt=0
189776 flamewm-desktop dticks=1 dctxt=23
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 s minimum-interval window (startup included), NOT the 1 s tick.
```
 icon.resolve.semantic share=6.2% self_wall=617.60ms
 icon.queue.wait share=1.3% self_wall=134.26ms
 render.draw share=1.0% self_wall=99.87ms
 render.layout share=0.9% self_wall=90.31ms
 render.region share=0.7% self_wall=65.36ms
 render.paint share=0.5% self_wall=53.98ms
 icon.result.wake_to_apply share=0.2% self_wall=20.69ms
 icon.first_raster share=0.2% self_wall=17.09ms
 wait share=88.9% wall=8887.95ms
COUNTERS:
 desktop.selection.visible value=92
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(6.2%) icon.queue.wait(1.3%) render.draw(1.0%)  (10 s window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
