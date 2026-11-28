# k02-idle-wakeup-sources
STATUS: PARTIAL

Using scripts/measure-idle's strace log approach (strace -f -ttt -e trace=epoll_wait,epoll_pwait,ppoll,futex,timerfd_settime,read on the running release binary under Xvfb as in scripts/x11-resize-check), identify the top 5 periodic wakeup sources in steady idle by thread name (/proc/<pid>/task/*/comm) and fd target. Write docs/IDLE_WAKEUP_SOURCES.md with counts per source; fix at most 2 sources that wake with no state change (gate or lengthen), each with a test.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `docs/IDLE_WAKEUP_SOURCES.md:1` | No per-thread/fd-target counts were available from the aggregate idle probe; runtime attribution remains unverified. | Added an explicit evidence-status report; no fabricated top-five rows. UNBUILT. | Requested top-five counts are missing; no production behavior changed. |
| `docs/IDLE_WAKEUP_SOURCES.md:17` | CreamUI documents replacing a fixed redraw timer with refresh-aware scheduling (`.vendor/creamui-main/docs/performance/frame-pacing-scroll-startup.md:73-79`). | Recorded precedent and its limit. UNBUILT. | Reference is not direct FlameWM runtime evidence. |

PARTIAL: report and reference are documented, but steady-idle thread/fd attribution and the requested top five are unavailable; no source fix or test is justified without that evidence. `strace`, Xvfb, and `.target/release/flamewm` exist, but this task did not capture the required trace. Build/tests not run under the unit restrictions.
