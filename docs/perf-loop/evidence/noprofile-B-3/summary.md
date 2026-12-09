# scoped-scenarios: scenario=marquee

- Raw compositor log: `docs/perf-loop/evidence/noprofile-B-3/compositor.log`
- Per-PID deltas: `docs/perf-loop/evidence/noprofile-B-3/pid-cpu.txt`
- Environment: `docs/perf-loop/evidence/noprofile-B-3/environment.txt`
- Profiling disabled (--no-profile): no FLAMEWM_PROFILE_* env, no shares or counters claimed.
- Per-PID window: 1.220s (elapsed_ms=1220), bracketed around the workload.

## Absolute counters only (--no-profile)
No composition shares, CounterPoint values or tick attribution were collected.
ABSOLUTE_WORK: XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 reversals=10 sweeps=5 elapsed_ms=1006 step_ms=8

Per-PID deltas (utime+stime ticks and context switches):
```
total_dticks=104 total_dctxt=988
1057748 timeout dticks=0 dctxt=0
1057749 flamewm-wayland dticks=96 dctxt=830
1057802 timeout dticks=0 dctxt=0
1057804 flamewm-desktop dticks=8 dctxt=158
```

## Caveats
- Private Xvfb + nested winit: frame pacing differs from the live DRM session.
- --no-profile keeps both arms on their default profiler cadence; no percentage comparison is made.
- No cargo build, no live desktop teardown, no host processes signalled.
- XTest helper is locally built with cc (libX11/libXtst/libm); never installed or used on a host display.
