# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=12 epoch_ms=1796832239156 overlap_ms=972
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.212s (elapsed_ms=1212), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=12.5
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=87.0
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(12.5%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8 inject_start_ms=1635437222 inject_end_ms=1635438427

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=101 total_dctxt=1071
1541638 timeout dticks=0 dctxt=0
1541642 flamewm-wayland dticks=87 dctxt=787
1541705 timeout dticks=0 dctxt=0
1541709 flamewm-desktop dticks=14 dctxt=284
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=35.0% self_wall=350.39ms
 icon.queue.wait share=9.5% self_wall=95.06ms
 render.layout share=4.1% self_wall=40.97ms
 render.draw share=2.3% self_wall=23.40ms
 render.paint share=0.7% self_wall=6.66ms
 icon.first_raster share=0.6% self_wall=5.69ms
 icon.result.wake_to_apply share=0.5% self_wall=5.43ms
 desktop.sync_document share=0.2% self_wall=2.24ms
 render.region share=0.1% self_wall=1.25ms
 icon.rasterize share=0.1% self_wall=1.01ms
 desktop.icon.resolve share=0.0% self_wall=0.34ms
 render.flush share=0.0% self_wall=0.17ms
 render.present share=0.0% self_wall=0.12ms
 render.shape share=0.0% self_wall=0.11ms
 desktop.scan share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=46.7% wall=467.10ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(35.0%) icon.queue.wait(9.5%) render.layout(4.1%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
