# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-C-2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-C-2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-C-2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-C-2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-C-2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.239s (elapsed_ms=1239), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778395705 overlap_ms=965
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=21.7
 wmwayland.dispatch.wayland share=0.5
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=77.6
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(21.7%) wmwayland.dispatch.wayland(0.5%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=127 total_dctxt=1134
1025900 timeout dticks=0 dctxt=0
1025904 flamewm-wayland dticks=114 dctxt=842
1025999 timeout dticks=0 dctxt=0
1026001 flamewm-desktop dticks=13 dctxt=292
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=90.9% self_wall=909.08ms
 icon.queue.wait share=29.3% self_wall=293.31ms
 render.layout share=10.2% self_wall=102.39ms
 icon.first_raster share=6.6% self_wall=65.59ms
 render.draw share=6.1% self_wall=61.44ms
 icon.result.wake_to_apply share=6.1% self_wall=61.27ms
 desktop.sync_document share=5.5% self_wall=54.96ms
 render.shape share=0.5% self_wall=5.23ms
 render.present share=0.3% self_wall=3.17ms
 render.paint share=0.2% self_wall=1.66ms
 render.region share=0.2% self_wall=1.56ms
 icon.rasterize share=0.2% self_wall=1.50ms
 desktop.icon.resolve share=0.0% self_wall=0.38ms
 desktop.scan share=0.0% self_wall=0.05ms
 render.flush share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=0.0% wall=0.00ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(90.9%) icon.queue.wait(29.3%) render.layout(10.2%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
