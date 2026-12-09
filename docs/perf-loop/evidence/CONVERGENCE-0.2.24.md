# Two-empty-scan convergence record — v0.2.24

Date: 2026-12-09. Tree: `main` commit `d165a7b8` (`v0.2.24`), workspace version `0.2.24`.

## Required pair of independent full-codebase rescans

Two read-only rescans were run in parallel on the released v0.2.24 tree with disjoint lenses.

- **Scan A (hot-path lens):** swept all first-party `crates/**/*.rs` and `scripts/` for
  per-frame / per-commit / per-event / per-tick allocation, clone, lock, syscall, round
  trip, copy, unbounded cache, duplicated mechanism and dead helper.
  **Verdict: no remaining actionable low-risk work.** Every surviving hit was a cheap
  `Arc` refcount clone with no heap allocation, an event-driven / rare path, a previously
  rejected high-risk refactor (dock-backdrop scene Vec), or `#[cfg(test)]` code. Coverage
  included wm-wayland render/scene/state/drm/handlers, render-x11 live_backdrop/paint_region,
  render-core glyphs/paint, wm-x11 paint/event_loop, shell projection/tick, explorer
  projection, task-manager sampler, finder paint, assistant render, and reactor/control
  encode-decode paths.

- **Scan B (integration / correctness lens):** checked every campaign-introduced
  helper/cache/port for a live production caller and valid invalidation, reconciled the
  perf-loop matrices against current source, and reviewed protocol/ordering/lifetime in
  wm-wayland DRM/sync/render/state and render-x11.
  **Verdict: no code defect, no stale/invalid cache state, no write-only field, no dead
  production helper.** All introduced helpers have callers; caches key on content,
  revision or stamps and are reclaimed at the same exit. Only three stale *documentation*
  citations were found; all three were corrected in this commit:
  `handlers.rs:376-394` -> `408` (FEATURE-MATRIX.md, CPU-CAMPAIGN-REGISTRY.md),
  `render/mod.rs:846` -> `1375` (drm/mod.rs comment), and the split of
  `multi_gpu::refresh` (`drm/mod.rs:791`) from `offload_elements` (`drm/mod.rs:1355`)
  in FEATURE-MATRIX.md.

Two consecutive empty actionable-code scans establish convergence. No further code
change is warranted; citation drift is corrected without a version bump or new binary.

## Campaign outcome (v0.2.18 -> v0.2.24)

Every slice was built and gate-verified before release: default and DRM+multi-GPU
`cargo check --workspace --all-targets`, full `cargo test --workspace --no-fail-fast`
(182 suites / 7473 tests at v0.2.24), and the non-Cargo gates (session 56/56, matrix
150/150, recovery 14/14, X11 watchdog 12/12, package deps 12/12, RWR promotion OK).
Each `.deb` was checksum-verified, APT-simulated and copied to Kingston; each tag and
GitHub release was published with Latest set.

Work eliminated across the campaign: per-frame `Vec<SceneItem>` in the main and multi-GPU
paint paths, per-frame occluder / popup-tile / subsurface-children / callback / text-coverage
allocations, write-only DRM sync bookkeeping, wasted empty-batch scene walks, wall-clock
frame stamps, per-commit output-name allocations and catalog deep clones, and several
correctness regressions in output-index resolution.

## Evidence-based rejections (unchanged)

- Vulkan backend: pinned Smithay renderer is concretely GLES/EGL with no Vulkan renderer
  trait; `ash` absent; workspace denies `unsafe`.
- Sway tearing test-then-fallback: no Smithay 0.7 tearing flag/test API.
- Workspace-wide `SettingsSnapshot` Arc: no benefit at the encode boundary, 146-file blast radius.
- Dock-backdrop scene Vec, borrowed-SceneItem visitors, damage-rect clone elimination,
  premultiplied pooled buffer, lock idle-wakeup removal: medium/high risk with no measured
  benefit, or deliberate security/cadence safety nets.
- `SharedBuffers` typed facade: intentional test oracle proving the free text path is
  pixel-identical, retained by design.

## Honest unverified gaps

- Hardware VRR / scanout / multi-GPU presentation and live Firefox / Steam / logout are
  unverified (no suitable hardware/session available).
- The matched 1-second XTest marquee in nested Xvfb shows overlapping IQRs: no
  statistically defensible CPU gain is claimed.
- Benchmark / runtime figures in this record are not runtime measurements; the gates
  above are compile and unit/integration-test evidence only.
