# V9-E002–E010: a native Vulkan renderer for Wayland DRM

## What exists today

This is a source audit of FlameWM 0.2.38, not a build or driver result.

- [`drm/gpu_select.rs`](../../../crates/flamewm-wm-wayland/src/drm/gpu_select.rs)
  is a pure planner. It models Vulkan, GLES, and CPU, prefers them in that
  order in `Auto`, and returns a card, API, and a copy path per output.
  `FLAMEWM_RENDER_API=vulkan` expresses a preference, not a strict requirement:
  the planner can return another compiled and usable API with a fallback note.
  The enums and planner tests do not implement those backends or transfers.
- [`drm/device.rs`](../../../crates/flamewm-wm-wayland/src/drm/device.rs) sets
  `COMPILED_APIS` to GLES only. `gpu_facts` sets Vulkan and CPU false and uses
  render-node/non-software status as a proxy for GLES and DMA-BUF transfer;
  it does not probe actual Vulkan import/export. The CPU copy route is not a CPU
  raster backend.
- [`drm/init.rs`](../../../crates/flamewm-wm-wayland/src/drm/init.rs) opens
  scanout through logind, creates GBM, then requires EGL before building the
  render plan. It constructs `GlowRenderer` regardless of the plan, uses its
  DMA-BUF formats for feedback and setup, and cannot start a Vulkan-only
  device. [`drm/mod.rs`](../../../crates/flamewm-wm-wayland/src/drm/mod.rs)
  stores the concrete `GlowRenderer`; `render/` contains GL-specific resources
  as well as scene helpers. Optional `render/multi_gpu.rs` uses
  `GbmGlesBackend<GlowRenderer, DrmDeviceFd>`, not a backend-neutral GPU pool.
  `drm/sync.rs` has EGL-specific completion handling. Parsing a preference,
  producing a `RenderPlan`, or opening a Vulkan instance would not change any
  of these execution paths.
- The workspace patches Smithay to
  [`third_party/smithay`](../../../third_party/smithay), version **0.7.0** in
  `Cargo.lock`. Its optional `backend_vulkan` provides
  [`Instance` and `PhysicalDevice`](../../../third_party/smithay/src/backend/vulkan/mod.rs)
  (including DRM-node and format-modifier queries), and
  [`VulkanAllocator` and `VulkanImage`](../../../third_party/smithay/src/backend/allocator/vulkan/mod.rs)
  (allocation by format/usage and `AsDmabuf` export). The allocator creates its
  own logical device; it does not give a renderer ownership of its images as
  local image handles. There is no Vulkan renderer module in the pinned tree.
  FlameWM enables `renderer_glow`, with `renderer_multi` behind `multi-gpu`;
  neither its base nor DRM feature list enables `backend_vulkan` or
  `renderer_pixman`.

The integration contract is the pinned
[`renderer/mod.rs`](../../../third_party/smithay/src/backend/renderer/mod.rs):
`RendererSuper`/`Renderer` define texture, framebuffer and frame types;
`Frame` draws solid/textured elements and finishes with a `SyncPoint`.
Implement `Bind<Dmabuf>` for composited KMS targets, `ImportDma` for client
images, and `ImportMem`/`ImportMemWl` for memory and Wayland SHM. Verify the
actual `DrmCompositor` and surface-element bounds at integration, including
`ImportAll` dispatch. Add `Offscreen`, `ExportMem` (CPU readback, **not**
DMA-BUF export), or `Blit` only where the audited callers need them. Legacy
EGL buffer import is a GLES capability; do not advertise it in Vulkan mode.

## Dependency decision and offline gate

Use **`ash` 0.38** in a small Linux-only native boundary, matching the
optional dependency declared by the path-pinned Smithay. Reuse Smithay's
instance/physical-device helpers if their loader and extension setup meets the
probe requirements; keep one logical device for the actual renderer. `ash`
keeps external image creation chains, queue ownership and FD handoff explicit,
but means the boundary must own and audit every unsafe call. `vulkano` would
trade some raw API work for a higher-level resource/command model; choose it
only if a spike shows that its image, memory, synchronization and queue APIs
cover the required interop without bypassing its resource tracking. Do not
carry both. Start with dedicated external image allocations and a bounded
staging pool; no allocator or shader compiler crate is needed in the first
dependency proposal. Keep shader source and reproducibly generated SPIR-V
together; validate the pinned regeneration tool before requiring it for builds.

