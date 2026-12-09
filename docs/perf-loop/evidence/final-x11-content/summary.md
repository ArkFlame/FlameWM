# scoped-scenarios: scenario=x11-content

- Raw compositor log: `docs/perf-loop/evidence/final-x11-content/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/final-x11-content/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/final-x11-content/environment.txt`
- Profiler files: `docs/perf-loop/evidence/final-x11-content/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=6.0
 wmwayland.dispatch.wayland share=0.0
 wmwayland.dispatch.flush share=0.0
 wait share=94.0
```

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=75 total_dctxt=415
3881590 timeout dticks=0 dctxt=0
3881596 flamewm-wayland dticks=17 dctxt=71
3881668 timeout dticks=0 dctxt=0
3881670 flamewm-termina dticks=58 dctxt=344
```
No COUNTERS rows in this tick: zero CounterPoint increments were recorded.

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
