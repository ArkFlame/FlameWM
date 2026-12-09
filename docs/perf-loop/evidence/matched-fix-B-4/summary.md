# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-B-4/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-B-4/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-B-4/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-B-4/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-B-4/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.286s (elapsed_ms=1286), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=12 epoch_ms=1796778438323 overlap_ms=954
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=62.6
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=36.9
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(62.6%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=117 reversals=9 sweeps=4 elapsed_ms=1003 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=98 total_dctxt=916
1032194 timeout dticks=0 dctxt=0
1032198 flamewm-wayland dticks=87 dctxt=658
1032345 timeout dticks=0 dctxt=0
1032351 flamewm-desktop dticks=11 dctxt=258
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=11.2% self_wall=1120.16ms
 icon.queue.wait share=1.8% self_wall=182.76ms
 render.draw share=1.2% self_wall=120.22ms
 render.layout share=1.0% self_wall=97.72ms
 render.present share=0.3% self_wall=29.94ms
 render.region share=0.2% self_wall=23.13ms
 icon.first_raster share=0.2% self_wall=16.68ms
 icon.result.wake_to_apply share=0.1% self_wall=14.53ms
 wait share=83.8% wall=8383.76ms
COUNTERS:
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(11.2%) icon.queue.wait(1.8%) render.draw(1.2%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
