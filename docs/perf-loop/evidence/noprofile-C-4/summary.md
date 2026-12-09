# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-C-4/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-C-4/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-C-4/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 0.554s (elapsed_ms=554), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=112 total_dctxt=1020
1064648 timeout dticks=0 dctxt=0
1064649 flamewm-wayland dticks=102 dctxt=742
1064703 timeout dticks=0 dctxt=0
1064705 flamewm-desktop dticks=10 dctxt=278
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
