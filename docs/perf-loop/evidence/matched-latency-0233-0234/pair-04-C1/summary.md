# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C1/environment.txt`
- Profiler files: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C1/profiles/`
- Tick epochs: `docs/perf-loop/evidence/matched-latency-0233-0234/pair-04-C1/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=11 epoch_ms=1796831972177 overlap_ms=986
- Effective profiler line in compositor log: INTERVAL_SECS=1 TOP=16
- Per-PID window: 1.214s (elapsed_ms=1214), bracketed around the workload.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.render share=25.2
 wmwayland.dispatch.wayland share=0.6
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=74.1
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(25.2%) wmwayland.dispatch.wayland(0.6%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=122 reversals=10 sweeps=5 elapsed_ms=1002 step_ms=8 inject_start_ms=1635170500 inject_end_ms=1635171702

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=140 total_dctxt=1149
1493848 timeout dticks=0 dctxt=0
1493852 flamewm-wayland dticks=118 dctxt=857
1493923 timeout dticks=0 dctxt=0
1493931 flamewm-desktop dticks=22 dctxt=292
```

Desktop client (owns the icon grid and marquee selection) profile:
- Shares below are from its 1 TOPs report window (startup may be included), NOT the compositor's 1 s tick.
- This binary reported INTERVAL_SECS!=1: the new opt-in short interval needs a rebuilt binary.
```
 icon.resolve.semantic share=61.0% self_wall=610.05ms
 icon.queue.wait share=18.8% self_wall=188.28ms
 render.layout share=7.2% self_wall=72.12ms
 render.draw share=4.6% self_wall=45.86ms
 icon.first_raster share=1.5% self_wall=14.56ms
 icon.result.wake_to_apply share=1.4% self_wall=13.93ms
 render.paint share=0.7% self_wall=7.18ms
 desktop.sync_document share=0.4% self_wall=3.61ms
 icon.rasterize share=0.2% self_wall=1.73ms
 render.region share=0.1% self_wall=1.37ms
 desktop.icon.resolve share=0.1% self_wall=0.54ms
 render.present share=0.0% self_wall=0.32ms
 render.shape share=0.0% self_wall=0.25ms
 render.flush share=0.0% self_wall=0.10ms
 desktop.scan share=0.0% self_wall=0.06ms
 render.clear share=0.0% self_wall=0.01ms
 wait share=4.0% wall=40.02ms
COUNTERS:
 desktop.rubber.scan value=9
 desktop.rubber.write value=6
 desktop.render.sync value=3
```
TOP3_DESKTOP: icon.resolve.semantic(61.0%) icon.queue.wait(18.8%) render.draw(16.1%)  (1 TOPs window; startup icon resolve may dominate)

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
