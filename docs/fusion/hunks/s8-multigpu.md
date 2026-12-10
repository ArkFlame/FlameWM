# Hunk: multi-GPU S8 (allocator ownership, per-output copy format, teardown)

Status: source written and self-reviewed twice. NOT compiled, NOT tested (no cargo by rule).
Hardware proof owed. REEMIT NEEDED: none (no TS touched).

## Applied in owned files

- `drm/allocator.rs` (new): pure rules. `AllocatorPlan` (allocator = output card, render = offload
  card), `display_only`, `OutputFormat` + `anchor_copy_format`, `Migration` + `migrate`. Tests inside.
- `drm/mod.rs`:
  - `mod allocator;`, `pub(crate) mod pacing;` (drm-pacing-mod hunk, module line only).
  - `anchor_copy_format(surfaces, card)`: pending imports use the allocated rung format of the first
    output on the allocator card, not `surfaces.first()` plane formats.
  - `output_copy_format(out)`: each frame copies in its own output's allocated format.
  - DPMS fixes: `asleep` mask per output; full-scene wakes skip dark outputs
    (`wake_awake_outputs`); the callback answer names awake outputs once any output sleeps
    (`needs_answer_list`); `draw_pass` skips dark outputs; snap ring re-checked after motion and
    `request_redraw` when its output set changed. Tests: `dpms_wake_tests`.
- `drm/resume.rs` `rebuild`: teardown of the pool and render nodes before outputs and device are
  replaced, signature reset so the next paint rebuilds and reinstalls feedback.
- `drm/init.rs`: `gpu_role allocator=.. render=.. display_only=.. renderer_split=owed` line in the
  Offload branch only (single-GPU lines unchanged).
- `render/multi_gpu.rs`: `copy_format_for_output(allocated, planes)` + tests.
- `dmabuf.rs`: `BufferKey.copy` so a cross-GPU texture is cached per copy format; `settle_cross_gpu`
  and `settle_pending_with_pool` take the copy format; test `cross_gpu_copy_format_separates_cached_textures`.

## Hunk for the outputs.rs owner (not applied: file not owned here)

In `drm/outputs.rs`, delete `offload_copy_format` (around lines 817-833). Its only callers were in
`drm/mod.rs` and both now use `anchor_copy_format` / `output_copy_format`. Until it is deleted it is a
dead-code warning, not an error.

`refresh_scanout_feedback` (outputs.rs ~778) still reads `d.surfaces.first()` for the scanout
feedback identity. That is the primary output's feedback, not the copy format, so it is left as is.

## Owed (source not written, or needs hardware)

1. Display-only renderer split: the startup `GlowRenderer` is still built on the output card. The
   design wants it on the render GBM (`render_nodes[..].gbm`), which needs EGL moved after the pool
   build in `init.rs` and a frame path that never renders into output-card buffers on the Glow context.
   Until then `renderer_split=owed` is logged.
2. Outputs on a second card: `OutputSurface` has no device; `scan_connectors` only walks the primary
   card. `OutputFormat.dev` is the seam for it.
3. Hardware proof: two-GPU machine with a display-only card, first frame capture, and the
   `gpu_role` and `multi_gpu teardown` stderr lines.

## Blocked on other owners (scene-damage Hunk A, dmabuf-export)

- scene-damage Hunk A needs `state/mod.rs` to re-export `scene_owed_to_output` (frame_pacing.rs:846)
  and the `SceneRect` / `SceneDamage` types (redraw.rs:98). Add to `state/mod.rs`:
  `pub(crate) use frame_pacing::scene_owed_to_output;` and `pub(crate) use redraw::{SceneDamage, SceneRect};`.
  Not applied: the state owner keeps that file.
- dmabuf-export: its `drm/mod.rs` half uses `state.dmabuf_export`, which `state/mod.rs` does not have yet.
  Not applied for the same reason.
- drm-rollback.md: not present when this hunk was written.

## Note for render/mod.rs owner (not ours)

render/mod.rs ~1697 redraws the full frame with age 0 on cursor-only paints (see scene-damage.md).
