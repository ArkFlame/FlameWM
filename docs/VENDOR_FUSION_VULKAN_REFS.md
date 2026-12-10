# Vendor FUSION: Vulkan reference map and loader slice

Status: code landed in `crates/flamewm-vulkan-sys`, not compiled or run by the author (no cargo in
this slice). Host tests exist; the GPU proof is owed. Every "owed" below is a claim this document
does not make.

Companion to `docs/VENDOR_FUSION_VULKAN_PLAN.md` (scout, V0-V7). This file records what the local
references actually show for each Vulkan flow and what the new crate implements from them.

## 1. What is available locally

| Item | Finding |
| --- | --- |
| `ash` (any version) | Not in `~/.cargo/registry/cache`, not in `Cargo.lock`. Unavailable offline. |
| `vulkano`, `ash-window`, `gpu-allocator`, `vulkanalia` | Not cached, not locked. |
| `libloading` | `0.8.9` is locked and cached (`libloading-0.8.9.crate`, extracted under `registry/src`). `0.7.4` is cached but not locked; `0.9.0` is extracted under `registry/src` but not locked. |
| `dlopen2` | `0.8.2` cached, not locked. Not used: `libloading` is already locked. |
| `raw-window-handle` | `0.6.2` in the registry. Not needed for the probe. |
| `.vendor/mesa` | Docs and build files only. There is no `src/vulkan/wsi`, so Mesa WSI cannot be read from this checkout. Mesa's `wsi_common_drm.c` is not a reference here. |
| `.vendor/wlroots/render/vulkan/vulkan.c` | Present. Instance, physical-device and DRM matching. |
| `.vendor/gamescope/src/rendervulkan.cpp` | Present. BSD-2-Clause (`.vendor/gamescope/LICENSE`), so porting with attribution is permitted. |
| `.vendor/jay` | Present. GPLv3. Read for ideas only; no code copied. |
| `.vendor/vela-main/compositor/src/render/vulkan.c` | Present, not in the plan. Uses `VkPhysicalDeviceDrmPropertiesEXT` at line 168; a second cross-check for the DRM chain. |
| Vulkan headers | Not vendored. `vulkan_core.h` was not available, so enum values and struct layouts come from the spec as recalled. See section 5. |

Decision: `ash` is not cached, so the crate uses `libloading` with hand-declared FFI for the
entry points it needs. This is the second fallback in the brief.

## 2. Flow map

Line numbers are from the local checkout at the time of writing.

| Flow | gamescope (`src/rendervulkan.cpp`) | wlroots (`render/vulkan/vulkan.c`) | jay (`src/gfx_apis/vulkan/`) | flamewm-vulkan-sys |
| --- | --- | --- | --- | --- |
| Loader and instance | `vkCreateInstance` at 3740 | `vkCreateInstance` at 177; `vkGetPhysicalDeviceProperties2KHR` called through `ini->api` | `instance.rs`; `vulkan_core.rs::create_graphics_context` (l.224) | `VulkanLoader::open` (`libvulkan.so.1`), `Instance::create` at API 1.1, no layers or instance extensions |
| Physical-device enumeration | not separately read | enumerates, then reads properties per device | not separately read | `enumerate_with` two-call helper, retry on `VK_INCOMPLETE` (bounded) |
| Property chain | `VK_EXT_physical_device_drm` gate at 471; sType set at 475 | props2 chain `props -> drm_props -> driver_props`, lines 325-372; drm props read at 439 | not separately read | props2 -> driver -> drm, each link only when the device advertises the extension |
| DRM device matching | not used here | `vulkan_find_drm_phdev`: `primary_devid == st_rdev \|\| render_devid == st_rdev` at 383; sibling render-device fallback at 395-420 | not used here | `match_drm_node`: first device claiming primary or render node. Sibling fallback **not** implemented |
| Queue family selection | device creation at 691-706 with high-priority fallback | not separately read | not separately read | `has_graphics_queue` only; no queue creation yet |
| Device creation, features | `timelineSemaphore = VK_TRUE` at 673 | not separately read | `device.rs` 466-487 timeline feature gating; `external_memory_fd::Device::new` at 578; `image_drm_format_modifier` at 29 and 717 | not implemented (next slice) |
| dmabuf import (fd to `VkImage`) | `VkImportMemoryFdInfoKHR` and `VkExportMemoryAllocateInfo` at 2412-2413 | not separately read | `image.rs::import_dmabuf` at 232; `dmabuf_buffer.rs` `ImportMemoryFdInfoKHR` at 11, 78; fd import at `image.rs` 504; modifier query `format.rs` 245-286 | not implemented; the extension set is checked by `supports_dmabuf_path` |
| dmabuf export (`VkDeviceMemory` to fd) | `vkGetMemoryFdKHR` at 2553 and fallback print at 2867 | not separately read | not separately read | not implemented |
| Semaphore fd import | `vkImportSemaphoreFdKHR` at 1542 | not separately read | `semaphore.rs`; `SyncFile` (plan cites `gfx_api.rs` l.353) | not implemented |
| Timeline semaphores | `VkSemaphoreTypeCreateInfo` at 1075; `VkTimelineSemaphoreSubmitInfo` at 1360; `Timeline.cpp/.h` | not separately read | `ReservedSyncobjPoint` (plan cites `gfx_api.rs` l.1328) | not implemented |
| Async transfer, buffer cache | `BufferMemo.cpp/.h` | not separately read | `transfer.rs`, `buffer_cache.rs`, `allocator.rs::async_alloc` at 274 | not implemented |

