# Vendor FUSION: Vulkan renderer plan (F02-F04 scout)

Status: scout only. No code changed, no cargo run, no network. Evidence is static (rg/sed/ls) plus the registry and lockfile listings noted below.

## 0. Conflict to resolve first

`docs/GPU_BACKENDS.md:7` says "Vulkan is not worth it now", and `:125` says a Vulkan renderer would mean replacing `GlowRenderer`. The user has now mandated a full Vulkan renderer project. This plan assumes the mandate. The GPU_BACKENDS decision record must be superseded by a new precedent entry in `PRECEDENTS`-style form, or the doc stays contradictory.

## 1. Coupling points (FlameWM, current)

Renderer is `GlowRenderer` throughout the wayland crate. `flamewm-render-core` is renderer-agnostic (CPU `PixelBackend` trait at `crates/flamewm-render-core/src/pixels.rs:585`, layout and paint lowering in `lower.rs`), so it is not a coupling point; only its consumers are.

| Site | Coupling |
| --- | --- |
| `crates/flamewm-wm-wayland/src/backend.rs:10,338` | `GlowRenderer` import; `init_from_attributes::<GlowRenderer>` for the nested winit backend |
| `crates/flamewm-wm-wayland/src/dmabuf.rs:17-19` | `GlesTexture`, `GlowRenderer`, `ImportDma`, `ImportEgl` |
| `dmabuf.rs:209,226` | `ImportCache<GlesTexture>` per `DevT`; cannot hold a Vulkan image |
| `dmabuf.rs:566,620,629,668,702,755` | `main_device`, `init`, `refresh_feedback`, `settle_import`, `settle_pending` all take `&(mut) GlowRenderer` |
| `crates/flamewm-wm-wayland/src/render/mod.rs:21-22` | `GlesTexProgram`, `GlesTexture`, `GlowRenderer` |
| `render/mod.rs:76-80` | `render_elements!` element enum fixed to `Elem<=GlowRenderer>`, `WaylandSurfaceRenderElement<GlowRenderer>`, `MemoryRenderBufferRenderElement<GlowRenderer>` |
| `render/mod.rs:544,568,577,600,698,753` | element builders and frame paths typed `&mut GlowRenderer` |
| `render/backdrop.rs` (14 refs), `render/dock_backdrop.rs` (6), `render/titlebar.rs` (5), `render/backing_element.rs` (5), `render/switcher_thumbs.rs` (3) | GL-only textures and programs for blur, chrome and thumbnails |
| `render/multi_gpu.rs` (19) | `GpuBackend = GbmGlesBackend<GlowRenderer, DrmDeviceFd>` at line 46; `GpuManager`/`MultiRenderer` pool |
| `drm/mod.rs:700,758`, `drm/init.rs:158`, `drm/resume.rs:105` | `GlowRenderer::new(context)` owned by the DRM state; creation and resume both need a Vulkan equivalent |
| `drm/device.rs:129` | single-GPU "stays on GlowRenderer" selection |
| `state/mod.rs:321` | import only |
| `clip.rs` (9), `colour_pass.rs` (7), `snap_preview.rs` (3), `marquee.rs`, `dnd_icon.rs`, `cursor.rs` | GL element or texture use; verify per line before porting |
| `render/gl_probe.rs:2` | GL capability probe; becomes a backend probe |
| `main.rs:22` | doc comment: "render path is GlowRenderer-typed throughout" |

Smithay-side fixed types that leak into FlameWM: `Dmabuf` import through `ImportDma`, sync via `GlowRenderer` EGL (`ImportEgl`), and the `multigpu` `GbmGlesBackend` (GLES-only).

## 2. Smithay renderer traits a Vulkan renderer must implement

Vendored smithay 0.7 (`third_party/smithay/src/backend/renderer/mod.rs`): the renderer trait stack is

- `RendererSuper` (l.371) and `Renderer` (l.388): `type Error`, `type TextureId`, `type Frame<'a>`, `render`, `id`.
- `Frame` (l.269): `clear`, `draw_solid`, `render_texture_from_to`, `transformation`, `wait`, `finish`, plus `Bind`'s target.
- `Texture` (l.232), `TextureMapping` (l.254): size, format, flipped, mapping for readback.
- `Bind<Target>` (l.215), `Offscreen<Target>` (l.440): framebuffer and offscreen target. Needed for blur and chrome passes.
- `ImportMem` (l.484), `ImportMemWl` (l.452): SHM upload.
- `ImportDma` (l.616), `ImportDmaWl` (l.591): dmabuf import, required by `dmabuf.rs`.
- `ImportEgl` (l.540): not applicable; a Vulkan backend returns "unsupported" and the WL EGL path is dropped for that backend.
- `ImportAll` (l.650): blanket for the above; implement via the trait set.
- `ExportMem` (l.720): screencopy readback (`zwlr-screencopy`, see `crates/flamewm-wm-wayland/Cargo.toml:35`).
- `Blit` (l.781), `BlitFrame` (l.809): optional but needed for multi-output scaling.
- `multigpu::MultiRenderer` `Renderer` impl at `multigpu/mod.rs:1058` is generic over `GraphicsApi`; a Vulkan `GraphicsApi` + `ApiDevice` (`multigpu/mod.rs:688,709`) is the cleanest route to multi-GPU later.

