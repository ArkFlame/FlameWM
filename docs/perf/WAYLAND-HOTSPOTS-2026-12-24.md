# Wayland compositor scoped hot-spot ranking (2026-12-24)

Harness: `scripts/bench-wayland-hotspots`. Release `flamewm-wayland` (`CARGO_TARGET_DIR=/home/linsaftw/.cache/cargo-target-bc`, `cargo build --release -p flamewm-wm-wayland --bin flamewm-wayland -j3`, git base `kab/bugs65r`). Each scenario: one private Xvfb, the compositor on the winit backend, one workload client, and one busy one-second composition tick from `FLAMEWM_PROFILE_COMPOSE=1`. Raw logs: `/home/linsaftw/.cache/flamewm/bench-wayland-run1/` and `/home/linsaftw/.cache/flamewm/bench-wayland-run2/`.

## Measurement limits (read first)

- **Not GLES on renderD128.** The compositor logged `FLAMEWM_GL_RENDERER ... renderer="llvmpipe" class=software`. The winit path runs on Xvfb, so every number is CPU rasterization. Absolute values do not transfer to the GPU; only the composition is informative.
- **Input mostly did not reach the compositor.** `motion_events_s` was 0 in the pointer, drag and menu ticks (1 at most in typing). Those rows are marked `INPUT-NOT-DELIVERED` and do not measure input cost. Root cause is not diagnosed yet (suspects: winit window position vs. the host coordinates computed by the script, or focus).
- **Native-Wayland scenarios are UNMEASURED.** Every client shipped in the repo is X11 (`compose-scenario`), and there is no native Wayland test client yet.
- **perf is unusable without sudo** (`/proc/sys/kernel/perf_event_paranoid=4`). Attribution comes from the in-process profiler spans and `render/stage_timers.rs`, not from symbol-level sampling. The release profile strips symbols, so file:line comes from the source's label and stage sites.
- Typing never painted: `xwayland-typing` had 4 frames and 0.0 ms active in its sampled second. Not valid.

## Ranked hot spots (valid rows only: xwayland-scroll, xwayland-video60, plus frame cost in the input rows)

Frame-stage shares (`FLAMEWM-WAYLAND-FRAMES`, percent of frame stages, 62 frames per second):

| rank | stage | share (scroll / video60 / drag) | code site | suggested fix |
|---|---|---|---|---|
| 1 | `submit` (buffer swap/present on llvmpipe) | 77% / 77% / 73% | `crates/flamewm-wm-wayland/src/render/mod.rs:2320` (`lap.mark(Submit)`) | On real GPU this is the swap plus fence wait; measure on renderD128 before tuning. Check frame-callback pacing so swaps do not block the loop. |
| 2 | `draw` | 16% / 19% / 18% | `render/mod.rs:2311` (`lap.mark(Draw)`) | Batch draw calls and skip unchanged damage rectangles. |
| 3 | `elements` | 5% / 2% / 7% | `render/mod.rs:2135` (`lap.mark(Elements)`), detail at `:1704-1830` | Reuse element lists for unchanged windows; the detail split is mostly `surface`. |
| — | `readbacks`, `callbacks`, `desktop_backdrop`, `dock_backdrops` | 0% in all valid rows | `render/mod.rs:2152`, `:1988-1989` | Not hot in these flows. |

Per-frame cost against budgets (valid rows):

| scenario | frames | per-frame ms | 6.9 ms | 16.6 ms |
|---|---|---|---|---|
| xwayland-scroll | 62 | 6.19 | ok | ok |
| xwayland-video60 (glxgears proxy) | 62 | 7.31 | over | ok |
| xwayland-drag (input not delivered) | 62 | 4.08 | ok | ok |

Per-event cost in the scroll row is 20.7 ms per wheel event (20 events). This is not trustworthy, because the wheel events were not verified to reach the compositor. Re-measure after the input fix.

Top compositor-thread subsystem in every tick: `wmwayland.dispatch.render` at 26–50% of the sampled second. The remaining dispatch spans (`wayland`, `flush`, `timer`) are under 1%.

## Next units

1. Fix input delivery: log the winit window geometry and the injected coordinates, then confirm `motion_events_s > 0` before counting a row.
2. Add a native Wayland client (for example a small `wayland-client` shm test client in the workspace) so the native-scroll and native-video rows can be measured.
3. Measure on a real GLES device (renderD128, not llvmpipe) before optimizing `submit`.
4. Confirm `video60` per-frame cost (7.31 ms) against the 6.9 ms budget with repeated runs.
