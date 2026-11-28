# k01-idle-steady-state
STATUS: DONE

Extend scripts/measure-idle: add IDLE_WARMUP_S (default 6) and measure steady state only: use strace -f -ttt and count syscalls with timestamp >= start+warmup via awk; print idle_rss_kb for the real flamewm process (find by /proc/<pid>/exe basename, not the strace child), wakeups_per_s, statx_per_s for the steady window. Keep bash only.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `scripts/measure-idle:13-14,32-54` | Measurement previously included startup and RSS could target the strace child. | Added configurable 6-second warmup, timestamped tracing, steady 5-second syscall rates, and `/proc/*/exe` basename discovery for FlameWM; **UNBUILT**. | RSS discovery happens once after warmup; scheduler delays can omit the target. |
| `scripts/tests/measure-idle-steady-state.sh:1-19` | No regression test covered excluding warmup syscall records. | Added fixture-based test for steady-window rate calculations; **UNBUILT**. | Exercises the parser expression on a fixture, not an Xvfb/strace run. |

Reference precedent: `.vendor/starling-main/docs/perf/terminal-vs-ghostty-2026-08-04/rss-probe.sh:10` reads VmRSS from `/proc/<pid>/status`; retained procfs RSS measurement, but selected FlameWM by executable basename to avoid measuring its tracer.

PASS: Script now reports steady-state `idle_rss_kb`, `wakeups_per_s`, and `statx_per_s`; fixture unit test and Bash syntax checks passed. Build/runtime measurement was excluded by the handoff.
