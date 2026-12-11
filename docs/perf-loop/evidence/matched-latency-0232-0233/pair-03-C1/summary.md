# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796829659335 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.213s (elapsed_ms=1213), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=18.6
 wmwayland.dispatch.wayland share=0.5
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=80.8
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(18.6%) wmwayland.dispatch.wayland(0.5%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:4 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1001 step_ms=8 inject_start_ms=1632857455 inject_end_ms=1632858657

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=129 total_dctxt=1082
1263507 timeout dticks=0 dctxt=0
1263511 flamewm-wayland dticks=110 dctxt=802
1263598 timeout dticks=0 dctxt=0
1263600 flamewm-desktop dticks=19 dctxt=280
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=39.4% self_wall=394.12ms
 icon.queue.wait share=10.2% self_wall=102.11ms
 render.layout share=5.3% self_wall=52.73ms
 render.draw share=3.0% self_wall=30.36ms
 icon.first_raster share=0.8% self_wall=8.31ms
 icon.result.wake_to_apply share=0.8% self_wall=7.88ms
 render.paint share=0.6% self_wall=6.26ms
 render.shape share=0.6% self_wall=6.00ms
 desktop.sync_document share=0.2% self_wall=2.12ms
 icon.rasterize share=0.1% self_wall=1.12ms
 render.region share=0.1% self_wall=1.12ms
 desktop.icon.resolve share=0.1% self_wall=0.66ms
 render.present share=0.0% self_wall=0.24ms
 render.flush share=0.0% self_wall=0.11ms
 desktop.scan share=0.0% self_wall=0.04ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=38.7% wall=386.83ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=2
```
TOP3_DESKTOP: icon.resolve.semantic(39.4%) icon.queue.wait(10.2%) render.layout(5.3%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
