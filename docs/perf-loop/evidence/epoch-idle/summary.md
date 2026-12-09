# scoped-scenarios: scenario=idle

- Raw compositor log: `docs/perf-loop/evidence/epoch-idle/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/epoch-idle/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/epoch-idle/environment.txt`
- Profiler files: `docs/perf-loop/evidence/epoch-idle/profiles/`
- Tick epochs: `docs/perf-loop/evidence/epoch-idle/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 3.382s (elapsed_ms=3382), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: tick=12 epoch_ms=1796770560885 overlap_ms=1000
- Effective profiler line in compositor log: INTERVAL_SECS=10 TOP=8
- Current binary does not honor the 1 s / TOP=16 opt-in; a rebuilt profiler is required.

## Composition shares (tick overlapping the sampled window)
```
 wmwayland.dispatch.flush share=0.0
 wait share=100.0
```
TOP3_AVOIDABLE: wmwayland.dispatch.flush(0.0%)  (wait is the parked loop, not avoidable work)

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=2 total_dctxt=8
408317 timeout dticks=0 dctxt=0
408332 flamewm-wayland dticks=2 dctxt=8
```
No compositor COUNTERS rows in this tick: zero compositor CounterPoint increments.

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick uses the interval floor and is excluded; the reported tick overlaps the sampled window.
- No cargo build, no live desktop teardown, no host processes signalled.