Smithay itself has no Vulkan renderer. `third_party/smithay/src/backend/vulkan/` (55 `vulkan` refs in `mod.rs`) is instance, physical-device and allocator only (`allocator/vulkan/mod.rs`). So the renderer, pipelines, shader set and frame loop are all new code.

## 3. What jay and gamescope offer (by symbol)

Jay (`.vendor/jay`, GPLv3 per `.vendor/jay/LICENSE`; a licence decision is needed before porting any code into FlameWM):

- Graphics API abstraction: `src/gfx_api.rs` traits `GfxContext` (l.1000), `GfxFramebuffer` (l.477), `GfxInternalFramebuffer` (l.502), `GfxTexture` (l.901), `ShmGfxTexture` (l.907), `AsyncShmGfxTexture` (l.960), `GfxStagingBuffer` (l.919), `GfxBuffer` (l.923), `LazyTexture` (l.311), `BufferResv` (l.434); helpers `create_render_pass` (l.1183), `cross_intersect_formats` (l.1154), `ReservedSyncobjPoint` (l.1328), `DirectScanoutPosition` (l.1444). This is the closest equivalent of the trait set FlameWM needs.
- Vulkan implementation: `src/gfx_apis/vulkan/` (25 files): `image.rs::import_dmabuf` (l.232), `dmabuf_buffer.rs` (`ImportMemoryFdInfoKHR`, l.11,78), `image.rs` fd import (l.504), `format.rs` (`drm_format_modifier` queries, l.245-286), `device.rs` (`VK_EXT_image_drm_format_modifier`, l.717), `transfer.rs` (`async_transfer`, `async_upload_copy_buffer_to_image`, `async_download_copy_image_to_buffer`), `semaphore.rs`, `descriptor.rs`, `descriptor_buffer.rs`, `shaders.rs`, `blend_buffer.rs`, `buffer_cache.rs`, `allocator.rs::async_alloc`, `shm_image.rs::create_shm_texture`, `command.rs`, `sampler.rs`, `alpha_modes.rs`, `instance.rs`, `vulkan_core.rs::create_graphics_context` (l.224).
- Shader build: `.vendor/jay/compile-shaders/` (`core/src/lib.rs` references Vulkan), which is the pattern for pipeline precompile.
- Ash: jay uses `ash = { package = "jay-ash", version = "0.26.0" }` (`jay/Cargo.toml:61`), a fork, not the upstream `ash` crate.
- Sync: `SyncFile` (l.353) and `ReservedSyncobjPoint` (l.1328): explicit sync via syncobj timelines.

Gamescope (`.vendor/gamescope`, licence not checked in this scout):

- `src/rendervulkan.cpp`: `vkImportSemaphoreFdKHR` (l.1542), `vkGetMemoryFdKHR` (l.2553, l.2867): external memory and semaphore fd import/export, the sync primitives a Wayland Vulkan renderer needs.
- `CVulkanCmdBuffer` methods: `bindTexture` (l.1644), `bindTarget` (l.1677), `copyImage` (l.1865), `copyBufferToImage` (l.1903), `clearImage` (l.1928).
- `src/Timeline.cpp/.h`: timeline semaphores.
- `src/BufferMemo.cpp/.h`: buffer and image cache, the analogue of the resource cache slice.
- `src/commit.h`, `src/steamcompmgr.cpp`: frame commit and present pacing.
- `layer/VkLayer_FROG_gamescope_wsi.cpp` and `layer/present_timing.hpp`: presentation timing via WSI layer (wp_presentation equivalent).
- `src/backend.h`: backend abstraction (DRM, headless, nested) for backend selection.

## 4. Local dependencies (checked)

- `Cargo.lock`: no `ash`, `vulkano`, `wgpu`, `ash-window`, `gpu-allocator` or `vulkanalia` package. `smithay 0.7.0`, `drm-fourcc 2.2.0`, `gbm 0.18.0` are locked.
- `third_party/smithay/Cargo.toml:222-224`: `ash = "0.38.0"` declared as optional, behind `backend_vulkan` (l.77). Not in Cargo.lock because the feature is off.
- `~/.cargo/registry/src/index.crates.io-*/`: only `raw-window-handle-0.6.2` among graphics crates. No `ash`, `ash-window`, `vulkano`, `gpu-allocator`, `vulkanalia`. Nothing usable offline without network.
- `.vendor/jay` needs `jay-ash 0.26.0`: not in the registry cache; cannot be built here.
- Therefore the local answer is: `ash 0.38` is available only as a vendored-source ask (needs network or a manual crate drop). Do not claim it is available until `cargo fetch` (run by a human or the gate, outside this scout) confirms it.

## 5. Staged work breakdown

Each slice is independent apart from the prerequisites shown. Owners are roles; assign names at launch.

