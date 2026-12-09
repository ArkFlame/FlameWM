# No-profile matched marquee: B 0.2.13 vs C 0.2.14

## Harness change

`scripts/perf/scoped-scenarios --no-profile` passes no `FLAMEWM_PROFILE_*` variable to
either the compositor or the desktop client. It starts no tick-epoch watcher, parses no
composition or CounterPoint section, and its summary explicitly claims no shares or
counters. `bash -n scripts/perf/scoped-scenarios` exit 0; a probe run produced an empty
`profiles/` directory and `profiler=disabled` in `environment.txt`.

## Commands (all exit 0, alternating B,C, four samples per arm)

```
B=/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/.target/stage/flamewm-0.2.13/usr/bin
C=/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/.target/stage/flamewm-0.2.14/usr/bin
H=/run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/scripts/perf/.build/xinject_drag
FLAMEWM_BIN_DIR=$B XTEST_BIN=$H scripts/perf/scoped-scenarios --scenario marquee --samples 4 --no-profile --out docs/perf-loop/evidence/noprofile-B-<n>
FLAMEWM_BIN_DIR=$C XTEST_BIN=$H scripts/perf/scoped-scenarios --scenario marquee --samples 4 --no-profile --out docs/perf-loop/evidence/noprofile-C-<n>
```

Helper sha256: `79ce291b4c5a6933525bd22cbd96e3d244fd9d01c734b117559283734298c8ea`.
Gates: elapsed 1000±20 ms, motions 122-126, reversals 10, sweeps 5 — **8/8 runs pass**.
`selection.begin` and all profiler shares/counters are excluded by construction.
Raw rows: `docs/perf-loop/evidence/noprofile-matched-metrics.tsv`.

## Absolute counters only — median (Q1-Q3; IQR), n=4 per arm, Δ = C − B

| Metric | B | C | Δ |
| --- | --- | --- | --- |
| XTest elapsed_ms | 1005.5 (1003.0-1006.5;3.5) | 1006.0 (1005.0-1007.5;2.5) | +0.5 ms |
| XTest motions | 124 (123.5-124;0.5) | 124 (124-124;0) | 0 |
| XTest reversals / sweeps | 10 / 5 | 10 / 5 | 0 / 0 |
| Compositor utime+stime ticks | 94.5 (92.5-99;6.5) | 107.5 (103.5-112;8.5) | +13.0 |
| Compositor context switches | 840 (830-853.5;23.5) | 804.5 (767-821;54) | -35.5 |
| Desktop utime+stime ticks | 8.0 (7-8.5;1.5) | 11.0 (10.5-11.5;1) | +3.0 |
| Desktop context switches | 161.5 (159.5-163.5;4) | 283.5 (279.5-288;8.5) | +122.0 |
| Total utime+stime ticks | 102.5 (99.5-107.5;8) | 118.5 (114-123.5;9.5) | +16.0 |
| Total context switches | 1001.5 (989.5-1017;27.5) | 1088 (1046.5-1109;62.5) | +86.5 |

## Verdict

No measured improvement. XTest delivers identical absolute work. Raw CPU ticks and total
context switches are higher in C; the compositor context-switch median is lower (-35.5)
but desktop context switches are much higher (+122) and total context switches higher
(+86.5). No percentage is used as evidence of a gain.

## Remaining confound

The bracketed wall window was not equal: median 544.5 ms for B vs 900 ms for C
(Δ +355.5 ms). Raw counts therefore still favour C having had more wall time; no causal
improvement is proven in either direction. DRM hardware presentation, Firefox and the
live host desktop remain unmeasured.
