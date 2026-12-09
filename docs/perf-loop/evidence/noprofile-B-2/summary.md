# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-B-2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-B-2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-B-2/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 0.409s (elapsed_ms=409), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=123 reversals=10 sweeps=5 elapsed_ms=1001 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=111 total_dctxt=1022
1054793 timeout dticks=0 dctxt=0
1054794 flamewm-wayland dticks=102 dctxt=857
1054849 timeout dticks=0 dctxt=0
1054851 flamewm-desktop dticks=9 dctxt=165
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
