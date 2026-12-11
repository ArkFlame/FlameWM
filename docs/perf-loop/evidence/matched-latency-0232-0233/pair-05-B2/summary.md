# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-B2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-B2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-B2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-B2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-B2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796829763106 overlap_ms=981
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.212s (elapsed_ms=1212), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=12.1
 wmwayland.dispatch.wayland share=0.3
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=87.5
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(12.1%) wmwayland.dispatch.wayland(0.3%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8 inject_start_ms=1632961431 inject_end_ms=1632962637

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=104 total_dctxt=1134
1277923 timeout dticks=0 dctxt=0
1277928 flamewm-wayland dticks=95 dctxt=857
1277990 timeout dticks=0 dctxt=0
1277994 flamewm-desktop dticks=9 dctxt=277
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=36.9% self_wall=369.17ms
 icon.queue.wait share=10.5% self_wall=105.37ms
 render.layout share=4.4% self_wall=43.64ms
 render.draw share=2.6% self_wall=26.03ms
 icon.first_raster share=0.5% self_wall=5.27ms
 icon.result.wake_to_apply share=0.5% self_wall=5.03ms
 desktop.sync_document share=0.2% self_wall=2.26ms
 render.paint share=0.1% self_wall=1.42ms
 render.region share=0.1% self_wall=1.39ms
 icon.rasterize share=0.1% self_wall=1.04ms
 desktop.icon.resolve share=0.0% self_wall=0.36ms
 render.present share=0.0% self_wall=0.18ms
 render.shape share=0.0% self_wall=0.14ms
 render.flush share=0.0% self_wall=0.09ms
 desktop.scan share=0.0% self_wall=0.04ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=43.9% wall=438.57ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(36.9%) render.draw(10.6%) icon.queue.wait(10.5%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
