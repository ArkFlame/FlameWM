# Scoped perf input helper

`scripts/perf/xinject_drag.c` is the repository-owned XTest helper used by the
`marquee` scenario of `scripts/perf/scoped-scenarios`. It is a documented port of
the visual agent's private `.agents/runtime/perf-visual/xinject_drag.c` (read-only
reference; not a runtime dependency), with an added `marquee` mode.

`scripts/perf/build-input-helper` compiles it locally with `cc` against the
already-installed `libX11`, `libXtst` and `libm`:

```
scripts/perf/build-input-helper [--force]
# -> scripts/perf/.build/xinject_drag (local artifact, never installed system-wide)
```

Modes: `move`, `click`, `key`, `focus`, `drag`, `marquee`. The marquee mode is the
one-second baseline workload: one held left-button drag sweeping an expanding and
shrinking ellipse across the desktop icon-grid box, with rapid direction reversal
and high-rate motion. It prints absolute work counters to stderr:

```
XTEST marquee display=:2 box=160,150-1460,840 planned_ms=1000 motions=124 \
  reversals=10 sweeps=5 elapsed_ms=1000 step_ms=8 inject_start_ms=912345678 inject_end_ms=912346912
```

The trailing `inject_start_ms`/`inject_end_ms` are `CLOCK_MONOTONIC` milliseconds
bracketing the injected drag (initial motion through button release). They are
appended after the existing fields, so older parsers that read `motions=`,
`elapsed_ms=` etc. keep working. `scripts/perf/matched-latency` uses them to
check that the harness's sample bracket really covers the injection.

Safety: the harness passes only the display of its own private Xvfb/XWayland
instance; the helper never sees a host display and never installs itself. No
cargo build, sudo, network or new package is required. `XTEST_BIN` can override
the helper path with a prebuilt equivalent.
