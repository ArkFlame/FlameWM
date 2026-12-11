# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-B2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-B2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-B2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-B2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-03-B2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796831906229 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.214s (elapsed_ms=1214), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=21.6
 wmwayland.dispatch.wayland share=0.6
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=77.7
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(21.6%) wmwayland.dispatch.wayland(0.6%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1004 step_ms=8 inject_start_ms=1635104445 inject_end_ms=1635105649

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=135 total_dctxt=1125
1483175 timeout dticks=0 dctxt=0
1483179 flamewm-wayland dticks=114 dctxt=818
1483307 timeout dticks=0 dctxt=0
1483309 flamewm-desktop dticks=21 dctxt=307
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=35.6% self_wall=356.14ms
 icon.queue.wait share=6.8% self_wall=67.69ms
 render.layout share=5.4% self_wall=53.54ms
 render.draw share=2.5% self_wall=25.45ms
 icon.first_raster share=0.8% self_wall=8.09ms
 icon.result.wake_to_apply share=0.8% self_wall=7.70ms
 render.paint share=0.6% self_wall=6.13ms
 render.shape share=0.5% self_wall=5.26ms
 desktop.sync_document share=0.3% self_wall=2.50ms
 render.region share=0.1% self_wall=1.19ms
 icon.rasterize share=0.1% self_wall=1.00ms
 desktop.icon.resolve share=0.0% self_wall=0.45ms
 render.present share=0.0% self_wall=0.14ms
 render.flush share=0.0% self_wall=0.11ms
 desktop.scan share=0.0% self_wall=0.04ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=46.5% wall=464.56ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(35.6%) icon.queue.wait(6.8%) render.layout(5.4%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
