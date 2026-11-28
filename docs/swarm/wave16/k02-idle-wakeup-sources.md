# k02-idle-wakeup-sources
STATUS: OPEN

Using scripts/measure-idle's strace log approach (strace -f -ttt -e trace=epoll_wait,epoll_pwait,ppoll,futex,timerfd_settime,read on the running release binary under Xvfb as in scripts/x11-resize-check), identify the top 5 periodic wakeup sources in steady idle by thread name (/proc/<pid>/task/*/comm) and fd target. Write docs/IDLE_WAKEUP_SOURCES.md with counts per source; fix at most 2 sources that wake with no state change (gate or lengthen), each with a test.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
