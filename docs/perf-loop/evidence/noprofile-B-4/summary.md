# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-B-4/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-B-4/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-B-4/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 0.487s (elapsed_ms=487), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=98 total_dctxt=991
1061268 timeout dticks=0 dctxt=0
1061270 flamewm-wayland dticks=92 dctxt=830
1061341 timeout dticks=0 dctxt=0
1061343 flamewm-desktop dticks=6 dctxt=161
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
