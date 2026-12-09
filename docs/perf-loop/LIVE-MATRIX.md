# Live completion dimensions for the 0.2.14 performance campaign

Historical agent labels are not completion. Each feature is tracked by independent
dimensions. A blank/pending dimension is not verified. This file was updated by the
DOCUMENTATION CODER subagent from current conversation evidence (no source edits,
builds, docker, network or commits were performed for this update). **Historical
claims (earlier revision) are kept separate from fresh evidence below.**

## Status vocabulary

| Token | Meaning |
| --- | --- |
| `yes` | Verified by fresh evidence in the current wave. |
| `hist` | Passed on an earlier revision only; superseded, not fresh. |
| `recheck` | Was clean before the last wave; latest gate found and repaired regressions but has NOT been rerun. |
| `partial` | Partially present; see evidence note. |
| `pending` | Not yet run / not verified in this wave. |
| `no` | Not present or not done. |
| `n/a` | Not applicable to this feature. |
| `blocked` | Cannot be verified here (hardware/environment) or produced on an unpatched artifact. |
| `rejected` | Rejected with recorded evidence. |

| Feature | Researched | Implemented | Wired | Compiled | Unit tests | Integration tests | Runtime | Benchmarked | Integrated | Blocked / rejected evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| JAY-01 Vulkan | yes (re-audit) | no | no | n/a | n/a | n/a | n/a | n/a | rejected | rejected: pinned Smithay has no Vulkan renderer; `backend_vulkan` is only instance/allocator; ash absent from Cargo.lock/cache; workspace denies unsafe; GLES ideas adopted |
| JAY-02 damage batching | yes | yes | yes | recheck | pending | pending | no | no | no | X11 strips batched; instancing exists in pinned Smithay GLES; compile clean pre-wave (hist), rerun pending |
| JAY-03 direct scanout | yes (reopened) | yes | yes | recheck | pending | pending | blocked | no | no | per-output gate + counters; hardware scanout proof unavailable (blocked); compile rerun pending |
| JAY-04 multi-GPU | yes (reopened) | yes | partial | recheck | pending | pending | blocked | no | no | GpuCaps + GpuPool added; Drm field/use not yet wired; DRM/multi-GPU compile errors were the same `paint_region`/`terminal` regressions, repaired, rerun pending; hardware unverified |
| JAY-05 DMA-BUF | yes | yes | partial | recheck | pending | pending | no | no | no | bounded cache + snapshot; handler feedback call wired; scanout feedback wiring outstanding; compile rerun pending |
| JAY-06 explicit sync | yes (reopened) | yes | partial | recheck | pending | pending | no | no | no | drm_syncobj hooks; global not advertised; implicit EGLFence authoritative; compile rerun pending |
| JAY-07 cursor/colour | yes | yes | yes | recheck | pending | pending | blocked | no | no | cursor-only dirty scoping; hardware cursor proof unavailable (blocked); compile rerun pending |
| GAMESCOPE-01 zero-copy | yes | audited | n/a | n/a | n/a | n/a | no | no | no | no explicit readback in audited paths; full pipeline metrics pending |
| GAMESCOPE-02 async GPU | yes | partial | no | recheck | pending | pending | no | no | no | bounded fences/pacing retained; Vulkan compute incompatible; compile rerun pending |
| GAMESCOPE-03 overlays | yes (reopened) | yes | partial | recheck | pending | pending | blocked | no | no | scanout flags + plane counters; atomic hardware proof unavailable (blocked); compile rerun pending |
| GAMESCOPE-04 frame queue | yes | yes | yes | recheck | pending | pending | no | no | no | bounded pacing/queue policy; compile rerun pending |
| GAMESCOPE-05 VRR | yes (reopened) | yes | partial | recheck | pending | pending | blocked | no | no | VRR capability/transition gate; no VRR monitor here (blocked); compile rerun pending |
| GAMESCOPE-06 scaling | yes | audited | n/a | n/a | n/a | n/a | no | no | no | one-pass scaling already present in GlowRenderer path |
| GAMESCOPE-07 fullscreen fast path | yes (reopened) | yes | partial | recheck | pending | pending | blocked | no | no | fullscreen eligibility/restored composition; hardware proof unavailable (blocked); compile rerun pending |
| LABWC-01 retained scene | yes | yes | yes | recheck | pending | pending | no | no | no | existing SceneCache reused; compile rerun pending |
| LABWC-02 per-output damage | yes | yes | yes | recheck | pending | pending | no | no | no | cursor scoping + invalidation; compile rerun pending |
| LABWC-03 occlusion | yes | yes | yes | recheck | pending | pending | no | no | no | existing occluded_windows path; compile rerun pending |
| LABWC-04 idle/event-driven | yes | yes | yes | recheck | pending | pending | no | no | no | IPC no-op dedup, commit classification; compile rerun pending |
| LABWC-05 move/resize | yes | yes | yes | recheck | pending | pending | no | no | no | native X11 cached edges + transactional resize; compile rerun pending |
| LABWC-06 decoration cache | yes | yes | yes | recheck | pending | pending | no | no | no | shell/text/icon caches; compile rerun pending |
| LABWC-07 XWayland lifecycle | yes | yes | yes | recheck | pending | pending | no | no | no | event-driven watchers; idempotent map/unmap; compile rerun pending |
| LABWC-08 pointer hit test | yes | yes | yes | recheck | pending | pending | no | no | no | generation-keyed hit cache; compile rerun pending |
| SWAY-01 deadline scheduling | yes | yes | yes | recheck | pending | pending | no | no | no | vblank anchor; compile rerun pending |
| SWAY-02 adaptive budget | yes | reopened | no | pending | pending | pending | no | no | no | existing BuildBudget is fixed-work; adaptive deadline not yet wired |
| SWAY-03 transactional updates | yes | yes | yes | recheck | pending | pending | no | no | no | bounded 150ms configure transaction; compile rerun pending |
| SWAY-04 output-local callbacks | yes | yes | yes | recheck | pending | pending | no | no | no | commit + DRM lanes; compile rerun pending |
| SWAY-05 high-refresh input | yes | yes | yes | recheck | pending | pending | no | no | no | input coalescing; compile rerun pending |
| SWAY-06 independent outputs | yes | yes | yes | recheck | pending | pending | no | no | no | per-output dirty scope; compile rerun pending |
| SATELLITE-01..07 | yes | yes | yes | recheck | pending | pending | no | no | no | XWM caches/index/lifecycle; IPC event-driven; compile rerun pending |
| 8.1 unified invalidation | yes | yes | yes | recheck | pending | pending | no | no | no | nine-kind Invalidation; compile rerun pending |
| 8.2 selection fast path | yes | yes | yes | recheck | pending | pending | no | blocked | no | marquee harness drives a 1s XTest workload with tick-aligned PID capture; reports render 16.1% / wait 83.5% on staged 0.2.13 binaries, NOT a patched binary — not a valid feature benchmark; compile rerun pending |
| 8.3 global surface updates | yes | yes | yes | recheck | pending | pending | no | no | no | CommitPixels + mirror refresh; compile rerun pending |
| 8.4 desktop-frame publication | yes | yes | yes | recheck | pending | pending | no | no | no | serial suppression reviewed: no live consumer of serial word; compile rerun pending |
| 8.5 blur/effects | yes | yes | yes | recheck | pending | pending | no | no | no | shell effect dependency caches; compile rerun pending |
| 8.6 damage cost model | yes | yes | yes | recheck | pending | pending | no | no | no | six-way strategy helper called from X11 strips; compile rerun pending |
| 8.7 memory/allocation | yes | yes | yes | recheck | pending | pending | no | no | no | multiple lanes; compile rerun pending |
| 8.8 native X11 parity | yes | yes | yes | recheck | pending | pending | no | no | no | wm-x11 caches/one-hit motion; compile rerun pending |
| LOCK-01/02 | yes | yes | yes | recheck | yes (314/314) | pending | no | no | no | targeted `assistant+lock+applications` tests 314/314 passed after fixes; compile rerun pending |
| SCAN-05/07/08/09 | yes | yes | yes | recheck | pending | pending | no | no | no | caches, persistence, header parse, remote-fs bounds; compile rerun pending |
| STALE-REPAINT defect | yes | yes | yes | recheck | pending | pending | no | no | no | exposure restore now requires region_base_valid; compile rerun pending |

