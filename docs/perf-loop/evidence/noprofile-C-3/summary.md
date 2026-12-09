# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-C-3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-C-3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-C-3/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 0.559s (elapsed_ms=559), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1005 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=116 total_dctxt=1103
1059736 timeout dticks=0 dctxt=0
1059738 flamewm-wayland dticks=105 dctxt=817
1059788 timeout dticks=0 dctxt=0
1059790 flamewm-desktop dticks=11 dctxt=286
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
