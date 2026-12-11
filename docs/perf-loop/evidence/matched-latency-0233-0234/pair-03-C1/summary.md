# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796831880152 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.215s (elapsed_ms=1215), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=11.9
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=87.7
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(11.9%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8 inject_start_ms=1635078420 inject_end_ms=1635079625

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=131 total_dctxt=1150
1479394 timeout dticks=0 dctxt=0
1479406 flamewm-wayland dticks=92 dctxt=847
1479496 timeout dticks=0 dctxt=0
1479498 flamewm-desktop dticks=39 dctxt=303
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=34.5% self_wall=345.43ms
 icon.queue.wait share=9.5% self_wall=94.92ms
 render.layout share=4.2% self_wall=41.86ms
 render.draw share=2.5% self_wall=24.68ms
 render.paint share=0.7% self_wall=6.78ms
 icon.first_raster share=0.6% self_wall=6.09ms
 icon.result.wake_to_apply share=0.6% self_wall=5.79ms
 desktop.sync_document share=0.3% self_wall=2.69ms
 render.region share=0.1% self_wall=1.35ms
 icon.rasterize share=0.1% self_wall=0.93ms
 render.flush share=0.0% self_wall=0.33ms
 desktop.icon.resolve share=0.0% self_wall=0.31ms
 render.present share=0.0% self_wall=0.16ms
 render.shape share=0.0% self_wall=0.15ms
 desktop.scan share=0.0% self_wall=0.05ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=46.8% wall=468.48ms
COUNTERS:
 desktop.rubber.scan value=10
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(34.5%) render.draw(13.8%) icon.queue.wait(9.5%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
