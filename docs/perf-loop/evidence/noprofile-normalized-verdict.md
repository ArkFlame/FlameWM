# No-profile marquee: bracket-normalized absolute rates

Source: `noprofile-matched-metrics.tsv` (8 runs, 4 per arm). Each run's per-PID counts were
divided by its own `bracket_ms/1000`; XTest counts by its helper `elapsed_ms/1000`.
Raw rows: `noprofile-normalized.tsv`.

Median (Q1-Q3; IQR), n=4, Δ = C(0.2.14) − B(0.2.13):

| Rate | B | C | Δ |
| --- | --- | --- | --- |
| Compositor ticks/s | 171.7 (116.6-219.1; 102.6) | 138.0 (76.3-186.0; 109.6) | -33.7 |
| Compositor ctxt/s | 1558.1 (1046.1-1899.8; 853.7) | 1002.1 (551.3-1400.4; 849.1) | -556.1 |
| Desktop ticks/s | 12.8 (9.4-17.6; 8.2) | 13.9 (7.9-18.9; 11.0) | +1.1 |
| Desktop ctxt/s | 299.9 (199.3-367.0; 167.7) | 367.7 (194.5-506.7; 312.2) | +67.9 |
| Total ticks/s | 184.5 (126.5-236.3; 109.8) | 151.8 (84.2-204.8; 120.6) | -32.7 |
| Total ctxt/s | 1858.0 (1245.5-2266.8; 1021.4) | 1369.8 (745.8-1907.2; 1161.4) | -488.2 |
| Motions/s | 123.2 (123.0-123.3; 0.3) | 123.3 (123.1-123.4; 0.3) | +0.1 |
| Reversals/s | 9.9 (9.9-10.0; 0) | 9.9 (9.9-9.9; 0) | 0.0 |
| Sweeps/s | 5.0 (5.0-5.0; 0) | 5.0 (5.0-5.0; 0) | 0.0 |

Interpretation: after normalization the candidate is lower on compositor and total
tick/context-switch rates, desktop rates are slightly higher, and XTest work/s is flat.
The IQRs overlap heavily on every per-PID rate, so this is not a defensible improvement
claim. Nested Xvfb/winit frame pacing is not DRM hardware proof; Firefox was not measured.
