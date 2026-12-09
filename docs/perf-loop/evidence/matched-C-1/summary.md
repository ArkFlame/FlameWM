# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-C-1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-C-1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-C-1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-C-1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-C-1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 0.450s (elapsed_ms=450), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778045103 overlap_ms=251
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=13.4
 wmwayland.dispatch.wayland share=0.3
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=86.2
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(13.4%) wmwayland.dispatch.wayland(0.3%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1007 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=111 total_dctxt=1106
995115 timeout dticks=0 dctxt=0
995119 flamewm-wayland dticks=101 dctxt=831
995180 timeout dticks=0 dctxt=0
995184 flamewm-desktop dticks=10 dctxt=275
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=25.1% self_wall=250.51ms
 render.layout share=3.9% self_wall=39.06ms
 render.draw share=2.5% self_wall=24.84ms
 icon.result.wake_to_apply share=1.1% self_wall=10.54ms
 icon.first_raster share=0.5% self_wall=5.41ms
 render.region share=0.3% self_wall=2.57ms
 desktop.sync_document share=0.2% self_wall=2.00ms
 render.paint share=0.2% self_wall=1.80ms
 icon.rasterize share=0.1% self_wall=1.24ms
 render.present share=0.1% self_wall=0.65ms
 desktop.icon.resolve share=0.0% self_wall=0.30ms
 render.shape share=0.0% self_wall=0.26ms
 render.flush share=0.0% self_wall=0.08ms
 icon.queue.wait share=0.0% self_wall=0.04ms
 desktop.scan share=0.0% self_wall=0.03ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=66.1% wall=660.65ms
COUNTERS:
 desktop.rubber.scan value=13
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(25.1%) render.draw(11.4%) render.layout(3.9%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
