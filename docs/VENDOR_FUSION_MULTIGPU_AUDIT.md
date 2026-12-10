# Vendor FUSION multi-GPU audit (F07 / F08 / F09)

Scope: read-only audit of render/present ownership in `crates/flamewm-wm-wayland`. No source edits.
Reference sources: `.vendor/smithay-master/anvil/src/udev.rs`, `.vendor/cosmic-epoch/cosmic-comp/src/backend/kms/{mod.rs,surface/mod.rs}`, `.vendor/jay` (metal monitor), `.vendor/kwin-master`.

## Ledger premise

- No `F07`/`F08`/`F09` identifiers exist in `docs/`. The nearest rows are `JAY-04` (multi-GPU offload) in `docs/ENGINEERING_LEDGER.md:75`.
- That row reads `compile + unit; fields wired` and `BLOCKED — no multi-GPU presentation run`. It is not WIRED in the ledger's own terms. Runtime proof is absent.
- The feature is off by default: `crates/flamewm-wm-wayland/Cargo.toml:78` (`multi-gpu = ["drm", "smithay/renderer_multi"]`) and there is no `default =` feature list.

## Mechanism classification

| # | Mechanism | State | Evidence |
|---|-----------|-------|----------|
| 1 | Render-device choice (`choose_render_gpu`) | WIRED, unit-only | `drm/device.rs:235-263`; called at `drm/init.rs:116-117` and `render/multi_gpu.rs:365-367`. Override `FLAMEWM_RENDER_DEVICE` at `device.rs:123-126`. |
| 2 | Output ownership (which card drives connectors) | WIRED, single card only | `drm/init.rs:65` `open_scanout_gpu`; udev handler ignores non-primary add/remove (`drm/init.rs:360-362`). Outputs on a second card are not driven: ABSENT. |
| 3 | Offload pool build (secondary render cards via logind) | WIRED, unit-only | `render/multi_gpu.rs:292-339`, `device.rs:165-201`; startup at `drm/init.rs:127-149`. |
| 4 | Offload frame render (client surfaces on render GPU, copy to output) | PARTIAL, effectively dormant | `drm/mod.rs:1720-1741` calls `offload_elements`. It returns empty whenever `offload_scene_safe` is false (`render/mod.rs:46-53`). `decorations.parts` is per-window titlebar chrome (`render/titlebar.rs:8`), so any titlebar disables offload. |
| 5 | Offload chrome/cursor/lock/dock | ABSENT | Glow-only elements force the whole frame back to Glow (`render/multi_gpu.rs:432-442`). |
| 6 | Copy format for MultiRenderer | PARTIAL | Hardcoded `Fourcc::Argb8888` at `drm/mod.rs:1723`, not the output allocator's format. |
| 7 | Explicit cross-GPU client import | ABSENT | `GpuPool::import_dmabuf` (`render/multi_gpu.rs:161-169`) has no caller. `dmabuf::settle_import` imports only with `GlowRenderer` (`dmabuf.rs:733`). Cross-GPU is only counted (`dmabuf.rs:726-731`). |
| 8 | Early import on commit | ABSENT | `GpuPool::early_import` (`render/multi_gpu.rs:146-154`) has no caller. Anvil calls it at `udev.rs:206-207`. |
| 9 | Surface element import on render node | PARTIAL, implicit | `OffloadElem` uses Smithay `render_elements_from_surface_tree` (`render/multi_gpu.rs:412-430`); the MultiRenderer's internal import does the work. Not proven on hardware. |
| 10 | Dmabuf default feedback main device | PARTIAL | `dmabuf::init` and `refresh_feedback` use the EGL render node of `GlowRenderer` (`dmabuf.rs:620-626`, `647`, `685`). That is always the output card, because `GlowRenderer` is always created on the scanout GBM (`drm/init.rs:82-158`). |
| 11 | Per-device feedback tranches (render-device Sampling tranche) | ABSENT | `scanout_feedback` has one Scanout tranche and no render-device tranche (`dmabuf.rs:271-284`). Anvil builds `render_node` Sampling `3..=6` (`udev.rs:735-746`). cosmic-comp adds a target-node tranche (`cosmic-comp/.../surface/mod.rs:1554-1562`) and per-device default tranches (`kms/mod.rs:619-636`). |
| 12 | Per-output scanout tranche formats | PARTIAL, unsafe | `outputs.rs:563-568` filters renderer formats by rung only. It does not intersect with KMS plane formats. Anvil intersects plane formats with render formats (`udev.rs:716-733`), which keeps a composited fallback. |
| 13 | Device add/remove/change (secondary render card) | WIRED, unit-only | `drm/init.rs:341-358` with `device::pool_event_affects` (`device.rs:146-159`) calls `invalidate()` and clears `render_nodes`. Rebuild is in `refresh` on the next paint (`drm/mod.rs:1037-1046`, `render/multi_gpu.rs:346-385`). |
| 14 | VT pause / logind revoke | WIRED | `drm/mod.rs:963-968` invalidates and returns render cards before a session loss. |
| 15 | Resume | WIRED, unproven | `drm/resume.rs:109` calls `dmabuf::refresh_feedback`. The pool is rebuilt on the next active paint, because `invalidate` resets `attempted` (`render/multi_gpu.rs:230-236`). |
| 16 | Device loss / GPU reset inside offload | PARTIAL | Any renderer error sets `offload_failed`, which invalidates and falls back for that frame (`drm/mod.rs:1735-1746`). No backoff: the next paint rebuilds and can fail again each frame. No reset (device lost) detection. |
| 17 | Render-device revalidation (`revalidate_selection`) | DEAD in production | `device.rs:277-300` is reached only from tests (`device.rs:695-700`). Invalidate-then-rechoose covers the need. |
| 18 | Direct scanout / plane assignment, single-GPU | WIRED, hardware-unproven | `drm/mod.rs:1540-1632`: `scanout_candidate`, `PrimaryPlaneElement`, `note_scanout_candidate` (`mod.rs:1618-1628`). |
| 19 | Direct scanout / plane assignment, offload frames | PARTIAL, unproven | Same `render_frame` call (`mod.rs:1594`), but eligibility is decided by Flame state, not by whether the client buffer is allocatable on the output GPU. Offload frames will mostly composite (`Swapchain`). Nothing measures it. |
| 20 | Display-only output card with dedicated render GPU | CONTRADICTORY | `choose_render_gpu` returns Offload when the output card has no render node (`device.rs:253-262`). But startup always builds `GlowRenderer` on the output GBM (`drm/init.rs:95-158`), and `dmabuf::init` then fails without a render node (`dmabuf.rs:620-626`). The design needs the Anvil split (allocator on output GBM, renderer on render GBM, `udev.rs:829-857`). Not implemented. |

