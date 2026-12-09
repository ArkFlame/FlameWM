# Live completion dimensions for the 0.2.14 performance campaign

Historical agent labels are not completion. Each feature is tracked by independent
dimensions. A blank/pending dimension is not verified. This file was updated by the
DOCUMENTATION CODER subagent from current conversation evidence (no source edits,
builds, docker, network or commits were performed for this update). **Historical
claims (earlier revision) are kept separate from fresh evidence below.** A `yes`
in Compiled / Unit tests / Integration tests records the current-wave whole-workspace
gate reruns, not a per-feature harness; wiring is cited separately in each evidence note.

## Status vocabulary

| Token | Meaning |
| --- | --- |
| `yes` | Verified by fresh evidence in the current wave. |
| `hist` | Passed on an earlier revision only; superseded, not fresh. |
| `recheck` | Was clean before the last wave; latest gate found and repaired regressions but has NOT been rerun (no current cells; all such gates were rerun this wave). |
| `partial` | Partially present; see evidence note. |
| `pending` | Not yet run / not verified in this wave. |
| `no` | Not present or not done. |
| `n/a` | Not applicable to this feature. |
| `blocked` | Cannot be verified here (hardware/environment) or produced on an unpatched artifact. |
| `rejected` | Rejected with recorded evidence. |

