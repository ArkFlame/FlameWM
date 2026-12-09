# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-B-1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-B-1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-B-1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-B-1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-B-1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 0.761s (elapsed_ms=761), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778353905 overlap_ms=399
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=9.3
 wmwayland.dispatch.wayland share=0.2
 wmwayland.dispatch.flush share=0.0
 wmwayland.timer share=0.0
 wait share=90.4
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(9.3%) wmwayland.dispatch.wayland(0.2%) wmwayland.timer(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1002 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=104 total_dctxt=994
1020348 timeout dticks=0 dctxt=0
1020352 flamewm-wayland dticks=96 dctxt=836
1020410 timeout dticks=0 dctxt=0
1020425 flamewm-desktop dticks=8 dctxt=158
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=4.2% self_wall=415.24ms
 icon.queue.wait share=1.5% self_wall=148.00ms
 render.layout share=0.5% self_wall=47.33ms
 render.draw share=0.2% self_wall=21.37ms
 icon.first_raster share=0.1% self_wall=7.77ms
 icon.result.wake_to_apply share=0.1% self_wall=7.44ms
 render.region share=0.0% self_wall=3.19ms
 desktop.sync_document share=0.0% self_wall=2.55ms
 wait share=93.4% wall=9343.49ms
COUNTERS:
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(4.2%) icon.queue.wait(1.5%) render.layout(0.5%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
