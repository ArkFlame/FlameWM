# scoped-scenarios: scenario=glass-off

- Raw compositor log: `docs/perf-loop/evidence/final-glass-off/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/final-glass-off/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/final-glass-off/environment.txt`
- Profiler files: `docs/perf-loop/evidence/final-glass-off/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=9.7
 wmwayland.dispatch.wayland share=0.0
 wmwayland.dispatch.flush share=0.0
 wait share=90.2
```

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=73 total_dctxt=495
3890155 timeout dticks=0 dctxt=0
3890156 flamewm-wayland dticks=19 dctxt=88
3890347 timeout dticks=0 dctxt=0
3890349 flamewm-termina dticks=54 dctxt=407
```
No COUNTERS rows in this tick: zero CounterPoint increments were recorded.

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
- settings.toml requests a blur toggle; the shell must confirm the applied style.
