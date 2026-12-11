# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796829672309 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.215s (elapsed_ms=1215), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=14.7
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=84.8
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(14.7%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:4 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8 inject_start_ms=1632870472 inject_end_ms=1632871678

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=111 total_dctxt=1095
1266167 timeout dticks=0 dctxt=0
1266171 flamewm-wayland dticks=95 dctxt=817
1266242 timeout dticks=0 dctxt=0
1266246 flamewm-desktop dticks=16 dctxt=278
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=42.3% self_wall=422.78ms
 icon.queue.wait share=11.0% self_wall=109.76ms
 render.layout share=6.3% self_wall=62.52ms
 render.draw share=2.8% self_wall=27.73ms
 render.paint share=1.6% self_wall=16.44ms
 icon.first_raster share=0.9% self_wall=8.58ms
 icon.result.wake_to_apply share=0.8% self_wall=8.24ms
 render.region share=0.3% self_wall=3.02ms
 desktop.sync_document share=0.2% self_wall=1.68ms
 icon.rasterize share=0.1% self_wall=1.40ms
 render.present share=0.1% self_wall=0.93ms
 desktop.icon.resolve share=0.0% self_wall=0.44ms
 render.shape share=0.0% self_wall=0.14ms
 render.flush share=0.0% self_wall=0.11ms
 desktop.scan share=0.0% self_wall=0.06ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=33.6% wall=336.16ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=2
```
TOP3_DESKTOP: icon.resolve.semantic(42.3%) icon.queue.wait(11.0%) render.layout(6.3%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