| Slice | Scope | Prereq | Owner role | Acceptance |
| --- | --- | --- | --- | --- |
| V0 decision | Supersede `GPU_BACKENDS.md` "not worth it" with the mandate; choose ash 0.38 (smithay-compatible) vs jay-ash fork; licence check of jay (GPLv3) and gamescope | none | lead | written precedent entry |
| V1 renderer abstraction | Introduce a `FlameRenderer` trait in `flamewm-wm-wayland` covering `Frame`/`Bind`/`ImportDma`/`ExportMem` subset; make `render/mod.rs` element enum generic over it; `GlowRenderer` becomes one impl | V0 | render owner | GL build unchanged: same tests and same pixels on the golden snapshots |
| V2 resource and pipeline cache | Texture/framebuffer cache keyed by backend; pipeline and shader cache; port `ImportCache` out of `GlesTexture` | V1 | render owner | cache hit-rate counter, no regression on GL path |
| V3 dmabuf import | `ImportDma` for Vulkan: `VK_EXT_image_drm_format_modifier` + `VK_KHR_external_memory_fd`; format/modifier table from `format.rs` pattern | V1, ash in tree | dmabuf owner | import a test dmabuf, sample it, read back the pixels |
| V4 sync | Explicit sync via `VK_KHR_external_semaphore_fd` and syncobj timeline; port the gamescope `Timeline` and jay `ReservedSyncobjPoint` idea | V3 | sync owner | no tearing or stale frame under `frame_test` |
| V5 presentation | Swapchain or DRM scanout via gbm; wp_presentation feedback; pacing from gamescope `present_timing` | V4 | present owner | presentation-time events delivered; frame time measured |
| V6 backend selection and fallback | `renderBackend = auto|cpu|opengl|vulkan` (per GPU_BACKENDS.md:72); probe, fall back to GL with a logged reason; never silent | V1 (V2-V5 optional for the probe) | backend owner | forced `vulkan` on a machine without it falls back and says so |
| V7 multi-GPU | `GraphicsApi` impl for `MultiRenderer` (`multigpu/mod.rs:688,709`) | V3, V5 | multi-gpu owner | out of scope for first vertical slice |

V6 contract status (2026-12-10, unverified: no cargo run, gate not yet admitted):

- `crates/flamewm-gpu-backend` holds the backend-neutral contract: `BackendKind` (Vulkan, OpenGl,
  Cpu, ranked in that order), `BackendCapabilities` (device, `FormatTable` of fourcc and modifier,
  `FeatureSet`, `ExternalMemory`, `SyncSupport`, texture side), `config::resolve` (stored
  `renderBackend`, legacy `renderAcceleration`, `FLAMEWM_GPU`, `FLAMEWM_RENDER_BACKEND`),
  `select::select` (fallback chains and `Selection::log_line`), and the error taxonomy
  (`ProbeError`, `Shortfall`, `Unusable`, `ConfigError`). No dependencies, no unsafe.
- Wiring into `flamewm-wm-wayland` is specified, not applied: `docs/fusion/hunks/gpu-backend-wire.md`.
  It logs the selection with `applied=false`; GL keeps drawing until a CPU compositor path exists.
- Vulkan is a `Probe::Failed(NotImplemented)` until V3 lands. So `auto` and `vulkan` resolve to
  OpenGL today, with the reason logged, which is the acceptance case for this slice.

## 6. First end-to-end vertical slice (definition)

Goal: one window, one dmabuf client buffer, drawn by the Vulkan renderer, presented on the nested winit backend, with the GL path still selectable.

Scope:

1. Vulkan instance and device via ash 0.38 with `VK_KHR_external_memory_fd`, `VK_EXT_image_drm_format_modifier`, `VK_KHR_external_semaphore_fd`.
2. `FlameRenderer` impl for Vulkan with `Frame::clear`, `Frame::render_texture_from_to`, `Bind<Dmabuf>`, `ImportDma::import_dmabuf`, `ExportMem` for readback.
3. Render one `WaylandSurfaceRenderElement` from a real client (e.g. the nested test client) and one solid titlebar rect.
4. Present via the winit backend (CPU copy acceptable for the slice; zero-copy is V5).

Acceptance (all required, no PASS on compile alone):

- Build and tests run through the canonical gate only after the user has admitted it. No cargo was run here.
- Screenshot of the running compositor under `renderBackend=vulkan` shows the client window at correct pixels; compare against the same frame under the GL path (same resolution, pixel diff reported as a number).
- Log line proves the backend in use (`backend=vulkan`), and the fallback path logs its reason.
- Frame time measured for the slice, reported as a composition per subsystem (per the scoped-perf-tests rule), not absolute numbers.

Out of scope for the slice: blur, shadows, multi-GPU, screencopy, X11.

## 7. Open questions

1. Licence: jay is GPLv3. Reading it is fine; copying or linking it needs a decision. Gamescope licence not checked.
2. Which ash: smithay's optional `ash 0.38` vs jay's `jay-ash 0.26` fork. Smithay's is the default candidate because the renderer must sit beside smithay types.
3. Network: `cargo fetch` for ash must be authorised by the user, because this scout ran with no network.
