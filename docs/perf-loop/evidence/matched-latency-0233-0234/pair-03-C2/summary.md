# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-C2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796831893145 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.212s (elapsed_ms=1212), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=12.4
 wmwayland.dispatch.wayland share=0.3
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=87.2
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(12.4%) wmwayland.dispatch.wayland(0.3%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8 inject_start_ms=1635091436 inject_end_ms=1635092641

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=108 total_dctxt=1084
1481387 timeout dticks=0 dctxt=0
1481391 flamewm-wayland dticks=93 dctxt=798
1481452 timeout dticks=0 dctxt=0
1481456 flamewm-desktop dticks=15 dctxt=286
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=37.1% self_wall=371.27ms
 icon.queue.wait share=10.2% self_wall=102.00ms
 render.layout share=5.1% self_wall=50.70ms
 render.draw share=2.7% self_wall=26.54ms
 render.paint share=0.6% self_wall=6.39ms
 icon.first_raster share=0.6% self_wall=5.87ms
 icon.result.wake_to_apply share=0.5% self_wall=5.50ms
 desktop.sync_document share=0.2% self_wall=2.32ms
 render.region share=0.1% self_wall=1.25ms
 icon.rasterize share=0.1% self_wall=1.08ms
 render.flush share=0.0% self_wall=0.37ms
 desktop.icon.resolve share=0.0% self_wall=0.34ms
 render.present share=0.0% self_wall=0.18ms
 render.shape share=0.0% self_wall=0.17ms
 desktop.scan share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=42.6% wall=425.97ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(37.1%) render.draw(11.8%) icon.queue.wait(10.2%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
