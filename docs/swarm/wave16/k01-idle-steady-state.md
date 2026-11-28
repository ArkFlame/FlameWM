# k01-idle-steady-state
STATUS: OPEN

Extend scripts/measure-idle: add IDLE_WARMUP_S (default 6) and measure steady state only: use strace -f -ttt and count syscalls with timestamp >= start+warmup via awk; print idle_rss_kb for the real flamewm process (find by /proc/<pid>/exe basename, not the strace child), wakeups_per_s, statx_per_s for the steady window. Keep bash only.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