Not checked in this slice: gamescope queue creation details, wlroots buffer import and export
paths, jay's queue-family selection. Each needs its own read before a slice depends on it.

## 3. What the crate implements

`crates/flamewm-vulkan-sys` (workspace member, `libloading` only, `unsafe` allowed by its own
`[lints.rust]`; the workspace forbids it):

- `ffi.rs`: the subset declared by hand. Structures: application info, instance create info,
  physical-device properties and properties2, DRM properties, driver properties, queue family,
  extension properties. Entry points: `vkGetInstanceProcAddr` (the only symbol looked up by name),
  `vkCreateInstance`, `vkDestroyInstance`, `vkEnumeratePhysicalDevices`,
  `vkGetPhysicalDeviceProperties2`, `vkGetPhysicalDeviceQueueFamilyProperties`,
  `vkEnumerateDeviceExtensionProperties`.
- Layout pins: `const` assertions on `size_of` (`VkPhysicalDeviceProperties` 824, props2 840, DRM
  56, driver 536, queue family 24, extension 260, application info 48). These fail the host compile
  on a layout error.
- `loader.rs`: dlopen with fallback names, instance lifetime with cleanup on partial failure, the
  bounded two-call enumeration, and the probe that fills `PhysicalDeviceInfo`.
- `drm.rs`: `split_dev_t` and `make_dev_t` (glibc layout, with the high bits for minors above 255),
  and `match_drm_node`.
- `lib.rs`: `DeviceType`, `DrmIds`, `PhysicalDeviceInfo`, `DMABUF_EXTENSIONS` (the four extensions
  from plan V3/V4), `VkError`, `result_name`.

Host tests (not run by this slice): API version encoding, sType distinctness, C-string reading,
device-type mapping, result naming, error propagation, the two-call helper (fill, `VK_INCOMPLETE`
retry, truncation, error, retry exhaustion), missing-loader error, dev_t round trip and high
bits, DRM matching with unclaimed nodes, extension gating.

Ignored, GPU-only (run with `--ignored` on a host that has a Vulkan device):
- `loader::tests::drm_ids_are_reported_for_devices_that_advertise_the_extension`
- `lib::tests::enumerates_local_devices`

## 4. Decisions

- Loader: `libloading` 0.8.9 (locked, cached). `ash` is not cached and was not fetched.
- Not `ash`: the plan's V0 candidate (`ash 0.38` from smithay) is not available offline. This
  crate can be replaced by `ash` later without changing its callers if the probe moves onto it.
- Matching: a DRM node matches any device that claims it as primary or render. Unclaimed nodes
  return `None`; the caller must fall back and log the reason. A guessed match would pick the
  wrong GPU on multi-GPU systems.
- Jay is GPLv3. Nothing was copied from it. Gamescope is BSD-2-Clause and is the reference for
  the timeline and fd-import flows, if those are ported.

## 5. Owed

- GPU hardware proof: run `cargo test -p flamewm-vulkan-sys -- --ignored` on a host with a Vulkan
  loader and a device. Record the device list and the matched DRM node (path and `dev_t`) as
  evidence. Until then the probe is unverified on real drivers.
- Enum values and struct layouts in `ffi.rs` are from the spec as recalled. Mesa headers are not
  vendored and Vulkan-Headers was not fetched. Check the `VK_STRUCTURE_TYPE_*` values and
  `VK_QUEUE_GRAPHICS_BIT` against `vulkan_core.h` before trusting the probe on a real driver. The
  size asserts catch layout errors but not wrong enum numbers.
- Gate: the build and test commands for FlameWM are not run here. The `pk-build-scheduler` in the
  AGENTS file is for the PumpkinPlugins tree, not this repo.
- Next slice: logical device creation with the `DMABUF_EXTENSIONS` set enabled, queue creation,
  then dmabuf import (`VK_EXT_image_drm_format_modifier` plus `VK_KHR_external_memory_fd`), per
  plan V3.
- Sibling render-device fallback (wlroots 395-420) is not implemented.
