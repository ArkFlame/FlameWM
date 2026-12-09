# MASSIVE_PERFORMANCE_PORT feature matrix

Status values: DONE (patch landed, Cargo pending centrally), REJECTED (documented evidence), ACTIVE, NOT STARTED. All writers have disjoint owned paths; scouts are read-only. Sessions are in CPU-CAMPAIGN-REGISTRY.md.

| Feature | Status | Owner / note |
| --- | --- | --- |
| JAY-01 Vulkan backend | REOPENED | New feasibility agent re-audits exact pinned Smithay traits and licence-compatible libraries |
| JAY-04 multi-GPU | REOPENED | New agent auditing renderer_multi/GpuManager/Anvil in exact pinned source |
| JAY-03/GAMESCOPE-03/05/07 + JAY-06 | REOPENED | New end-to-end DRM agent: real scanout, overlays, VRR, fullscreen, drm_syncobj + counters |
| JAY-02 damage batching/instancing | DONE | X11 render batched strips; render-core transform/scale smear; no Vulkan instancing |
| JAY-03 direct scanout | DONE | DRM lane pure eligibility precheck; DrmCompositor atomic test remains authority |
| JAY-04 multi-GPU | REJECTED | JAY-04 scout: no renderer abstraction in Smithay 0.7; narrow dmabuf feedback moved to JAY-05 |
| JAY-05 DMA-BUF lifecycle | ACTIVE | JAY-05 agent owns dmabuf.rs |
| JAY-06 explicit sync/fences | DONE | DRM lane bounded EGLFence + frame pacing; no Vulkan timeline |
| JAY-07 hardware cursor/colour | DONE | DRM lane cursor-only dirty scoping/cadence |
| GAMESCOPE-01 zero-copy XWayland | DONE | XWM + X11 render audits; no readback in owned paths |
| GAMESCOPE-02 async GPU composition | DONE/REJECTED | DRM lane: bounded fence/pacing semantics; Vulkan compute rejected |
| GAMESCOPE-03 hardware overlay planes | REJECTED | DRM lane: Smithay 0.7 plane ownership/HDR constraint |
| GAMESCOPE-04 low-latency frame queue | DONE | DRM lane bounded pacing/queue policy |
| GAMESCOPE-05 VRR | REJECTED | DRM lane: no mode/VRR API in current backend |
| GAMESCOPE-06 scaling/filtering | REJECTED | DRM lane: GlowRenderer swapchain ownership; one-pass scaling already present |
| GAMESCOPE-07 fullscreen fast path | REJECTED | DRM lane: partial-composite bypass unsafe without new plane/HDR design |
| LABWC-01 retained scene graph | DONE | Already present; DRM lane verified scene cache reuse |
| LABWC-02 per-output damage | DONE | Commit lane + DRM cursor scoping |
| LABWC-03 occlusion culling | DONE | Already present (occluded_windows); DRM lane verified |
| LABWC-04 idle/event-driven | DONE | Commit classification + IPC no-op dedup |
| LABWC-05 move/resize | ACTIVE | Native X11 lane |
| LABWC-06 widget/decoration cache | ACTIVE/Partly DONE | X11 render + shell + native X11 lanes |
| LABWC-07 XWayland lifecycle | DONE | XWM lane event-driven watchers retained |
| LABWC-08 pointer hit testing | DONE | Wayland input hit cache + native X11 lane |
| SWAY-01 deadline frame scheduling | DONE | DRM lane vblank anchor |
| SWAY-02 adaptive render budget | REJECTED | DRM lane: existing BuildBudget already bounds render work |
| SWAY-03 transactional window updates | NOT STARTED | launch now |
| SWAY-04 output-local callbacks | DONE | Commit + DRM lanes |
| SWAY-05 high-refresh input | DONE | Input lane + native X11 lane |
| SWAY-06 independent multi-monitor | DONE | DRM lane per-output dirty scope |
| SATELLITE-01 protocol forwarding | DONE | XWM lane |
| SATELLITE-02 property caching | DONE | XWM lane |
| SATELLITE-03 O(1) XID lookup | DONE | XWM lane managed_ids index |
| SATELLITE-04 rootless XWayland | NOT STARTED | launch now |
| SATELLITE-05 fractional scaling | DONE | XWM lane coordinate guard retained |
| SATELLITE-06 event loop/IPC | DONE | XWM + IPC lanes |
| SATELLITE-07 clipboard/aux protocols | DONE | XWM lane; compatibility preserved |
| 8.1 unified invalidation | DONE | Commit lane nine-kind Invalidation |
| 8.2 selection rectangle fast path | DONE | Desktop marquee + batched X11 strips |
| 8.3 global surface update | NOT STARTED | launch now |
| 8.4 desktop frame publication | DONE | Marquee + IPC lanes (serial suppression under review) |
| 8.5 blur/effects | ACTIVE | Shell lane |
| 8.6 smart damage cost model | NOT STARTED | launch now |
| 8.7 memory/allocation | DONE | Apps, IPC, UI doc, allocation lanes |
| 8.8 native X11 parity | ACTIVE | Native X11 lane |
| Whole-codebase scout | ACTIVE | Read-only |
| Visual regression | ACTIVE | Evidence only |
| Compatibility | DONE | Cached images only, no pulls |
| Independent reviewer | ACTIVE | Patch correctness review; 3 CONCERNs sent for repair |
| LOCK-01 lock render buffers/ribbons/wallpaper clone | ACTIVE | New from whole-codebase scout |
| LOCK-02 lock event-driven input/tick | ACTIVE | New from whole-codebase scout |
| SCAN-05 applications catalog/terminal cache | ACTIVE | New from whole-codebase scout |
| SCAN-07 desktop layout persist coalescing | ACTIVE | New from whole-codebase scout |
| SCAN-08 imageviewer header parse dedup | ACTIVE | New from whole-codebase scout |
| SCAN-09 remote-fs transport wake/buffer bounds | ACTIVE | New from whole-codebase scout |
