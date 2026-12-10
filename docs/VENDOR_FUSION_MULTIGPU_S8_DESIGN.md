# S8 design: allocator/renderer split for display-only outputs

Status: design only. Not implemented. Hardware proof owed. Owner of the code change: `drm/init.rs`
(not in the dmabuf / multi-GPU slice). Companion to `docs/VENDOR_FUSION_MULTIGPU_AUDIT.md` (S8) and
`docs/VENDOR_FUSION_MULTIGPU_HOOKS.md`.

## Problem

`choose_render_gpu` (`drm/device.rs`) returns `Offload` when the output card has no render node, but
`drm/init.rs` always builds `GlowRenderer` on the output card's GBM. A display-only card cannot render,
so the Glow context on it may fail, and `dmabuf::init` then finds no render node. The Offload case
therefore cannot start. Until S8 lands, record it as UNSUPPORTED at startup instead of building a Glow
context on a card that may not render.

## Reference

Anvil `.vendor/smithay-master/anvil/src/udev.rs:814-857`:

- `render_node` comes from `EGLDevice::try_get_render_node` on the render GPU.
- The renderer (`GlesRenderer`/`GlowRenderer`) is created on the render GBM.
- The `DrmCompositor` allocator stays on the output card's GBM (`GbmAllocator` on the output gbm).

## Proposed split

1. `drm/init.rs`: when the output card has no render node and `choose_render_gpu` returns `Offload
   { render, output }`, open the render GPU with `device::open_render_gpus` (already exists,
   `device.rs:165-201`) and create the `EGLDisplay`/`GlowRenderer` on that render GBM.
2. Keep the output card's GBM only as the `GbmAllocator` passed to `DrmCompositor::new`. No EGL
   context on the output card.
3. `dmabuf::init_with_render_node` gets `Some((render_dev, render_formats))` from the new renderer,
   so the main tranche is the render device (audit S3 install then applies).
4. Single-GPU path: unchanged. The split is taken only for display-only outputs.

## Why not in this slice

- It changes the renderer that every output frame uses, so it is a startup-path change in
  `drm/init.rs`, which this slice does not own.
- It needs hardware with a display-only card to prove, and none is available here.
- `DrmCompositor` format negotiation must use the render formats (S4) before the split is safe.

## Acceptance (for the owner of `drm/init.rs`)

- Startup log shows `renderer node=<render>` and `allocator node=<output>` on a display-only card.
- First frame reaches the panel; `offload_painted` and `scanout_*` counters are non-zero (audit S10).
- Single-GPU log lines are byte-identical to before.

## Hardware proof owed

Two-GPU machine with a display-only card, `FLAMEWM_RENDER_DEVICE=<second card>`, capture of the first
frame, and stderr lines for the chosen render and allocator nodes. Until then JAY-04 stays BLOCKED.