Summary: render-device selection, pool build, and hotplug/pause invalidation are real code, and they are unit-tested. Actual cross-GPU presentation is not proven. Client feedback never advertises the render device, client import is single-GPU, and the offload path turns off whenever a titlebar is visible. Treat multi-GPU as NOT WIRED for the user-visible result, and keep JAY-04 BLOCKED.

## Answers to the audit questions

- **Which GPU renders?** The output card renders all frames by default (`GlowRenderer` on `primary_dev`, `drm/init.rs:95-158`). Offload to a secondary render card happens only when `choose_render_gpu` returns Offload and `offload_scene_safe` holds, which is almost never.
- **Which GPU owns each output?** Only the card chosen by `open_scanout_gpu` (`drm/init.rs:65`). Secondary-card connectors are never driven.
- **Feedback tranches per device?** One Scanout tranche on the output card plus a default main tranche on the output card's EGL node (`dmabuf.rs:262-284`, `620-626`). No render-device tranche.
- **Cross-device import/copy?** Smithay's MultiRenderer handles surface elements internally (`render/multi_gpu.rs:412-430`). The explicit import (`:161`) and early import (`:146`) are dead. Client `settle_import` is Glow-only (`dmabuf.rs:702-751`).
- **Device loss, hotplug, resume?** Udev add/remove/change and VT pause invalidate the pool (`drm/init.rs:341-358`, `drm/mod.rs:963-968`). Resume refreshes feedback (`drm/resume.rs:109`). No GPU-reset handling, and no backoff on repeated offload failure (`drm/mod.rs:1742-1746`).
- **Plane assignment reaching KMS?** Single-GPU direct scanout reaches `render_frame` and `queue_frame` (`drm/mod.rs:1540-1680`). Offload frames reach the same compositor, but no test shows a plane is assigned.

## Concrete missing slices (ordered by dependency)

