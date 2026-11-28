# j01-idle-probe-script
STATUS: PARTIAL

Write scripts/measure-idle (bash, no python, no sleep polling; use timeout + /proc/<pid>/status VmRSS and /proc/<pid>/sched or strace -c -f -e trace=futex,epoll_wait,ppoll for 5 s) that starts flamewm under Xvfb like scripts/x11-resize-check and prints one JSON line: idle_rss_kb, wakeups_per_s, statx_count. Reuse helpers from scripts/x11-resize-cpu.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result
STARTED

| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `scripts/measure-idle:1-49` | Existing `scripts/x11-resize-check` and `scripts/x11-resize-cpu` provide the Xvfb launch and procfs/strace conventions. | Added executable five-second strace idle probe; **UNBUILT**. | Procfs child discovery is a single timed-read attempt and can fail under scheduling pressure; RSS is sampled just before trace shutdown. |
| `.vendor/vela-main/tools/vela-screen-record.c:651` | Concrete precedent: Vela blocks in `ppoll` waiting for events rather than busy polling. | Probe counts `ppoll`, `epoll_wait`, and `futex` calls as wakeups; no vendor source changed. | The selected precedent is event-loop blocking behavior, not a complete KDE/xfce/Smithay probe pattern. |
| `scripts/measure-idle` | No isolated unit test was added. | `bash -n scripts/measure-idle` passed; this is syntax validation, not a unit test. | Runtime behavior and metric parsing remain unverified; requested unit-test coverage is missing. |

PARTIAL: Added the probe and cited the available event-wait precedent, but did not add its required unit test or run it under Xvfb. The script remains UNBUILT and runtime metrics are unverified.
