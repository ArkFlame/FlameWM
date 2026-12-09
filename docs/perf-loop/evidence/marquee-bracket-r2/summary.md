# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-bracket-r2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-bracket-r2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-bracket-r2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-bracket-r2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/marquee-bracket-r2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.218s (elapsed_ms=1218), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=10 epoch_ms=1796770447831 overlap_ms=833

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.wayland share=0.0
 wmwayland.dispatch.flush share=0.0
 wait share=100.0
```
TOP3_AVOIDABLE: wmwayland.dispatch.wayland(0.0%) wmwayland.dispatch.flush(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1003 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=111 total_dctxt=1012
385365 timeout dticks=0 dctxt=0
385369 flamewm-wayland dticks=103 dctxt=846
385491 timeout dticks=0 dctxt=0
385499 flamewm-desktop dticks=8 dctxt=166
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=3.6% self_wall=358.80ms
 icon.queue.wait share=0.8% self_wall=81.19ms
 render.layout share=0.6% self_wall=57.39ms
 render.draw share=0.3% self_wall=25.89ms
 render.region share=0.1% self_wall=9.86ms
 icon.first_raster share=0.1% self_wall=9.05ms
 icon.result.wake_to_apply share=0.1% self_wall=8.41ms
 render.shape share=0.1% self_wall=6.19ms
 wait share=94.3% wall=9433.32ms
COUNTERS:
 desktop.selection.visible value=6
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(3.6%) icon.queue.wait(0.8%) render.layout(0.6%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
