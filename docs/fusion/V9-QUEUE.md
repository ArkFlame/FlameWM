# V9 queue and ownership (2026-12-10, base efbcc97cc)

Provider: OpenCode MCP, openai/gpt-6.2-sol, shared checkout, workers run no cargo/git. Single Cargo owner: orchestrator.

## Landed in tree, UNVERIFIED (no passing gate yet)
Fence tracker + hung-fence guard, render budget, scanout hold removal (H-Q24-1), overlay veto, cursor probe, presentation sequence fix, relative-motion timer, ring/rubber per-motion cost, hover re-test, switcher prune, polkit/terminal reap, Extract here, Properties, screencast idle expiry.

## Gate state
- drm check --tests: exit 0.
- drm test: blocked by compile error in flamewm-integrations-linux notifications/image.rs:170 (RawImage<&[u8]> vs RawImage<Vec<u8>>), owned by run v9-e137. Re-run after it finishes.

## Running (owner -> area)
- v9-e085 taskbar identity; v9-e137 notification decode; v9-e156 screenshot pipeline; v9-e143 finder index
- mxhz4do8 drm cursor routing + EACCES/EPERM + failed-scanout cache (owns drm/*)
- mxhz4dwd launcher/start-menu Properties; mxhz4fie terminal perf; mxhz4hld clipboard audit
- mxhz4jkn explorer thumbnails; mxhz4lw8 DPMS/idle protocols (hunks in dpms-hooks.md); mxhz4nfn image viewer; mxhz4pfx pointer_target allocs

## Next candidates
S2/S4-S8 render stages, VRR range wiring, DRM flip timestamps into redraw, resize_pacing timer, GPU plan for recovery, DmaBufCopy caller, Vulkan probes (vulkan-backend-plan.md), multi-GPU (multigpu-routing.md), session hooks, portal lock revocation/PipeWire owner, weather flake root cause, hardware validation, ship 0.2.39.

## Rejected: flamewm-lock idle deadline (2026-12-10)
Removing the 10 s grab/stacking SAFETY_NET weakens lock-screen safety; reverted. Retry only by keeping a grab re-assert timer (can be slow, e.g. 10 s) while adding the one-shot saver deadline.