| Feature | Researched | Implemented | Wired | Compiled | Unit tests | Integration tests | Runtime | Benchmarked | Integrated | Blocked / rejected evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| JAY-01 Vulkan | yes (re-audit) | no | no | n/a | n/a | n/a | n/a | n/a | rejected | canonical REJECTED: pinned Smithay has no Vulkan renderer; `backend_vulkan` is only instance/allocator; ash absent from Cargo.lock/cache; workspace denies unsafe; GLES ideas adopted; FEATURE-MATRIX REOPENED row collapsed |
| JAY-02 damage batching | yes | yes | yes | yes | yes | yes | no | no | no | X11 strips batched; instancing exists in pinned Smithay GLES; current-wave gates passed (see Fresh evidence) |
| JAY-03 direct scanout | yes (reopened) | yes | yes | yes | yes | yes | blocked | no | no | per-output gate + counters; scanout feedback wired in drm/outputs.rs:477,560 and drm/resume.rs:132; hardware scanout proof unavailable (blocked); current-wave gates passed (see Fresh evidence) |
| JAY-04 multi-GPU | yes (reopened) | yes | yes | yes | yes | yes | blocked | no | no | wired: Drm `gpu`/`render_nodes`/`surface_signature` fields (drm/mod.rs:692,696,699), `render::multi_gpu::refresh` (791) and `offload_elements` (1355); prior "not wired" rejection superseded; hardware unverified; gate rerun passed |
| JAY-05 DMA-BUF | yes | yes | yes | yes | yes | yes | no | no | no | bounded cache + snapshot; scanout feedback wired via `install_scanout_feedback` (drm/outputs.rs:477,560) and `refresh_scanout_feedback` (drm/resume.rs:132); client hint uses `set_surface_feedback` (handlers.rs:155), not install_scanout_feedback; current-wave gates passed (see Fresh evidence) |
| JAY-06 explicit sync | yes (reopened) | yes | yes | yes | yes | yes | no | no | no | drm_syncobj hooks; global advertised via ensure_drm_syncobj (drm/mod.rs:805 -> `ensure_drm_syncobj` (state/mod.rs:1347)); implicit EGLFence authoritative; current-wave gates passed (see Fresh evidence) |
| JAY-07 cursor/colour | yes | yes | yes | yes | yes | yes | blocked | no | no | cursor-only dirty scoping; hardware cursor proof unavailable (blocked); current-wave gates passed (see Fresh evidence) |
| GAMESCOPE-01 zero-copy | yes | audited | n/a | n/a | n/a | n/a | no | no | no | no explicit readback in audited paths; full pipeline metrics pending |
| GAMESCOPE-02 async GPU | yes | partial | no | yes | yes | yes | no | no | no | bounded fences/pacing retained; Vulkan compute incompatible; current-wave gates passed (see Fresh evidence) |
| GAMESCOPE-03 overlays | yes (reopened) | yes | partial | yes | yes | yes | blocked | no | no | scanout flags + plane counters; atomic hardware proof unavailable (blocked); current-wave gates passed (see Fresh evidence) |
| GAMESCOPE-04 frame queue | yes | yes | yes | yes | yes | yes | no | no | no | bounded pacing/queue policy; current-wave gates passed (see Fresh evidence) |
| GAMESCOPE-05 VRR | yes (reopened) | yes | partial | yes | yes | yes | blocked | no | no | VRR capability/transition gate; no VRR monitor here (blocked); current-wave gates passed (see Fresh evidence) |
| GAMESCOPE-06 scaling | yes | audited | n/a | n/a | n/a | n/a | no | no | no | one-pass scaling already present in GlowRenderer path |
| GAMESCOPE-07 fullscreen fast path | yes (reopened) | yes | partial | yes | yes | yes | blocked | no | no | fullscreen eligibility/restored composition; hardware proof unavailable (blocked); current-wave gates passed (see Fresh evidence) |
| LABWC-01 retained scene | yes | yes | yes | yes | yes | yes | no | no | no | existing SceneCache reused; current-wave gates passed (see Fresh evidence) |
| LABWC-02 per-output damage | yes | yes | yes | yes | yes | yes | no | no | no | cursor scoping + invalidation; current-wave gates passed (see Fresh evidence) |
| LABWC-03 occlusion | yes | yes | yes | yes | yes | yes | no | no | no | existing occluded_windows path; current-wave gates passed (see Fresh evidence) |
| LABWC-04 idle/event-driven | yes | yes | yes | yes | yes | yes | no | no | no | IPC no-op dedup, commit classification; current-wave gates passed (see Fresh evidence) |
| LABWC-05 move/resize | yes | yes | yes | yes | yes | yes | no | no | no | native X11 cached edges + transactional resize; current-wave gates passed (see Fresh evidence) |
| LABWC-06 decoration cache | yes | yes | yes | yes | yes | yes | no | no | no | shell/text/icon caches; current-wave gates passed (see Fresh evidence) |
| LABWC-07 XWayland lifecycle | yes | yes | yes | yes | yes | yes | no | no | no | event-driven watchers; idempotent map/unmap; current-wave gates passed (see Fresh evidence) |
| LABWC-08 pointer hit test | yes | yes | yes | yes | yes | yes | no | no | no | generation-keyed hit cache; current-wave gates passed (see Fresh evidence) |
| SWAY-01 deadline scheduling | yes | yes | yes | yes | yes | yes | no | no | no | vblank anchor; current-wave gates passed (see Fresh evidence) |
| SWAY-02 adaptive budget | yes | yes | yes | yes | yes | yes | no | no | no | canonical status is DONE in FEATURE-MATRIX.md: `BuildBudget::admit`/`BuildBudget::record` timing (state/build_budget.rs:25,43) wired at drm/mod.rs:927,947; prior "fixed-work" rejection and "reopened/not wired" row superseded; no measured gain claimed |
| SWAY-03 transactional updates | yes | yes | yes | yes | yes | yes | no | no | no | bounded 150ms configure transaction; current-wave gates passed (see Fresh evidence) |
| SWAY-04 output-local callbacks | yes | yes | yes | yes | yes | yes | no | no | no | commit + DRM lanes; current-wave gates passed (see Fresh evidence) |
| SWAY-05 high-refresh input | yes | yes | yes | yes | yes | yes | no | no | no | input coalescing; current-wave gates passed (see Fresh evidence) |
| SWAY-06 independent outputs | yes | yes | yes | yes | yes | yes | no | no | no | per-output dirty scope; current-wave gates passed (see Fresh evidence) |
| SATELLITE-01..07 | yes | yes | yes | yes | yes | yes | no | no | no | XWM caches/index/lifecycle; IPC event-driven; current-wave gates passed (see Fresh evidence) |
| 8.1 unified invalidation | yes | yes | yes | yes | yes | yes | no | no | no | nine-kind Invalidation; current-wave gates passed (see Fresh evidence) |
| 8.2 selection fast path | yes | yes | yes | yes | yes | yes | no | no | no | matched marquee comparison shows no defensible gain; the earlier 16.1%/83.5% split came from staged 0.2.13 binaries, not a patched binary — not a valid positive benchmark; current-wave gates passed (see Fresh evidence) |
| 8.3 global surface updates | yes | yes | yes | yes | yes | yes | no | no | no | CommitPixels + mirror refresh; current-wave gates passed (see Fresh evidence) |
| 8.4 desktop-frame publication | yes | yes | yes | yes | yes | yes | no | no | no | serial suppression reviewed: no live consumer of serial word; current-wave gates passed (see Fresh evidence) |
| 8.5 blur/effects | yes | yes | yes | yes | yes | yes | no | no | no | shell effect dependency caches; current-wave gates passed (see Fresh evidence) |
| 8.6 damage cost model | yes | yes | yes | yes | yes | yes | no | no | no | six-way strategy helper called from X11 strips; current-wave gates passed (see Fresh evidence) |
| 8.7 memory/allocation | yes | yes | yes | yes | yes | yes | no | no | no | multiple lanes; current-wave gates passed (see Fresh evidence) |
| 8.8 native X11 parity | yes | yes | yes | yes | yes | yes | no | no | no | wm-x11 caches/one-hit motion; current-wave gates passed (see Fresh evidence) |
| LOCK-01/02 | yes | yes | yes | yes | yes (314/314) | yes | no | no | no | targeted `assistant+lock+applications` tests 314/314 passed after fixes; current-wave gates passed (see Fresh evidence) |
| SCAN-05/07/08/09 | yes | yes | yes | yes | yes | yes | no | no | no | caches, persistence, header parse, remote-fs bounds; current-wave gates passed (see Fresh evidence) |
| STALE-REPAINT defect | yes | yes | yes | yes | yes | yes | no | no | no | exposure restore now requires region_base_valid; current-wave gates passed (see Fresh evidence) |