Read-only availability check in this checkout:

| Location | Result |
| --- | --- |
| Root `Cargo.lock` | No `ash`, `jay-ash`, `vulkano`, or `vulkano-shaders` package record. `libloading` 0.8.9 is locked; that is not a Vulkan binding or system loader. |
| `.cargo/config.toml`, `third_party/`, `vendor/` | No registry source replacement or usable vendored binding found. Smithay is path-pinned; its optional `ash` declaration is not a vendored copy of `ash`. |
| Local `${CARGO_HOME:-$HOME/.cargo}/registry/{src,cache}` | No matching source directory or archive found for those four Vulkan packages; `libloading` 0.8.9 was found. |
| `.vendor/` reference corpus | Jay declares `jay-ash` 0.26.0 under the local name `ash`. Neither reference checkout is an approved dependency source. |

Neither candidate is demonstrated available for an offline build. Before
implementation, provision the chosen crate and its dependency closure via
the approved source, update the lockfile in the dependency task, and require
a locked offline check with and without `vulkan-drm`. Check the target Vulkan
loader and ICD separately. Any Debian package dependency change needs the
repository's signed archive and isolated APT solver gate; this plan adds none.

## Reference evidence and what to reuse

The question for both references is how to select a DRM-matched device and
move a frame across client, renderer and scanout ownership. FlameWM's
`render/` owns rendering; `drm/` keeps session, allocation and presentation
authority. References inform behavior, not dependency or source layout.

| Reference snapshot | Observation and application |
| --- | --- |
| `.vendor/jay` `26cca1079b73e7a626d2428d83624eef6a00bb6d` | `src/gfx_apis/vulkan/device.rs` checks DRM and external semaphore capabilities. `image.rs::create_image` uses explicit modifier plane layouts, distinguishes sampling from target usage, and can use a bridge when an imported target is only a copy destination. `staging.rs`/`transfer.rs` separate staging and transfers; `renderer.rs::submit` and `semaphore.rs::import_sync_file` separate submission from sync FD import. Carry over the capability distinctions and resource lifetime rules, not Jay's queue topology or binding fork. |
| `.vendor/gamescope` `4c506b04cd1752271b0cd9ad53e959d7136e51f9` | `src/rendervulkan.cpp` queries `VkPhysicalDeviceDrmPropertiesEXT`, checks render-node identity and modifier/foreign-queue support, and treats devices without DRM properties differently. `CVulkanTexture::BInit` imports external memory and exports memory FDs with the actual image modifier and plane layout; `vulkan_composite` is a separate consumer. Reuse the identity check and actual-layout export discipline, not Gamescope's swapchain, compositor pipelines or DRM-open policy. |

## Implementation units

These are proposed file names and typed seams, not existing APIs. In the
table, `R/` means `crates/flamewm-wm-wayland/src/render/`, `D/` means that
crate's `src/drm/`, and `N/` means the proposed `crates/flamewm-vulkan/src/`
native boundary. Approve that boundary before adding a crate; keep raw
Vulkan handles and unsafe FFI there, with checked input and owned outputs.
`R/vulkan/mod.rs` is the Smithay adapter, not a second renderer or event loop.
Use typed errors that distinguish unsupported device/format, malformed plane
layout, resource exhaustion, and device loss.

