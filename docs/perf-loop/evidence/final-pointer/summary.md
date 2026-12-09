# scoped-scenarios: scenario=pointer

- Raw compositor log: `docs/perf-loop/evidence/final-pointer/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/final-pointer/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/final-pointer/environment.txt`
- Profiler files: `docs/perf-loop/evidence/final-pointer/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.flush share=0.0
 wait share=100.0
```

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

Per-PID deltas (separate metric: utime+stime ticks and context switches):
```
total_dticks=4 total_dctxt=204
3886930 timeout dticks=0 dctxt=0
3886932 flamewm-wayland dticks=4 dctxt=204
```
No COUNTERS rows in this tick: zero CounterPoint increments were recorded.

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
- FLAMEWM_WAYLAND_SCRIPT_MOVE calls state.on_motion directly, bypassing the backend input span and pointer_stats; a 0% input share is by construction.
