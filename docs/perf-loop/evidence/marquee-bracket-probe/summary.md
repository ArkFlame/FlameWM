# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/marquee-bracket-probe/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/marquee-bracket-probe/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/marquee-bracket-probe/environment.txt`
- Profiler files: `docs/perf-loop/evidence/marquee-bracket-probe/profiles/`
- Tick epochs: `docs/perf-loop/evidence/marquee-bracket-probe/tick-epochs.txt`
- Shares are percent of one profiler second (self wall), not absolute CPU.
- Per-PID window: 0.694s (elapsed_ms=694), bracketed around the workload.
- X11 request counters: UNAVAILABLE (no CounterPoint instrumented in an owned X11 request path).
- Selected tick: NO_TICK

## Composition shares (tick overlapping the sampled window)
```