## Fresh evidence (current wave)

- **Compile gate.** Default `cargo check` was clean **before** the last wave (historical).
  The latest integrated gate found and repaired **2 compile regressions** — `paint_region`
  and `terminal` — but the gate has **NOT been rerun**. Every `recheck` cell above means
  clean earlier, regressions repaired, rerun pending; none is a fresh compile pass.
- **DRM + multi-GPU check.** Its compile errors were from those same two files
  (`paint_region`, `terminal`); those regressions were repaired, but this check was also
  not rerun. JAY-04 therefore stays `recheck` and hardware-unverified.
- **Unit tests.** Targeted `assistant+lock+applications` tests passed **314/314** after
  the fixes. Recorded fresh under LOCK-01/02.
- **Benchmark harness.** The 8.2 screenshot-marquee harness now drives a **1s XTest
  workload** with tick-aligned PID capture and reports **render 16.1% / wait 83.5%** —
  but on **staged 0.2.13 binaries, not a patched binary**, so it is not valid benchmark
  evidence for the current feature (kept `blocked` in Benchmarked).

## Historical claims (earlier revision — superseded, not fresh)

- `session-handoff` **56/56** passed.
- Wayland matrix **150/150** passed.
- Package dependencies **12/12** passed.

These three suites passed on the earlier revision, before the last wave. They are
cross-cutting integration gates and are **not** fresh evidence for the current revision;
the integration-test column above remains `pending` where no fresh run exists.

## Unverified scenarios

Hardware-dependent behavior has no fresh runtime proof available here: **VRR**,
**direct scanout**, **multi-GPU**, **Firefox**, **Steam**, and **logout**. These remain
`blocked` (Runtime) / unverified and must not be read as passing.

## Next gates

1. Rerun default `cargo check` and the integrated gate; confirm the `paint_region` and
   `terminal` repairs are clean (clears every `recheck`).
2. Rerun the DRM + multi-GPU compile check after those repairs.
3. Rerun unit + integration suites on the current revision, including `session-handoff`,
   wayland matrix, package deps and the 314 targeted tests.
4. Rebuild a **patched** binary and re-run the 1s marquee benchmark (the 16.1%/83.5%
   figure is from staged 0.2.13 binaries only).
5. Obtain hardware/runtime evidence for VRR, scanout, multi-GPU, Firefox, Steam and
   logout before flipping any Runtime/Integrated cell to `yes`.
