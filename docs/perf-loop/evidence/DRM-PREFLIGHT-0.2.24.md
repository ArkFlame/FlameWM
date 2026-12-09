# Read-only DRM runtime preflight — v0.2.24

Date: 2026-12-09. Command: `.target/release/flamewm-wayland --capabilities` and
`.target/release/flamewm-wayland --probe` (flag-only / read-only; opened card nodes
O_RDWR non-master and closed them; no logind TakeControl, no DRM master, no VT switch,
no KMS change). The live KWin session on `wayland-0` / `:0` was untouched.

## Observed (exact output highlights)

- `flamewm-capabilities=1`, `drm_compiled=true`, `backend=native`.
- logind session `4`, type `wayland`, class `user`, **active**, seat0, VTNr 2 —
  the probe notes a native start *could* TakeControl and TakeDevice.
- 2 DRM card nodes (`card0` nvidia, `card1` i915), both opened O_RDWR non-master.
- 2 DRM render nodes, directly openable.
- Connected connectors: `card1-eDP-1` (1920x1080), `card1-HDMI-A-1` (1360x768);
  `card0-DP-1` disconnected.
- EGL / GLESv2 / GBM / libdrm / libinput / libudev all present in the loader cache;
  XWayland present. libseat absent (not required with logind).

## Interpretation and gate status

Hardware and driver prerequisites for native DRM, multi-GPU offload, scanout and VRR
are **present** on this machine. This is runtime *preflight* evidence only: it does
not prove VRR use, direct scanout, overlay planes, explicit sync or multi-GPU
presentation in a running FlameWM DRM session.

Those runtime gates remain **BLOCKED by safety, not by capability**: taking the
console would require logind TakeControl, DRM master and a VT switch, which would
disrupt the user's active KWin session. Firefox is not installed (no network/apt
changes permitted), and a real logout would end the live session. No claim is
flipped to verified from this preflight.

Safe substitutes already exercised: the private-Xvfb nested winit + XTest marquee
harness, session-handoff/recovery/watchdog stub tests, and pure logic tests for
VRR eligibility, scanout precheck and multi-GPU pool topology.
