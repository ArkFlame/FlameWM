# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-C-2/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-C-2/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-C-2/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 1.809s (elapsed_ms=1809), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1007 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=121 total_dctxt=1073
1056588 timeout dticks=0 dctxt=0
1056589 flamewm-wayland dticks=110 dctxt=792
1056644 timeout dticks=0 dctxt=0
1056664 flamewm-desktop dticks=11 dctxt=281
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
