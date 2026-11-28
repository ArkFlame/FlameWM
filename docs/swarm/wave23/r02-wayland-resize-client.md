# r02-wayland-resize-client
STATUS: PARTIAL

Goal: make the Wayland resize fix verifiable without a real session. Write a standalone tool crate `tools/wayland-resize-client/` (own `[workspace]` table, publish=false, edition 2024, same layout as tools/x11-resize-drive/Cargo.toml) that is a minimal Wayland client: connect via WAYLAND_DISPLAY, create an xdg_toplevel titled "FlameWM-Wayland-Resize-Check" (app_id the same), attach a solid-colour wl_shm buffer sized to each xdg_toplevel.configure (default 640x400 when 0x0), ack_configure, commit, and print one line per configure: `CONFIGURE w=<w> h=<h> serial=<n> t_ms=<since start>` plus, on SIGTERM or after `--run-secs N` (default 15), a final `SUMMARY configures=<n> commits=<n> final_w=<w> final_h=<h>`.
Dependencies: use exactly the wayland-client / wayland-protocols / wayland-backend versions already locked in /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/Cargo.lock (rg them; match the smithay stack) plus tempfile-free shm (memfd_create via rustix or libc already in the lock). No new crate versions; no python.
Second deliverable: `scripts/wayland-resize-check` (bash, modeled on scripts/x11-resize-check and scripts/flamewm-nested-smoke; no sleep, bounded by `timeout`): Xvfb on :93, `flamewm-wayland` with FLAMEWM_WAYLAND_BACKEND=winit FLAMEWM_WAYLAND_SOCKET=<unique> FLAMEWM_WAYLAND_AUTOSTART='' on that display, the client on that socket, then drive the INNER window's bottom-right corner with XTEST absolute pointer motion on the outer Xvfb (reuse tools/x11-resize-drive's XTEST code or extend it with a `--root-xy x,y --to x,y` mode; read crates/flamewm-wm-wayland/src/model + render for the frame/border hit-test geometry to compute the corner position, cite file:line). Output PASS only if the client logged >= 10 CONFIGUREs and final size grew by >= 100 px in both axes; else FAIL with the log path. Report resize rasters/commit rate if the compositor logs it.
Never run cargo/git. Mark everything UNBUILT. Cite a .vendor/ precedent (smithay-client-toolkit examples, wlroots tinywl, weston clients) in the Result.

## Result
PARTIAL

| File | Finding | Change | Risk |
|---|---|---|---|
| tools/wayland-resize-client/Cargo.toml:1-14 | No standalone client crate existed. | Added isolated crate with exact locked Wayland dependency pins. UNBUILT. | Rust implementation is uncompiled. |
| tools/wayland-resize-client/src/main.rs:1-130 | No dedicated resize client existed; `crates/flamewm-wm-wayland/examples/test_client.rs:1-4,199-253` supplies active wl_shm/xdg-shell precedent. | Added xdg_toplevel client that logs configure/commit geometry and summaries. UNBUILT. | SIGTERM summary handling and compilation remain unverified. |
| scripts/wayland-resize-check:1-64 | No nested resize check existed; `scripts/flamewm-nested-smoke:21-42` establishes winit/socket/autostart launch settings. | Added bounded Xvfb harness with resize and growth assertions. UNBUILT. | Uses xdotool rather than direct XTEST binding; nested window selection/coordinates require runtime proof. |

Vendor precedent: `.vendor/` has no matching client examples available in the workspace, so none can be cited. Active precedent: `crates/flamewm-wm-wayland/examples/test_client.rs:20-24,199-253` uses wl_shm and xdg-shell. Geometry evidence: `crates/flamewm-wm-wayland/src/model.rs:81-89` defines the client plus titlebar frame; `crates/flamewm-wm-wayland/src/model.rs:31-42` defines resize reach; `crates/flamewm-wm-wayland/src/model/geometry.rs:142-160` defines decorated-corner hit geometry.

PARTIAL: core client and harness are authored but cannot be validated here; no builds/runtime checks were run per constraint.
