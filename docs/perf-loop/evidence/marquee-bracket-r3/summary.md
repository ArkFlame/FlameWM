# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-bracket-r3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-bracket-r3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-bracket-r3/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-bracket-r3/profiles/`
- Tick epochs: `docs/perf-loop/evidence/marquee-bracket-r3/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.221s (elapsed_ms=1221), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=10 epoch_ms=1796770480762 overlap_ms=606

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=6.1
 wmwayland.dispatch.wayland share=0.2
 wmwayland.dispatch.flush share=0.0
 wmwayland.timer share=0.0
 wait share=93.7
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(6.1%) wmwayland.dispatch.wayland(0.2%) wmwayland.timer(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=112 total_dctxt=1035
391896 timeout dticks=0 dctxt=0
391900 flamewm-wayland dticks=104 dctxt=859
391961 timeout dticks=0 dctxt=0
391965 flamewm-desktop dticks=8 dctxt=176
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=3.4% self_wall=336.27ms
 icon.queue.wait share=0.8% self_wall=80.76ms
 render.layout share=0.5% self_wall=51.30ms
 render.draw share=0.4% self_wall=36.50ms
 render.paint share=0.2% self_wall=23.64ms
 render.region share=0.2% self_wall=17.78ms
 icon.first_raster share=0.1% self_wall=7.66ms
 icon.result.wake_to_apply share=0.1% self_wall=7.11ms
 wait share=94.3% wall=9425.30ms
COUNTERS:
 desktop.selection.visible value=82
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(3.4%) icon.queue.wait(0.8%) render.layout(0.5%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
