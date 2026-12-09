# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-B-1/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-B-1/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-B-1/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 0.602s (elapsed_ms=602), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1007 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=101 total_dctxt=1012
1051308 timeout dticks=0 dctxt=0
1051309 flamewm-wayland dticks=93 dctxt=850
1051362 timeout dticks=0 dctxt=0
1051364 flamewm-desktop dticks=8 dctxt=162
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