**S1. Make offload live on real frames (`render/multi_gpu.rs`, `drm/mod.rs`).**
Replace the decoration gate. `offload_scene_safe` (`render/mod.rs:46-53`) must stop rejecting frames with titlebar or dock chrome. Feed chrome as `MemoryRenderBufferRenderElement` built from the existing `ChromeBuffer` bytes. `OffloadElem` already bounds `ImportMem` (`render/multi_gpu.rs:403-405`).
Interface: `offload_elements` gains `chrome: &[smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement<R>]`, and the `SceneItem` walk pushes chrome elements in z-order. Acceptance: a frame with titlebars takes the `offload_painted = true` branch (`drm/mod.rs:1730-1733`). Evidence: a stderr line counting offload vs Glow frames.

**S2. Explicit cross-GPU import on the offload path (`dmabuf.rs`, `render/multi_gpu.rs`).**
Interface change: `settle_pending(state, renderer, gpu: &mut GpuRuntime)`. When `dmabuf.node().dev_id() != main_device`, call `GpuPool::import_dmabuf` (`render/multi_gpu.rs:161`) and cache the `MultiTexture`. `ImportCache<GlesTexture>` (`dmabuf.rs:143-214`) cannot hold it. Add `ImportCache<MultiTexture>` keyed by the same `BufferKey`, and keep `settle_import` for the Glow path.

**S3. Render-device feedback tranche (`dmabuf.rs`).**
Add:
```rust
pub fn offload_feedback(
    render_dev: DevT,
    render_formats: Vec<Format>,
    output_dev: DevT,
    plane_formats: Vec<Format>,
) -> Result<DmabufFeedback, std::io::Error>
```
Shape: Anvil `udev.rs:735-770`. Main tranche = `render_dev` (Sampling, formats ∩ render); Scanout tranche = `output_dev` with `plane_formats ∩ render_formats`. Install it from `refresh_scanout_feedback` (`drm/outputs.rs:547-573`) only after S2 lands, since clients will then allocate on the render node.

**S4. Intersect scanout formats with plane formats (`drm/outputs.rs:563-568`).**
Replace the rung filter with `plane_formats ∩ renderer formats`, taking plane formats from `out.compositor`'s plane info. This is the Anvil guarantee (`udev.rs:716-733`).

**S5. Copy format from the output allocator (`drm/mod.rs:1723`).**
Replace `Fourcc::Argb8888` with the format the output swapchain allocates (the first `Fourcc` in the output compositor's render formats). Without it a non-XRGB output will mismatch silently.

**S6. Wire early import (`handlers.rs` commit path).**
On `wl_surface` commit, call `gpu.early_import(render_node, surface)` (`render/multi_gpu.rs:146-154`), as `udev.rs:206-207` does. Delete `render_node_for` and `GpuPool::nodes` if no caller appears, or wire them to `init.rs` (`render_node_for` is the natural replacement for the local selection at `drm/init.rs:116-117`).

**S7. Backoff for offload failures (`render/multi_gpu.rs:346-385`, `drm/mod.rs:1742-1746`).**
Add `retry_after: Option<Instant>` to `GpuRuntime`. On `offload_failed`, set `retry_after = now + 2 s` instead of only `invalidate()`. `refresh` returns early until it passes. Acceptance: a persistent failure logs at most one rebuild per 2 s.

**S8. Anvil allocator/renderer split for display-only outputs (`drm/init.rs:82-158`).**
When the output card has no render node, build `EGLDisplay`/`GlowRenderer` on the render GBM from `open_render_gpus` (`device.rs:165-201`) and keep the output GBM only as the `DrmCompositor` allocator. Reference: `udev.rs:814-857` (`render_node` from `EGLDevice::try_get_render_node`, allocator on the output gbm). This is the only path that makes `choose_render_gpu`'s Offload-for-display-only case start at all. Until it lands, record the case as UNSUPPORTED instead of silently building a Glow context on a card that may not render.

**S9. Device-lost recovery (`render/multi_gpu.rs`).**
Map `MultiError` `NoDevice` and context-lost into `invalidate()` plus S7's backoff. Add a `GpuPool` health check on the first paint after `refresh`.

**S10. Proof (no code).** Run the `drm` backend with `FLAMEWM_RENDER_DEVICE=<second card>` on hardware with two GPUs, a titlebar-bearing window, and a capture. Record `gpu_selection`, `multi_gpu pool built`, `offload_painted` counts, and the `scanout_*` stats. Until then JAY-04 stays BLOCKED.

## Not done here

- No source edits, no tests run (no cargo per task rules).
- Hardware behaviour of S8 and of the offload path is UNVERIFIED. Every claim above rests on reading the source.
- Nothing committed.
