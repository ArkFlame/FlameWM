# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-1s-s2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-1s-s2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-1s-s2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-1s-s2/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=42.5
 wmwayland.dispatch.wayland share=0.5
 wmwayland.dispatch.flush share=0.2
 wmwayland.timer share=0.0
 wait share=56.7
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(42.5%) wmwayland.dispatch.wayland(0.5%) wmwayland.dispatch.flush(0.2%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=119 reversals=9 sweeps=4 elapsed_ms=1003 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=4 total_dctxt=45
192539 timeout dticks=0 dctxt=0
192540 flamewm-wayland dticks=4 dctxt=29
192627 timeout dticks=0 dctxt=0
192644 flamewm-desktop dticks=0 dctxt=16
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 s minimum-interval window (startup included), NOT the 1 s tick.
```
 icon.resolve.semantic share=6.6% self_wall=660.86ms
 icon.queue.wait share=1.6% self_wall=159.62ms
 render.draw share=1.3% self_wall=126.84ms
 render.layout share=1.0% self_wall=104.34ms
 render.region share=0.7% self_wall=74.95ms
 icon.result.wake_to_apply share=0.4% self_wall=36.53ms
 render.paint share=0.3% self_wall=32.47ms
 icon.first_raster share=0.2% self_wall=17.10ms
 wait share=87.7% wall=8769.66ms
COUNTERS:
 desktop.selection.visible value=61
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(6.6%) icon.queue.wait(1.6%) render.draw(1.3%)  (10 s window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
