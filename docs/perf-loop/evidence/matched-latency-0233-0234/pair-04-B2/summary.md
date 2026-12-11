# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-B2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796831998443 overlap_ms=937
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.217s (elapsed_ms=1217), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=15.4
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=84.1
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(15.4%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8 inject_start_ms=1635196472 inject_end_ms=1635197679

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=124 total_dctxt=1058
1499188 timeout dticks=0 dctxt=0
1499192 flamewm-wayland dticks=106 dctxt=768
1499384 timeout dticks=0 dctxt=0
1499386 flamewm-desktop dticks=18 dctxt=290
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=78.0% self_wall=780.40ms
 icon.queue.wait share=20.4% self_wall=203.91ms
 render.layout share=11.1% self_wall=110.69ms
 render.draw share=7.2% self_wall=71.72ms
 icon.first_raster share=1.9% self_wall=19.04ms
 render.paint share=1.9% self_wall=18.96ms
 icon.result.wake_to_apply share=1.7% self_wall=16.92ms
 render.shape share=1.0% self_wall=10.17ms
 desktop.sync_document share=0.6% self_wall=5.83ms
 render.region share=0.5% self_wall=5.44ms
 render.present share=0.2% self_wall=2.15ms
 icon.rasterize share=0.2% self_wall=1.76ms
 desktop.scan share=0.2% self_wall=1.65ms
 desktop.icon.resolve share=0.1% self_wall=0.60ms
 render.flush share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=0.0% wall=0.00ms
COUNTERS:
 desktop.rubber.scan value=8
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(78.0%) icon.queue.wait(20.4%) render.layout(11.1%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
