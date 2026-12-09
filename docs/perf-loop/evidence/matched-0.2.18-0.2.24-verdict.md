# Matched one-second marquee: 0.2.18 vs 0.2.24 — no defensible gain

Date: 2026-12-09. Protocol: `scripts/perf/matched-marquee --base .target/stage/flamewm-0.2.18/usr/bin --cand .target/stage/flamewm-0.2.24/usr/bin`, ABBA pairs, private Xvfb + nested winit + private XWayland, XTest marquee 1000 ms, no host display touched. Helper sha256 `79ce291b4c5a6933525bd22cbd96e3d244fd9d01c734b117559283734298c8ea`. Both arms reported `INTERVAL_SECS=1 TOP=16`; compositor `sha256` recorded per run in `environment.txt`.

## Why this protocol replaced the earlier verdict

`noprofile-normalized-verdict.md` divided per-PID counts by a bracket that varied
409-1809 ms (4.4×) and was uncorrelated with the fixed 1000 ms workload, flipping the
sign of the result; n=4/arm was too small. The harness also ended the bracket early
because `wait` was interrupted by SIGCHLD from its other children — fixed in
`scripts/perf/scoped-scenarios`. The primary metric is now the compositor's own 1 s
profiler tick (`wmwayland.dispatch.render share`), independent of that bracket.

## Raw paired deltas (candidate − baseline, percentage points of the 1 s tick)

| pair | render B | render C | Δ | wait B | wait C | Δ |
| --- | --- | --- | --- | --- | --- | --- |
| 01 | 8.55 | 7.40 | -1.15 | 91.15 | 92.40 | +1.25 |
| 02 | 8.25 | 9.00 | +0.75 | 91.45 | 90.70 | -0.75 |
| 03 | 11.35 | 14.85 | +3.50 | 88.25 | 84.65 | -3.60 |
| 04 | 9.95 | 8.45 | -1.50 | 89.70 | 91.25 | +1.55 |
| 05 | 8.85 | 8.45 | -0.40 | 90.85 | 91.25 | +0.40 |
| 06 | 9.25 | 9.40 | +0.15 | 90.45 | 90.30 | -0.15 |

Six complete pairs were usable; pair 7 failed the XTest validity gate twice and the
driver aborted before more runs. Evidence: `.agents/runtime/perf/matched-10pairs/`
(`pairs.tsv`, `summary.md`, per-run `environment.txt` / `summary.md` / `xtest.log`).

## Statistics

- Render Δ: mean **+0.225** pp, SD 1.804, SE 0.736; t(df=5) 95 % CI **[-1.67, +2.12]** — includes zero.
- Sign test: **3/6** pairs favour the candidate (a coin flip; two-sided p = 1.0).
- Range -1.15 to +3.50 pp; pair 03 dominates the positive mean.
- Wait share moves oppositely by construction (shares sum to 100 %).

## Conclusion

There is **no statistically defensible CPU/composition gain** from the 0.2.18→0.2.24
allocation and clone removals under this nested Xvfb/winit workload. This is a
negative result, not evidence of a regression: the CI spans zero and the sign test
is balanced. A sub-2 pp effect remains unresolved at six pairs; ten pairs were
planned but validity gates rejected further runs. No absolute-CPU, FPS or
hardware-DRM claim is made. The measured/runtime ledger dimension is therefore
honestly recorded as **attempted with a defensible protocol, no gain demonstrated**,
not as achieved.
