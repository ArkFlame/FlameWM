# Ribbons raster sample, issue 566

The scoped sample renders 30 frames of a 1920×1080, six-ribbon scene after a
9-second simulated warm-up. Seed 42, fluid preset, release build, Linux x86_64,
AMD Ryzen 7 1700, rustc 1.103.0-nightly. Each invocation measures one second of
simulated animation. No compositor, X11 upload, or lock UI is included.

The baseline used the same fluid scene and profile with the original raster
arithmetic from `ef6d9b041`. The candidate used the packed expansion and
refined reciprocal path. Three samples were run per quality and revision.

| Quality | Baseline raster p50 / p95 (ms) | Candidate raster p50 / p95 (ms) |
| --- | --- | --- |
| Half | 26.47 / 29.06, 26.47 / 27.60, 26.80 / 28.65 | 16.43 / 19.82, 16.62 / 17.25, 16.20 / 17.56 |
| Quarter | 16.43 / 19.31, 16.42 / 17.28, 16.45 / 18.05 | 6.57 / 6.90, 6.54 / 7.18, 6.39 / 6.85 |

Raster accounted for 99.8–100% of the timed simulation and raster sample.
These results do not measure end-to-end frame delivery. The lock now also
avoids animating its hidden full-root coverage surface on every frame.

Reproduce the candidate sample with
`cargo test --release -p flamewm-ribbons --test raster_bench scoped_lock_sample -- --ignored --nocapture`.
Set `FLAMEWM_RIBBON_BENCH_QUARTER=1` for quarter resolution.
