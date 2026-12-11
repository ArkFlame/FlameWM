# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-C2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-C2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-C2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-C2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-C2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796832225238 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.215s (elapsed_ms=1215), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=16.1
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=83.4
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(16.1%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8 inject_start_ms=1635423420 inject_end_ms=1635424626

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=121 total_dctxt=1044
1539946 timeout dticks=0 dctxt=0
1539950 flamewm-wayland dticks=104 dctxt=760
1540031 timeout dticks=0 dctxt=0
1540033 flamewm-desktop dticks=17 dctxt=284
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=37.6% self_wall=375.66ms
 icon.queue.wait share=8.4% self_wall=84.01ms
 render.layout share=5.4% self_wall=54.24ms
 render.draw share=3.3% self_wall=33.09ms
 icon.first_raster share=1.0% self_wall=9.79ms
 icon.result.wake_to_apply share=0.9% self_wall=9.17ms
 render.shape share=0.7% self_wall=7.37ms
 render.paint share=0.6% self_wall=6.25ms
 desktop.sync_document share=0.3% self_wall=3.00ms
 icon.rasterize share=0.1% self_wall=1.23ms
 render.region share=0.1% self_wall=1.06ms
 desktop.icon.resolve share=0.1% self_wall=0.77ms
 render.present share=0.0% self_wall=0.16ms
 render.flush share=0.0% self_wall=0.10ms
 desktop.scan share=0.0% self_wall=0.04ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=41.4% wall=414.04ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(37.6%) icon.queue.wait(8.4%) render.layout(5.4%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
