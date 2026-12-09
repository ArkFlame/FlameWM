# Nested winit runtime evidence — v0.2.25

Date: 2026-12-09. Command:
`FLAMEWM_WAYLAND_BIN=$PWD/.target/release/flamewm-wayland scripts/flamewm-nested-smoke`
(10 s bounded run, unique Wayland socket, `FLAMEWM_WAYLAND_AUTOSTART` empty, log under
`~/.cache/flamewm`). The live KWin session on `wayland-0` / `:0` was not touched.

Result: `SMOKE_EXIT=0`, `FLAMEWM-NESTED: PASS survived 10s without an early exit`.

A second bounded run exercised a live client under the same private Xvfb + nested
winit + private XWayland stack:
`FLAMEWM_BIN_DIR=.target/stage/flamewm-0.2.25/usr/bin scripts/perf/scoped-scenarios --scenario x11-content --samples 1 --out .agents/runtime/perf/x11-content-0225`
with `flamewm-terminal -e terminal-pty-feed` as the client. Exit 0; compositor
`wmwayland.dispatch.render share=0.7`. Evidence: that output directory.

These are real nested-compositor runtime checks under the live desktop, but they do
not exercise DRM/KMS, VRR, scanout, multi-GPU presentation, Firefox/Steam or logout.
Those gates remain evidence-based BLOCKED; see `DRM-PREFLIGHT-0.2.24.md` and
`DISCOVERY-WAVE-0.2.24.md`.
