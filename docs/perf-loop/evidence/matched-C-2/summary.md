# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-C-2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-C-2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-C-2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-C-2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-C-2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 0.703s (elapsed_ms=703), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778070958 overlap_ms=389
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=12.5
 wmwayland.dispatch.wayland share=0.3
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=87.1
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(12.5%) wmwayland.dispatch.wayland(0.3%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=105 total_dctxt=1056
998537 timeout dticks=0 dctxt=0
998542 flamewm-wayland dticks=96 dctxt=765
998609 timeout dticks=0 dctxt=0
998625 flamewm-desktop dticks=9 dctxt=291
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=31.7% self_wall=316.88ms
 icon.queue.wait share=7.7% self_wall=77.13ms
 render.layout share=4.7% self_wall=47.46ms
 render.draw share=2.5% self_wall=25.49ms
 icon.first_raster share=0.7% self_wall=6.82ms
 icon.result.wake_to_apply share=0.6% self_wall=6.38ms
 desktop.sync_document share=0.2% self_wall=2.38ms
 render.region share=0.2% self_wall=1.64ms
 render.paint share=0.2% self_wall=1.52ms
 icon.rasterize share=0.1% self_wall=1.03ms
 render.flush share=0.0% self_wall=0.41ms
 desktop.icon.resolve share=0.0% self_wall=0.38ms
 render.present share=0.0% self_wall=0.13ms
 render.shape share=0.0% self_wall=0.13ms
 desktop.scan share=0.0% self_wall=0.04ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=51.2% wall=512.18ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(31.7%) render.draw(12.4%) icon.queue.wait(7.7%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
