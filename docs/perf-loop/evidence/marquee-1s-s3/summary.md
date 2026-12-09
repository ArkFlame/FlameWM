# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-1s-s3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-1s-s3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-1s-s3/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-1s-s3/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=55.9
 wmwayland.dispatch.wayland share=0.6
 wmwayland.dispatch.flush share=0.4
 wmwayland.timer share=0.0
 wait share=43.1
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(55.9%) wmwayland.dispatch.wayland(0.6%) wmwayland.dispatch.flush(0.4%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=116 reversals=9 sweeps=4 elapsed_ms=1004 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=5 total_dctxt=53
195795 timeout dticks=0 dctxt=0
195796 flamewm-wayland dticks=5 dctxt=25
195861 timeout dticks=0 dctxt=0
195865 flamewm-desktop dticks=0 dctxt=28
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 s minimum-interval window (startup included), NOT the 1 s tick.
```
 icon.resolve.semantic share=4.1% self_wall=410.24ms
 render.draw share=1.1% self_wall=108.18ms
 render.layout share=1.0% self_wall=97.05ms
 icon.queue.wait share=0.8% self_wall=75.78ms
 render.region share=0.7% self_wall=74.65ms
 render.paint share=0.2% self_wall=24.67ms
 render.present share=0.1% self_wall=11.19ms
 icon.first_raster share=0.1% self_wall=9.66ms
 wait share=91.7% wall=9167.67ms
COUNTERS:
 desktop.selection.visible value=46
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(4.1%) render.draw(1.1%) render.layout(1.0%)  (10 s window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
