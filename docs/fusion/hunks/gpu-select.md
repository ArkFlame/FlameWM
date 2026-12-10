# Hunk: pure GPU selection (`drm/gpu_select.rs`)

Status: new file, NOT REGISTERED, NOT COMPILED (no cargo run). Tests are written inline and unverified.

## What it is

`crates/flamewm-wm-wayland/src/drm/gpu_select.rs` is a pure decision module. It takes plain facts
(cards, outputs, override, API preference, compiled APIs) and returns a `RenderPlan`: the render card,
the API (Vulkan, GLES or CPU), the reason, and one `CopyPath` per output (`InPlace`, `DmaBuf`,
`CpuUpload`). It also provides `recover` for the runtime fallback ladder.

## Rules

1. Primary card: `FLAMEWM_RENDER_DEVICE` override (if capable), then the card driving the game output,
   then most connected outputs (discrete before integrated, then lowest `dev_id`). Capable = not
   software and at least one of Vulkan/GLES that the build compiled.
2. API: `FLAMEWM_RENDER_API` (`auto|vulkan|gles|cpu`) forces one API if usable on the card, else
   `AUTO_ORDER` = Vulkan, GLES, CPU. CPU renders on the output card and is used only when no card is
   capable or when forced.
3. Routing: same card `InPlace`; other card `DmaBuf` if the render card exports and the destination
   imports; otherwise `CpuUpload`.
4. Fallback: failure of (card, API) excludes that pair; failure of a card excludes it; both re-plan.
   A DMA-BUF copy failure downgrades only that route to `CpuUpload`. Exhausted GPUs go to CPU; CPU
   failure with nothing left is `PlanError::NoRenderPath`.

## Integration (for the integrator, not done here)

- Add `pub(crate) mod gpu_select;` to `crates/flamewm-wm-wayland/src/drm/mod.rs`, then drop the
  `#![allow(dead_code)]` at the top of the new file.
- In `device.rs`, build `GpuFacts` from the existing `GpuCaps` (`render_node`, `software`,
  `scanout`, `internal_panel`) plus the EGL/Vulkan probe results and DMA-BUF export/import probes
  (these are not in `GpuCaps` yet). Build `OutputFacts` from the connectors, marking the game output.
- Replace the body of `choose_render_gpu` with `plan_render`, or call it from there. Keep
  `fallback_selection` semantics by calling `recover` on failure.
- Read `FLAMEWM_RENDER_API` with `parse_api_preference`; an `Err` should be logged and treated as `Auto`.
- Compiled APIs: Vulkan is only in `compiled` when that feature exists. Until a Vulkan renderer is
  built, pass `vulkan: false`. The current renderer is `GlowRenderer` (GLES), so the effective
  default is GLES.

## References checked

- `drm/device.rs`: existing `GpuCaps`, `choose_render_gpu`, `fallback_selection`, `FLAMEWM_RENDER_DEVICE`.
- `.vendor/gamescope/src/main.cpp` (`--prefer-vk-device`, `g_preferDeviceID`) and
  `.vendor/gamescope/src/rendervulkan.cpp:380`: a preferred device is a hint, matched by vendor and device ID.
- `.vendor/kwin-master` and `.vendor/jay` were not read in this pass. The primary-card ordering here
  is a design choice, not a port.

## Open

- No DMA-BUF import/export probe exists yet in `device.rs`; until it does, the integrator should set both
  flags from the render-node check, which makes every cross-card route `DmaBuf` on a sane setup.
- Whether a game-output card should beat a discrete card on a laptop is a policy call. The module
  puts the game output first, as the brief asks.
