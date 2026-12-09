# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-C-3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-C-3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-C-3/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-C-3/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-C-3/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.262s (elapsed_ms=1262), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778423598 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=70.9
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=28.7
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(70.9%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=120 reversals=10 sweeps=5 elapsed_ms=1010 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=80 total_dctxt=848
1030304 timeout dticks=0 dctxt=0
1030324 flamewm-wayland dticks=70 dctxt=579
1030463 timeout dticks=0 dctxt=0
1030470 flamewm-desktop dticks=10 dctxt=269
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=115.1% self_wall=1151.32ms
 icon.queue.wait share=29.8% self_wall=298.17ms
 render.draw share=9.0% self_wall=90.24ms
 render.layout share=6.5% self_wall=65.00ms
 icon.first_raster share=1.7% self_wall=17.28ms
 icon.result.wake_to_apply share=1.5% self_wall=15.32ms
 desktop.sync_document share=0.6% self_wall=5.63ms
 render.region share=0.5% self_wall=5.14ms
 render.flush share=0.2% self_wall=2.14ms
 render.paint share=0.2% self_wall=1.78ms
 render.shape share=0.2% self_wall=1.74ms
 icon.rasterize share=0.2% self_wall=1.51ms
 desktop.icon.resolve share=0.1% self_wall=1.22ms
 render.present share=0.0% self_wall=0.15ms
 desktop.scan share=0.0% self_wall=0.07ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=0.0% wall=0.00ms
COUNTERS:
 desktop.rubber.scan value=7
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(115.1%) render.draw(35.0%) icon.queue.wait(29.8%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
