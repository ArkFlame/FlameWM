# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-C-3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-C-3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-C-3/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-C-3/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-C-3/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 0.601s (elapsed_ms=601), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778097387 overlap_ms=601
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=12.5
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=87.0
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(12.5%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=107 total_dctxt=1077
1002016 timeout dticks=0 dctxt=0
1002031 flamewm-wayland dticks=97 dctxt=790
1002127 timeout dticks=0 dctxt=0
1002131 flamewm-desktop dticks=10 dctxt=287
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=33.1% self_wall=330.67ms
 icon.queue.wait share=8.2% self_wall=81.54ms
 render.layout share=4.4% self_wall=43.66ms
 render.draw share=2.3% self_wall=23.37ms
 icon.first_raster share=0.7% self_wall=7.25ms
 icon.result.wake_to_apply share=0.7% self_wall=6.68ms
 desktop.sync_document share=0.2% self_wall=2.34ms
 render.paint share=0.1% self_wall=1.34ms
 icon.rasterize share=0.1% self_wall=1.12ms
 render.region share=0.1% self_wall=1.06ms
 render.flush share=0.1% self_wall=0.72ms
 desktop.icon.resolve share=0.0% self_wall=0.42ms
 render.shape share=0.0% self_wall=0.17ms
 render.present share=0.0% self_wall=0.10ms
 desktop.scan share=0.0% self_wall=0.05ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=50.0% wall=499.50ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(33.1%) render.draw(10.9%) icon.queue.wait(8.2%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
