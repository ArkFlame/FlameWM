# Idle wakeup sources

## Evidence status

UNVERIFIED: no per-thread idle trace or fd-target attribution was captured for this
task. The available `scripts/measure-idle` probe reports aggregate epoll/poll
counts and RSS; it does not trace `read` or `timerfd_settime`, record each thread's
`/proc/<pid>/task/*/comm`, or resolve the fd target. Its output cannot establish
the requested top five sources. Do not treat source search as runtime evidence.

| Rank | Thread | fd target | Calls in steady idle |
| --- | --- | --- | --- |
| — | Not measured | Not measured | Not measured |

No production wakeup source was changed because there is no direct evidence that
any candidate wakes without a state change. No wakeup regression test was added.

## Reference precedent

`.vendor/creamui-main/docs/performance/frame-pacing-scroll-startup.md`, lines
73–79, reports replacing a fixed 16 ms redraw timer with monitor-refresh-aware
scheduling: on CPU X11, the fixed timer produced 62.2 fps on a 60 Hz display,
while paced backends already matched 60 Hz; the new scheduling avoided imposing
the fixed cap on higher-refresh displays. This supports making timer changes
only with backend/display pacing semantics and measurements considered. It does
not establish an idle wakeup source in FlameWM and is not justification for
changing one without runtime evidence.
