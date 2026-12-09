# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-fix-B-2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-fix-B-2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-fix-B-2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-fix-B-2/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-fix-B-2/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 1.288s (elapsed_ms=1288), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796778381175 overlap_ms=890
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=57.3
 wmwayland.dispatch.wayland share=0.3
 wmwayland.dispatch.flush share=0.2
 wmwayland.timer share=0.0
 wait share=42.2
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(57.3%) wmwayland.dispatch.wayland(0.3%) wmwayland.dispatch.flush(0.2%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=116 reversals=9 sweeps=4 elapsed_ms=1006 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=89 total_dctxt=1144
1023920 timeout dticks=0 dctxt=0
1023924 flamewm-wayland dticks=78 dctxt=866
1024080 timeout dticks=0 dctxt=0
1024087 flamewm-desktop dticks=11 dctxt=278
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 10 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=13.2% self_wall=1317.02ms
 icon.queue.wait share=4.6% self_wall=455.95ms
 render.draw share=1.7% self_wall=174.47ms
 render.layout share=1.1% self_wall=113.67ms
 render.region share=0.8% self_wall=84.52ms
 render.present share=0.2% self_wall=17.42ms
 render.paint share=0.2% self_wall=16.49ms
 icon.first_raster share=0.1% self_wall=14.18ms
 wait share=77.8% wall=7780.49ms
COUNTERS:
 desktop.selection.visible value=42
 desktop.render.sync value=3
 desktop.selection.begin value=1
```
TOP3_DESKTOP: icon.resolve.semantic(13.2%) icon.queue.wait(4.6%) render.draw(1.7%)  (10 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
