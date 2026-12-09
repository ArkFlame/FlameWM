# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-B-3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-B-3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-B-3/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-B-3/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-B-3/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 0.409s (elapsed_ms=409), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778083998 overlap_ms=50
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=9.5
 wmwayland.dispatch.wayland share=0.3
 wmwayland.dispatch.flush share=0.0
 wmwayland.timer share=0.0
 wait share=90.2
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(9.5%) wmwayland.dispatch.wayland(0.3%) wmwayland.timer(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=100 total_dctxt=990
1000358 timeout dticks=0 dctxt=0
1000362 flamewm-wayland dticks=93 dctxt=829
1000425 timeout dticks=0 dctxt=0
1000429 flamewm-desktop dticks=7 dctxt=161
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=3.8% self_wall=375.31ms
 icon.queue.wait share=1.3% self_wall=125.25ms
 render.layout share=0.4% self_wall=44.66ms
 render.draw share=0.2% self_wall=21.58ms
 icon.first_raster share=0.1% self_wall=7.04ms
 icon.result.wake_to_apply share=0.1% self_wall=6.74ms
 render.region share=0.0% self_wall=3.29ms
 desktop.sync_document share=0.0% self_wall=2.66ms
 wait share=94.1% wall=9410.34ms
COUNTERS:
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(3.8%) icon.queue.wait(1.3%) render.layout(0.4%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
