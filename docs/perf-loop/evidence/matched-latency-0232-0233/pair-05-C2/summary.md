# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0232-0233/pair-05-C2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796829750151 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.213s (elapsed_ms=1213), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=15.9
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=83.6
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(15.9%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1001 step_ms=8 inject_start_ms=1632948416 inject_end_ms=1632949618

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=113 total_dctxt=1128
1276411 timeout dticks=0 dctxt=0
1276415 flamewm-wayland dticks=97 dctxt=851
1276494 timeout dticks=0 dctxt=0
1276496 flamewm-desktop dticks=16 dctxt=277
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=34.7% self_wall=347.23ms
 icon.queue.wait share=8.2% self_wall=82.27ms
 render.layout share=4.1% self_wall=41.14ms
 render.draw share=2.5% self_wall=24.56ms
 render.paint share=0.7% self_wall=7.30ms
 icon.first_raster share=0.6% self_wall=5.92ms
 icon.result.wake_to_apply share=0.5% self_wall=5.46ms
 render.shape share=0.5% self_wall=5.02ms
 desktop.sync_document share=0.2% self_wall=1.95ms
 render.region share=0.1% self_wall=1.47ms
 icon.rasterize share=0.1% self_wall=1.07ms
 desktop.icon.resolve share=0.0% self_wall=0.41ms
 render.present share=0.0% self_wall=0.13ms
 render.flush share=0.0% self_wall=0.08ms
 desktop.scan share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=47.6% wall=475.95ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(34.7%) render.draw(11.6%) render.paint(8.7%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
