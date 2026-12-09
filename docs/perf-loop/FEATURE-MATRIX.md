# MASSIVE_PERFORMANCE_PORT feature matrix

Status values: DONE (patch landed; gate evidence in LIVE-MATRIX.md), REJECTED (documented evidence), ACTIVE, NOT STARTED. One canonical row per feature ID: earlier REOPENED rows and superseded rejections are folded into that row's note, never kept as competing statuses. Ledger dimensions remain separate in LIVE-MATRIX.md: implemented / wired / compiled / unit-tested / integration-tested / runtime / benchmarked / integrated / blocked / rejected. All writers have disjoint owned paths; scouts are read-only. Sessions are in CPU-CAMPAIGN-REGISTRY.md.

| Feature | Status | Owner / note |
| --- | --- | --- |
| JAY-01 Vulkan backend | REJECTED | Canonical: pinned Smithay has no Vulkan renderer, `backend_vulkan` is instance/allocator only, ash is absent from Cargo.lock/cache and the workspace denies unsafe; earlier REOPENED audit row collapsed here |
| JAY-04 multi-GPU | DONE | Wired: Drm `gpu`/`render_nodes`/`surface_signature` fields, `render::multi_gpu::refresh` (drm/mod.rs:791) and `offload_elements` (drm/mod.rs:1355); earlier "no renderer abstraction" rejection superseded; hardware unverified |
| JAY-02 damage batching/instancing | DONE | X11 render batched strips; render-core transform/scale smear; no Vulkan instancing |
| JAY-03 direct scanout | DONE | DRM lane pure eligibility precheck; DrmCompositor atomic test remains authority; earlier combined REOPENED row collapsed into this and the GAMESCOPE/JAY-06 rows below |
| JAY-05 DMA-BUF lifecycle | DONE | Bounded cache/snapshot and scanout feedback wired (`install_scanout_feedback` in drm/outputs.rs:477,560; `refresh_scanout_feedback` in drm/resume.rs:132); dmabuf.rs lane closed |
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
| LABWC-05 move/resize | DONE | Native X11 cached edges + bounded transactional resize; per-dimension evidence in LIVE-MATRIX.md |
| LABWC-06 widget/decoration cache | DONE | Shell/text/icon caches across X11 render, shell and native X11 lanes; per-dimension evidence in LIVE-MATRIX.md |
| LABWC-07 XWayland lifecycle | DONE | XWM lane event-driven watchers retained |
| LABWC-08 pointer hit testing | DONE | Wayland input hit cache + native X11 lane |
| SWAY-01 deadline frame scheduling | DONE | DRM lane vblank anchor |
| SWAY-02 adaptive render budget | DONE | `BuildBudget::admit`/`BuildBudget::record` timing (state/build_budget.rs:25,43) wired into the DRM paint loop (drm/mod.rs:927,947); earlier "fixed-work budget" rejection superseded; no measured gain claimed |
| SWAY-03 transactional window updates | DONE | Bounded geometry configure transaction: `GEOMETRY_ACK_TIMEOUT` (state/mod.rs:39), 150 ms deadline and expiry path; earlier "launch now" row superseded |
| SWAY-04 output-local callbacks | DONE | Commit + DRM lanes |
| SWAY-05 high-refresh input | DONE | Input lane + native X11 lane |
| SWAY-06 independent multi-monitor | DONE | DRM lane per-output dirty scope |
| SATELLITE-01 protocol forwarding | DONE | XWM lane |
| SATELLITE-02 property caching | DONE | XWM lane |
| SATELLITE-03 O(1) XID lookup | DONE | XWM lane managed_ids index |
| SATELLITE-04 rootless XWayland | DONE | Rootless surface lifecycle model: `note_lifecycle` (xwayland.rs:324), `lifecycle_transition` (658) and rootless lifecycle tests (1968); earlier "launch now" row superseded |
| SATELLITE-05 fractional scaling | DONE | XWM lane coordinate guard retained |
| SATELLITE-06 event loop/IPC | DONE | XWM + IPC lanes |
| SATELLITE-07 clipboard/aux protocols | DONE | XWM lane; compatibility preserved |
| 8.1 unified invalidation | DONE | Commit lane nine-kind Invalidation |
| 8.2 selection rectangle fast path | DONE | Desktop marquee + batched X11 strips |
| 8.3 global surface update | DONE | `CommitPixels` classification and `commit_changes_pixels` (handlers.rs:408) drive `CommitPixels`-gated refresh; earlier "launch now" row superseded |
| 8.4 desktop frame publication | DONE | Marquee + IPC lanes (serial suppression under review) |
| 8.5 blur/effects | DONE | Shell effect dependency caches; per-dimension evidence in LIVE-MATRIX.md |
| 8.6 smart damage cost model | DONE | `plan_damage_paint` call site (render-x11/src/app/render.rs:369) uses `choose_damage_strategy` (render-core/src/model/damage.rs:236); earlier "launch now" row superseded |
| 8.7 memory/allocation | DONE | Apps, IPC, UI doc, allocation lanes |
| 8.8 native X11 parity | DONE | wm-x11 caches and one-hit motion path; per-dimension evidence in LIVE-MATRIX.md |
| Whole-codebase scout | ACTIVE | Read-only |
| Visual regression | ACTIVE | Evidence only |
| Compatibility | DONE | Cached images only, no pulls |
| Independent reviewer | ACTIVE | Patch correctness review; 3 CONCERNs sent for repair |
| LOCK-01 lock render buffers/ribbons/wallpaper clone | DONE | Current-wave gates green; targeted assistant+lock+applications 314/314 (LIVE-MATRIX.md) |
| LOCK-02 lock event-driven input/tick | DONE | Current-wave gates green; targeted assistant+lock+applications 314/314 (LIVE-MATRIX.md) |
| SCAN-05 applications catalog/terminal cache | DONE | `cached_resolve_terminal` and cache guard (flamewm-applications/src/terminal.rs:200,273,351); earlier ACTIVE row superseded |
| SCAN-07 desktop layout persist coalescing | DONE | Coalesced persistence; per-dimension evidence in LIVE-MATRIX.md |
| SCAN-08 imageviewer header parse dedup | DONE | Header parse dedup; per-dimension evidence in LIVE-MATRIX.md |
| SCAN-09 remote-fs transport wake/buffer bounds | DONE | Bounded wake/buffer paths; per-dimension evidence in LIVE-MATRIX.md |
