# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-probe/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-probe/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-probe/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-probe/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=20.1
 wmwayland.dispatch.wayland share=0.4
 wmwayland.dispatch.flush share=0.1
 wmwayland.timer share=0.0
 wait share=79.5
```
TOP3_AVOIDABLE: wmwayland.dispatch.render(20.1%) wmwayland.dispatch.wayland(0.4%) wmwayland.dispatch.flush(0.1%)  (wait is the parked loop, not avoidable work)
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=120 reversals=10 sweeps=5 elapsed_ms=1000 step_ms=8

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=5 total_dctxt=72
174426 timeout dticks=0 dctxt=0
174427 flamewm-wayland dticks=5 dctxt=38
174614 timeout dticks=0 dctxt=0
174616 flamewm-desktop dticks=0 dctxt=34
```
No COUNTERS rows in this tick: zero CounterPoint increments were recorded.

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
