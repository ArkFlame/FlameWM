# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796829737220 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.213s (elapsed_ms=1213), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=13.2
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=86.3
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(13.2%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8 inject_start_ms=1632935431 inject_end_ms=1632936637

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=105 total_dctxt=1084
1274814 timeout dticks=0 dctxt=0
1274818 flamewm-wayland dticks=90 dctxt=806
1274876 timeout dticks=0 dctxt=0
1274878 flamewm-desktop dticks=15 dctxt=278
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=34.7% self_wall=347.21ms
 icon.queue.wait share=9.3% self_wall=93.41ms
 render.layout share=4.2% self_wall=42.44ms
 render.draw share=2.4% self_wall=23.78ms
 icon.first_raster share=0.6% self_wall=6.19ms
 render.paint share=0.6% self_wall=5.88ms
 icon.result.wake_to_apply share=0.6% self_wall=5.84ms
 desktop.sync_document share=0.2% self_wall=2.17ms
 render.region share=0.1% self_wall=1.03ms
 icon.rasterize share=0.1% self_wall=0.93ms
 desktop.icon.resolve share=0.0% self_wall=0.33ms
 render.shape share=0.0% self_wall=0.13ms
 render.present share=0.0% self_wall=0.11ms
 render.flush share=0.0% self_wall=0.10ms
 desktop.scan share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=47.0% wall=470.41ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(34.7%) render.draw(10.2%) icon.queue.wait(9.3%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
