# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-C-4/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-C-4/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-C-4/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-C-4/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-C-4/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.307s (elapsed_ms=1307), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778452530 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=73.0
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=26.6
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(73.0%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=116 reversals=9 sweeps=4 elapsed_ms=1007 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=83 total_dctxt=1018
1034394 timeout dticks=0 dctxt=0
1034398 flamewm-wayland dticks=71 dctxt=717
1034575 timeout dticks=0 dctxt=0
1034578 flamewm-desktop dticks=12 dctxt=301
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=71.7% self_wall=716.87ms
 icon.queue.wait share=58.2% self_wall=582.45ms
 render.layout share=10.4% self_wall=104.46ms
 render.draw share=5.6% self_wall=55.56ms
 icon.first_raster share=2.3% self_wall=22.79ms
 icon.result.wake_to_apply share=1.2% self_wall=12.37ms
 render.region share=0.8% self_wall=7.84ms
 desktop.icon.resolve share=0.3% self_wall=3.43ms
 desktop.sync_document share=0.3% self_wall=2.79ms
 render.present share=0.2% self_wall=1.98ms
 render.paint share=0.2% self_wall=1.95ms
 icon.rasterize share=0.1% self_wall=1.10ms
 render.shape share=0.0% self_wall=0.22ms
 desktop.scan share=0.0% self_wall=0.05ms
 render.flush share=0.0% self_wall=0.01ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=0.0% wall=0.00ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(86.1%) icon.resolve.semantic(71.7%) icon.queue.wait(58.2%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