| Unit and file ownership | Contract, scope and acceptance |
| --- | --- |
| **E002 — Feature and boundary:** `crates/flamewm-vulkan/Cargo.toml`, `N/lib.rs`, workspace and Wayland manifests, `Cargo.lock` | Define opaque `VkDevice`, `VkImage`, `SubmissionId` and `VkError` seams and the opt-in `vulkan-drm` feature. Gate the loader and the dependency on Linux/DRM. Audit destruction order and safe ownership at the boundary. Both feature configurations must resolve offline. Keep Vulkan out of `COMPILED_APIS` here. |
| **E003 — Instance, device and capabilities:** `N/device.rs`, `N/formats.rs` | `probe(RenderNodeId) -> Result<DeviceCaps, ProbeError>` and `open(&DeviceCaps) -> Result<VkDevice, VkError>`. Match `VK_EXT_physical_device_drm` primary/render major:minor against the already enumerated DRM card and its render node, not enumeration order or marketing name. Do not claim DRM master or open a KMS card through Vulkan. Pick one graphics/transfer-capable queue initially; query device/API version, external memory FD and DMA-BUF, modifier, foreign ownership and external semaphore FD support. Filter feature support per handle type and `(fourcc, modifier, usage)`, with distinct sampled, target, transfer and export sets. Reject software/no-node and mismatches for real KMS; permit software only in isolated offscreen tests. |
| **E004 — DMA-BUF import:** `N/import.rs` | `import(&VkDevice, DmaBufDesc<'_>, ImageUse) -> Result<VkImage, ImportError>`, with borrowed FDs, fourcc, modifier, extent and plane offset/stride. Separate sampling and target support. Validate layout and plane count against queried limits and check FD memory-type bits, dedicated-allocation requirements and disjoint binding. Duplicate each FD passed to Vulkan; on successful import Vulkan owns the duplicate, otherwise close it locally. Distinguish shared backing from disjoint memory planes and reject unimplemented layouts (including implicit/invalid modifiers or unsupported YUV) without silently assuming linear. Test bad layout, mismatched usage and partial-allocation cleanup. |
| **E005 — Staging:** `N/staging.rs` | `stage(PixelUpload<'_>, &Damage) -> Result<UploadTicket, StageError>`; ticket holds copied bytes until consumed by a submission. Bound reusable mapped slots by bytes and count; validate SHM dimensions, row strides, format and damage before copying, flush/invalidate noncoherent ranges as needed, and retire slots only after GPU completion. Implement SHM and compositor pixels first. If an audited capture caller needs it, use a separate readback ticket that maps only after completion. Test padded rows, partial damage and exhaustion without waiting on the WM thread. |
| **E006 — Draw:** `N/draw.rs`, `N/shaders/` | `record(&VkTarget, DrawList<'_>, Damage) -> Result<RecordedFrame, DrawError>`. Record solid fills, textured quads, clipping, premultiplied blending, transforms/scales and sampling filters needed by existing scene elements. Record copies from upload tickets and keep image references alive in the submission. Preserve pixels outside damage only when buffer-age/content validity is known; otherwise redraw. Audit GL-only decoration, backdrop, thumbnail, cursor and capture paths; port required ones and gate named optional effects rather than silently dropping them. Validate pixels offscreen against known fixtures. |
| **E007 — Synchronization:** `N/submit.rs`, `D/sync.rs` | `submit(RecordedFrame, AcquireFences) -> Result<SubmittedFrame, SubmitError>`; completion carries a submission ID, renderer generation and an exportable fence where supported. Import explicit acquire `sync_file` FDs temporarily into binary semaphores; perform layout/access and foreign queue-family acquire/release transitions for shared images. Export a binary completion payload as `SYNC_FD` after submission, checking driver capability and FD consumption rules; internal completion/reclamation can use separate Vulkan fences. Adapt to Smithay `Fence`/`SyncPoint` and replace EGL downcasts at the DRM seam. KMS gets `IN_FENCE_FD` only on the path that supports it; otherwise leave commit pending via existing bounded fence readiness and typed event dispatch, never queue-idle per frame. Respect existing client explicit/implicit sync contracts; do not infer that a Vulkan barrier alone orders another driver. Test unsignaled input, delayed completion, cancellation and FD ownership. |
| **E008 — Export and KMS sharing:** `N/export.rs`, `D/allocator.rs` | `export(&ExportableImage) -> Result<ExportedDmaBuf, ExportError>` with owned FD(s), actual modifier and per-plane layout; attach readiness separately. First keep output-card GBM allocation and import its scanout target with `Bind<Dmabuf>`. For renderer-owned output or a later bridge, allocate only from the intersection of Vulkan usage/export, destination import and KMS plane constraints; verify framebuffer creation and atomic test-only before use. Retain buffers through render completion and flip/release. Probe each render-to-output pair before enabling offload; do not treat `CopyPath::DmaBuf` or CPU-copy planning as evidence of a working route. |
| **E009 — Smithay adapter and activation:** `R/vulkan/mod.rs`, `R/mod.rs`, `D/{init,device,gpu_select,mod,outputs}.rs`, `src/dmabuf.rs` | Implement the renderer traits with adapter-specific texture/framebuffer/frame types. Dispatch through a typed DRM runtime branch (`Gles` or `Vulkan`) **before** constructing backend-specific EGL/Vulkan resources; keep nested winit and the GLES pool unchanged. Generate client DMA-BUF feedback from initialized renderer and output capabilities, not from an EGL proxy. Feed the pure planner typed measured per-device/per-route facts; keep its policy separate. Advertise compiled Vulkan only when the full branch exists and advertise usable Vulkan only after probe/initialization. On initial failure exclude the specific `(card, api)` or failed route, re-plan, and construct GLES if selected. First enable only the proven same-card path; opt-in exposure precedes default `Auto` preference. |
| **E010 — Lifecycle and proof:** `D/{hotplug,resume,rollback}.rs`, `R/vulkan/tests.rs` and the Wayland integration test owner | Handle pause/resume, hotplug and device loss as renderer-generation changes. Stop submissions, cancel pending work at the event owner, retain in-flight/presented backing safely, invalidate textures and feedback, and discard stale completions before rebuilding or falling back. `flamewm-reactor` remains the native readiness/event owner; KMS remains the presentation authority. Prove Vulkan submission and KMS flip against the same artifact, along with GLES fallback, on an isolated hardware session before enabling it in `Auto`. |

