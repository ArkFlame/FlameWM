# scoped-scenarios: scenario=x11-content

- Raw compositor log: `docs/perf-loop/evidence/2026-12-07-lane1-x11-content-r2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/2026-12-07-lane1-x11-content-r2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/2026-12-07-lane1-x11-content-r2/environment.txt`
- Profiler files: `docs/perf-loop/evidence/2026-12-07-lane1-x11-content-r2/profiles/`
- Shares are percent of one profiler second (self wall), not absolute CPU.

## Top composition shares (busiest eligible 1 s tick)
```
 wmwayland.dispatch.render share=13.3
 wmwayland.dispatch.wayland share=0.0
 wmwayland.dispatch.flush share=0.0
 wait share=86.6
```

Primitive labels are authoritative. Coarse category mapping:
`input` -> input; `render` -> raster+damage+copy (not separable inside that span);
`xwayland` -> app-content copy; `timer` -> wakeups; `wait` -> parked loop.
No layout/blur share is claimed unless a label named for it appears in the block.

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- The first profiler tick is anchored on the 10 s minimum interval and is excluded.
- No cargo build, no live desktop teardown, no host processes signalled.
