# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-08-B1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=12 epoch_ms=1796832199204 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.215s (elapsed_ms=1215), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=16.1
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=83.3
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(16.1%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8 inject_start_ms=1635397422 inject_end_ms=1635398629

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=128 total_dctxt=1077
1536555 timeout dticks=0 dctxt=0
1536559 flamewm-wayland dticks=110 dctxt=798
1536644 timeout dticks=0 dctxt=0
1536646 flamewm-desktop dticks=18 dctxt=279
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=40.0% self_wall=400.25ms
 icon.queue.wait share=9.4% self_wall=93.76ms
 render.layout share=5.4% self_wall=54.02ms
 render.draw share=2.9% self_wall=28.86ms
 icon.first_raster share=0.8% self_wall=8.46ms
 icon.result.wake_to_apply share=0.8% self_wall=8.02ms
 render.shape share=0.8% self_wall=7.56ms
 render.paint share=0.7% self_wall=7.45ms
 desktop.sync_document share=0.3% self_wall=2.98ms
 render.region share=0.2% self_wall=1.64ms
 icon.rasterize share=0.1% self_wall=1.16ms
 desktop.icon.resolve share=0.1% self_wall=0.53ms
 render.present share=0.0% self_wall=0.18ms
 render.flush share=0.0% self_wall=0.13ms
 desktop.scan share=0.0% self_wall=0.05ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=38.5% wall=384.92ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(40.0%) icon.queue.wait(9.4%) render.layout(5.4%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