## Fresh evidence (current wave)

- **Compile gate.** Both `cargo check` configurations pass on the current revision. The
  earlier `paint_region`/`terminal` regressions were repaired and the gate was rerun,
  so no Compiled cell remains `recheck`.
- **Workspace tests.** Full workspace test run passed: **182 suites / 7454 tests**.
  Targeted `assistant+lock+applications` tests also passed **314/314** (LOCK-01/02).
- **Non-Cargo gates.** All non-Cargo gates pass in this wave; they are not re-cited as
  historical-only evidence.
- **Wiring, not proof.** JAY-04 multi-GPU is wired (Drm fields drm/mod.rs:692,696,699;
  `render::multi_gpu::refresh` 791; `offload_elements` 1355);
  scanout feedback is wired via `install_scanout_feedback` (drm/outputs.rs:477,560)
  and `refresh_scanout_feedback` (drm/resume.rs:132); the client hint path calls
  `set_surface_feedback` (handlers.rs:155), not `install_scanout_feedback`;
  `drm_syncobj` is globally advertised at drm/mod.rs:805 via `ensure_drm_syncobj`
  (state/mod.rs:1347); adaptive timing is wired via `BuildBudget::admit`/`record`
  (state/build_budget.rs:25,43; drm/mod.rs:927,947). These are static call-site facts,
  not fresh runtime, benchmark or hardware evidence.
- **Benchmark harness.** The matched marquee comparison shows **no defensible gain**.
  The earlier 16.1%/83.5% render/wait split came from staged 0.2.13 binaries, not a
  patched binary, so it is not valid positive benchmark evidence.

## Historical claims (earlier revision — superseded, not fresh)

- `session-handoff` **56/56** passed.
- Wayland matrix **150/150** passed.
- Package dependencies **12/12** passed.

These three counts passed on the earlier revision and are retained for history only;
they are superseded by the current-wave workspace and non-Cargo gate runs above and must
not be quoted as the only integration evidence.

## Unverified scenarios

Runtime proof is unavailable here: **VRR**, **direct scanout**, **multi-GPU**,
**Firefox**, **Steam**, and **logout**, plus live-session behavior. These remain
`blocked` / unverified and must not be read as passing; the matched marquee shows no
defensible gain.

## Next gates

1. Obtain hardware/runtime evidence for VRR, scanout, multi-GPU, Firefox, Steam and
   logout before flipping any Runtime/Integrated cell to `yes`.
2. Run a patched-binary marquee comparison that shows a defensible gain before claiming
   Benchmarked `yes`; the matched comparison currently shows none.
3. Keep re-running the two cargo check configs, the full workspace suite and the
   non-Cargo gates after any further source change; wiring edits alone do not count.
