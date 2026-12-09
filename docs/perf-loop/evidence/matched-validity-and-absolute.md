# Matched marquee experiment — corrected validity and absolute-only comparison

## Corrected gates (protocol fix, no source edits)

- XTest `elapsed_ms`: 1000±20 ms (unchanged).
- XTest `motions`: **122-126** (updated from 116-121; helper deterministically produces 124 on an unloaded host).
- XTest `reversals`: 10, `sweeps`: 5 (unchanged).
- `selection.begin=1` is **no longer a gate**: baseline 0.2.13 reports `INTERVAL_SECS=10 TOP=8`,
  candidate 0.2.14 reports `INTERVAL_SECS=1 TOP=16`, so its capture is arm-dependent.
- Composition shares and all profiler percentage rows are **excluded** from the comparison.

## Evidence selected

Valid set: the original alternating runs `matched-B-{1..4}` and `matched-C-{1..4}`
(all eight pass the corrected gates: motions 123-124, elapsed 1000-1007 ms, reversals 10, sweeps 5).
A later alternating set `matched-fix-*` was attempted while other agents ran cargo builds
(load average 15.74); motions fell to 116-124 and brackets stretched, so those runs are
excluded as invalid, not averaged in.

Commands for the retained set (all exit 0):

```
FLAMEWM_BIN_DIR=.target/stage/flamewm-0.2.13/usr/bin \
  XTEST_BIN=scripts/perf/.build/xinject_drag \
  scripts/perf/scoped-scenarios --scenario marquee --samples 5 --out docs/perf-loop/evidence/matched-B-<n>
FLAMEWM_BIN_DIR=.target/stage/flamewm-0.2.14/usr/bin \
  XTEST_BIN=scripts/perf/.build/xinject_drag \
  scripts/perf/scoped-scenarios --scenario marquee --samples 5 --out docs/perf-loop/evidence/matched-C-<n>
```

Helper sha256: `79ce291b4c5a6933525bd22cbd96e3d244fd9d01c734b117559283734298c8ea`.
Raw parsed rows: `docs/perf-loop/evidence/matched-metrics.tsv`.

## Absolute counters only — median (Q1-Q3; IQR), n=4 per arm, Δ = C − B

| Metric | B median (IQR) | C median (IQR) | Δ |
| --- | --- | --- | --- |
| XTest elapsed_ms | 1003.5 (2.5) | 1005.5 (3.0) | +2.0 ms |
| XTest motions | 124 (0.5) | 124 (0.5) | 0 |
| XTest reversals / sweeps | 10 / 5 (0 / 0) | 10 / 5 (0 / 0) | 0 / 0 |
| Total utime+stime ticks | 100.5 (6.5) | 109.0 (7.5) | +8.5 |
| Total context switches | 991 (10.5) | 1066.5 (48) | +75.5 |
| Compositor ticks | 93 (5.5) | 99 (7.0) | +6 |
| Compositor context switches | 833 (14.5) | 777.5 (45.5) | -55.5 |
| Desktop ticks | 7.5 (1.0) | 10.0 (0.5) | +2.5 |
| Desktop context switches | 158 (4.0) | 281 (18.5) | +123 |

Candidate also emitted `xwayland.x11.configure_window value=1` in 4/4 compositor logs;
baseline emitted none. Candidate desktop logs expose `desktop.rubber.scan/write/toggle`
and `selection.visible`; baseline's TOP=8 window truncated most of them.

## Verdict

No measured improvement. Absolute work delivered by XTest is identical; combined CPU ticks
and context switches are flat-to-higher in C (total +8.5 ticks, +75.5 ctxt), and desktop
work is clearly higher. The lower compositor context-switch median (-55.5) does not offset
the higher desktop and total counts. No percentage is used as evidence of a gain.

## Limitations

- Bracketed wall windows in the retained runs varied (372-1262 ms); absolute counts are
  raw, not rate-normalized, and this is a confound rather than a matched one-second gate.
- The later high-load set shows the helper's motion count is load-sensitive; the 122-126
  band applies to an unloaded host only.
- DRM hardware presentation, Firefox, and the live host desktop remain unmeasured.
