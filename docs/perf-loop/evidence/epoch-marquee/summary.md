# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/epoch-marquee/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/epoch-marquee/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/epoch-marquee/environment.txt`
- Profiler files: `docs/perf-loop/evidence/epoch-marquee/profiles/`
- Tick epochs: `docs/perf-loop/evidence/epoch-marquee/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.230s (elapsed_ms=1230), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796770532109 overlap_ms=974
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=16.1
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=83.5
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(16.1%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=117 total_dctxt=1075
398791 timeout dticks=0 dctxt=0
398795 flamewm-wayland dticks=108 dctxt=898
398878 timeout dticks=0 dctxt=0
398882 flamewm-desktop dticks=9 dctxt=177
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=2.9% self_wall=288.58ms
 render.layout share=0.7% self_wall=65.35ms
 icon.queue.wait share=0.4% self_wall=42.40ms
 render.draw share=0.3% self_wall=28.50ms
 icon.first_raster share=0.1% self_wall=7.10ms
 icon.result.wake_to_apply share=0.1% self_wall=6.70ms
 render.shape share=0.0% self_wall=4.19ms
 render.region share=0.0% self_wall=4.18ms
 wait share=95.5% wall=9545.12ms
COUNTERS:
 desktop.selection.visible value=6
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(2.9%) render.layout(0.7%) icon.queue.wait(0.4%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
