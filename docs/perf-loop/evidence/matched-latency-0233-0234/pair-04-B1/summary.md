# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=12 epoch_ms=1796831959190 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.216s (elapsed_ms=1216), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=23.5
 wmwayland.dispatch.wayland share=0.5
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=75.9
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(23.5%) wmwayland.dispatch.wayland(0.5%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8 inject_start_ms=1635157293 inject_end_ms=1635158500

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=145 total_dctxt=1133
1491481 timeout dticks=0 dctxt=0
1491497 flamewm-wayland dticks=121 dctxt=825
1491562 timeout dticks=0 dctxt=0
1491566 flamewm-desktop dticks=24 dctxt=308
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=43.0% self_wall=430.02ms
 icon.queue.wait share=9.7% self_wall=97.22ms
 render.layout share=6.8% self_wall=67.99ms
 render.draw share=3.4% self_wall=33.89ms
 icon.first_raster share=2.7% self_wall=27.46ms
 icon.result.wake_to_apply share=2.6% self_wall=25.62ms
 desktop.sync_document share=1.0% self_wall=10.34ms
 render.paint share=0.7% self_wall=6.79ms
 icon.rasterize share=0.2% self_wall=2.05ms
 render.region share=0.1% self_wall=1.31ms
 desktop.icon.resolve share=0.1% self_wall=0.52ms
 render.flush share=0.0% self_wall=0.25ms
 render.present share=0.0% self_wall=0.18ms
 render.shape share=0.0% self_wall=0.18ms
 desktop.scan share=0.0% self_wall=0.10ms
 render.clear share=0.0% self_wall=0.02ms
 wait share=29.6% wall=296.05ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(43.0%) icon.queue.wait(9.7%) render.draw(7.7%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