**Parallelism:** E002 freezes the seam. E003 and E005 can proceed independently;
E004 and E008 can work against fixture `DeviceCaps` in separate native files
and verify against E003 together. E006 depends on image/staging contracts;
E007 can develop FD/lifetime tests independently against a stub recorded
frame, then integrate submission with E006. E009 joins the native units and
owns startup/feedback; E010 can prepare tests in parallel but runs lifecycle
proof after E009. Serialize edits at shared seams and acceptance builds.

## Release gates and open risks

1. **Interop is per use, per driver.** Querying DRM format modifiers is not
   proof of sampled import, render-target import, or KMS scanout. Test
   SHM upload, sampled DMA-BUF, GBM target import, page flip and release on
   real hardware, including non-linear modifiers where supported. Explicitly
   reject unsupported layouts. Run cross-GPU and renderer-owned export as
   separate gates; leave those routes unavailable until proven.
2. **FD ownership and completion are distinct from buffer ownership.** Test
   delayed acquire and release, repeated FD duplication/import failure,
   failed KMS commits, VT pause/resume and stale-generation callbacks. Require
   no early reuse or client release, leaked FDs or compositor-thread stalls.
   Probe implicit interoperability explicitly; reject unsupported sync/driver
   combinations or fall back to GLES instead of drawing unsafely.
3. **A first triangle is not compositor parity.** Compare transformed and
   clipped translucent windows, partial damage, cursor, capture and
   compositor overlays against known results. Document feature gaps, keep
   the opt-in off by default until required behavior passes, and prove an
   unsupported device starts GLES without a Vulkan dependency at runtime.
4. **Prove the backend that actually ran.** Record binary identity, driver
   and matched DRM nodes, requested versus initialized API, selected
   formats/modifiers, ordered submit/fence/flip observations and fallback
   reason. Offscreen software Vulkan can validate draw and staging but
   cannot establish DMA-BUF or KMS support. This document executes no
   build, GPU test or dependency resolution; the gates above are future work.
