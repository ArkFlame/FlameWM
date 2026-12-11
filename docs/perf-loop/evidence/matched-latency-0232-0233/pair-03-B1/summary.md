# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-B1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-B1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-B1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-B1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-B1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=10 epoch_ms=1796829645519 overlap_ms=374
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.212s (elapsed_ms=1212), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=5.2
 wmwayland.dispatch.wayland share=0.1
 wmwayland.dispatch.flush share=0.0
 wmwayland.timer share=0.0
 wait share=94.6
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(5.2%) wmwayland.dispatch.wayland(0.1%) wmwayland.timer(0.0%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1000 step_ms=8 inject_start_ms=1632844453 inject_end_ms=1632845653

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=126 total_dctxt=1053
1261789 timeout dticks=0 dctxt=0
1261793 flamewm-wayland dticks=113 dctxt=774
1261861 timeout dticks=0 dctxt=0
1261863 flamewm-desktop dticks=13 dctxt=279
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=40.1% self_wall=400.68ms
 icon.queue.wait share=9.4% self_wall=93.68ms
 render.layout share=5.7% self_wall=57.44ms
 render.draw share=3.0% self_wall=29.69ms
 icon.first_raster share=0.9% self_wall=9.10ms
 icon.result.wake_to_apply share=0.9% self_wall=8.59ms
 render.shape share=0.6% self_wall=5.91ms
 desktop.sync_document share=0.3% self_wall=2.95ms
 render.region share=0.2% self_wall=1.62ms
 render.paint share=0.2% self_wall=1.51ms
 icon.rasterize share=0.1% self_wall=1.30ms
 desktop.icon.resolve share=0.0% self_wall=0.47ms
 render.present share=0.0% self_wall=0.15ms
 render.flush share=0.0% self_wall=0.14ms
 desktop.scan share=0.0% self_wall=0.06ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=38.7% wall=386.71ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(40.1%) icon.queue.wait(9.4%) render.draw(8.6%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
