# V10 queue and checkpoint (V0.0.10; next handoff V0.0.11)

Directive (user, 2026-12-10, durable): NATIVE Claude Code agents only, forever (no OpenCode MCP/Sol/wrappers, not even after quota reset). Target 100 concurrent native workers or actual capacity; refill on every event before status/wait; keep 200+ candidates (V10-01..50, H01..H16, V9-01..60, V9-E001..E200 seeds from the V9 handoff). One writer per path; integrator owns shared files (drm/mod.rs, state, handlers, manifests). Workers run no cargo/fmt/git; one Cargo owner validates immutable snapshots (CARGO_BUILD_JOBS=2-3). Never remove the lock grab/stacking safety timer. No claim from tests alone; separate code / tested / hardware-verified. Package next unused .deb (0.2.39+) at a verified milestone; copy to /run/media/linsaftw/KINGSTON/ if mounted. Cleanup: project-owned generated artifacts only, measured bytes, never .vendor/dist/stage/baselines/offline cache.

## Source identity
Base efbcc97cc (0.2.38). Dirty, uncommitted V9 cohort. Gates so far: wm-wayland --features drm 1508 passed (after DRM integrator); terminal/shell/settings/integrations/screenshot/lock gate and remaining crates gate re-run in progress (a combined --no-fail-fast gate is the authority).

## Active native agents (wave 1, V10)
process/disk audit (read-only); explorer visible-first metadata; taskbar identity recovery; notification decode recovery; screenshot pipeline recovery; finder index recovery; image viewer; lock saver deadline (keeps safety net); EDID + backend_probe modules; DRM integrator (in-fence, real cursor plane); portal lock revoke/PipeWire owner; session/systemd hooks; X11 coalescing + resize pacing; Steam/polkit + task manager; render-core/ui-document caches; vendor gaming scout.

## Statuses
- ALREADY-IMPLEMENTED (code, tested in isolation, hardware-unverified): fence watch + hung guard, scanout hold removal, render budget, vrr.rs/flip_ts.rs registered, cursor snapshot routing, commit_errno, failed_scanout, DPMS hunks, relative-motion timer, ring/rubber cost, hover re-test, switcher prune, Properties row (explorer, desktop, start menu), Extract here, terminal damage + fairness + buffer reuse, clipboard nonblocking + probe, locale parsing.
- BLOCKED-EXTERNAL: none. RUNTIME-UNVERIFIED: everything involving KMS, games, packages.
- Rejected edit: lock safety net removal (reverted).
- Weather flake: root cause unproven, hygiene fixed.

## Next dispatch
V10-06 (retain pending GPU frame), V10-09/10/14/15/16/17/18 (render stages, VRR range, feedback, DPMS, multi-GPU, Vulkan) via the DRM integrator in sequence; V10-19 fullscreen CPU profiling scout; V10-47/48 dead code and dependency scouts; H05/V10-21 Jedi unlock; V10-27 terminal focus/Alt+F4; V10-33/34 settings probes; V10-39 shell snapshots; V10-45 reconnect fd plateau.

## Scout results (2026-12-10)
Vendor gaming ranking (licenses: reimplement KWin GPL-2.0+/jay,cosmic GPL-3 mechanisms, port gamescope/wlroots/smithay BSD/MIT): 1 wire drm/pacing.rs (KWin render journal, ported but dead_code); 2 commit safety-margin feedback (absent); 3 gamescope VRR flip readiness/wake offset (absent); 4 present-target resolution (absent); 5 wp_commit_timing -> frame scheduling (absent); 6 VRR allowed-delay batching; 7 explicit 3-tier scanout downgrade ladder; 8 async tearing flip with test/sync fallback (tearing.rs policy unused by DRM); 9 cosmic VRR zero-wait + forced requeue; 10 cross-GPU scanout rejection check.
Fullscreen CPU scout ranking: (1) callback-only paints do full render+flip; (2) backdrop capture under opaque fullscreen; (3) fast-path gates (overlays/scrub) force full scene; (4) fence two-pass + 2s guard timer per frame; (5) scanout veto per paint; (6) feedback/callback bookkeeping; (8) per-commit handler cost + ping_drm; (9) explicit-sync blocker per commit; (10) stall watchdog timer per flip. Cursor element cache rejected (smithay elements not Clone).
Open: wire pacing.rs, tearing, commit-timing (all drm/ integrator, sequenced after DRM integrator 2). Golden regen: FLAMEWM_LAYOUT_UPDATE=1 cargo test -p flamewm-render-core --test layout_snapshot (Cargo owner). Portal Start needs Answer::Started + portal.rs wiring (unowned).

## Dead-code scout (2026-12-10)
Candidates: 1 imageviewer unused dep imagesize; 2 drm/pacing.rs unwired; 3-5 crates flamewm-gpu-backend/pipewire/vulkan-sys with zero dependents (staged); 6 cursor_plane test-only helpers; 7 SurfaceRuntime::apply_scroll_delta/set_scroll_offset no callers (+ map_or bug: offset=delta); 8 find_in_path dup probe.rs vs flamewm-api paths.rs; 9 wheel step dup (48 vs 24); 10 rect union/intersect ~8 copies; 11 clamp_inside dup; 12 XDG state home 9 sites; 15 duplicate dep majors (rustix, calloop, x11rb via smithay winit).

## USER DELIVERY ORDER (2026-12-10, genuine user message)
When a good build exists: bump to 0.2.39, build the .deb, copy to /run/media/linsaftw/KINGSTON/, and upload it to a GitHub release marked latest. "Good build" = green gates (inner exits parsed), fmt, packaged hash/version verified. Release only from committed+pushed verified tree.

## DELIVERED 2026-12-10
Commits b4a00ac80 (V10 cohort), version 0.2.39, a357d323a (arch guard). Tests 9152/0. .deb sha256 54a06bd686d4881f63de8e61867ff287b6e7031309a838d0bcd7b5da62e7548a on KINGSTON and GitHub release v0.2.39 (latest). Next (V0.0.11): cursor-plane framebuffer + atomic commit, wire drm/pacing.rs, tearing, commit-timing, ping_drm coalescing hook (drm/init.rs), imageviewer viewport decode, golden scope review, hardware measurements.
