# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=10 epoch_ms=1796831984531 overlap_ms=364
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.218s (elapsed_ms=1218), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=6.7
 wmwayland.dispatch.wayland share=0.2
 wmwayland.dispatch.flush share=0.0
 wmwayland.timer share=0.0
 wait share=93.2
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(6.7%) wmwayland.dispatch.wayland(0.2%) wmwayland.timer(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8 inject_start_ms=1635183476 inject_end_ms=1635184681

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=150 total_dctxt=1298
1496291 timeout dticks=0 dctxt=0
1496296 flamewm-wayland dticks=125 dctxt=949
1496397 timeout dticks=0 dctxt=0
1496402 flamewm-desktop dticks=25 dctxt=349
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=51.6% self_wall=516.09ms
 icon.queue.wait share=12.5% self_wall=125.24ms
 render.layout share=5.8% self_wall=58.36ms
 render.draw share=3.6% self_wall=36.14ms
 render.paint share=1.0% self_wall=9.61ms
 icon.first_raster share=0.9% self_wall=9.00ms
 icon.result.wake_to_apply share=0.8% self_wall=7.82ms
 desktop.sync_document share=0.6% self_wall=5.96ms
 icon.rasterize share=0.2% self_wall=2.50ms
 render.region share=0.2% self_wall=1.72ms
 desktop.icon.resolve share=0.0% self_wall=0.49ms
 render.present share=0.0% self_wall=0.24ms
 render.shape share=0.0% self_wall=0.21ms
 render.flush share=0.0% self_wall=0.18ms
 desktop.scan share=0.0% self_wall=0.04ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=22.6% wall=226.38ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(51.6%) render.draw(13.9%) icon.queue.wait(12.5%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
