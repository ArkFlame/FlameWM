# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-C-1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-C-1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-C-1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-C-1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-C-1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.231s (elapsed_ms=1231), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778367704 overlap_ms=683
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=55.2
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.2
 wmwayland.timer share=0.0
 wait share=44.2
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(55.2%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.2%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=121 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=97 total_dctxt=1340
1021850 timeout dticks=0 dctxt=0
1021854 flamewm-wayland dticks=84 dctxt=960
1021913 timeout dticks=0 dctxt=0
1021915 flamewm-desktop dticks=13 dctxt=380
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=32.7% self_wall=327.06ms
 icon.queue.wait share=6.9% self_wall=69.01ms
 render.layout share=6.1% self_wall=61.46ms
 render.draw share=2.3% self_wall=23.34ms
 icon.first_raster share=0.9% self_wall=8.65ms
 icon.result.wake_to_apply share=0.8% self_wall=8.31ms
 desktop.sync_document share=0.3% self_wall=2.92ms
 render.paint share=0.1% self_wall=1.39ms
 icon.rasterize share=0.1% self_wall=1.16ms
 render.region share=0.1% self_wall=1.06ms
 desktop.icon.resolve share=0.1% self_wall=0.72ms
 render.flush share=0.0% self_wall=0.33ms
 render.present share=0.0% self_wall=0.14ms
 render.shape share=0.0% self_wall=0.12ms
 desktop.scan share=0.0% self_wall=0.05ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=49.4% wall=494.27ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: render.draw(42.9%) icon.resolve.semantic(32.7%) render.present(8.9%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
