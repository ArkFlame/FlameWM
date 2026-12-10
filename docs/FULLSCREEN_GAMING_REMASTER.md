# FlameWM fullscreen / gaming / input / Alt+Tab remaster (P0 campaign)

Authoritative user report (real machine): Team Fortress 2 low-res fullscreen shows as a small borderless
rectangle at the top-left; clicks land offset (often slightly above target); Meta+drag turns it into a normal
window that fits; Alt+Tab shows no previews/indicator over the game. Startup and FPS are good: preserve them.
Do not blame TF2 without a controlled comparison; do not force borderless/OR windows fullscreen; do not
change game settings; do not throttle input.

## Rules for every worker
- Verify live HEAD and current code first; older snapshot line numbers are hints only.
- No cargo/fmt/clippy/test/build (one Cargo owner = the lead). No python, no sleep polling.
- Read with `sed -n 'A,Bp' f | cut -c1-140`; bound shell output.
- Own your files; for shared files write exact hunks to docs/fusion/hunks/<task>.md.
- Record upstream evidence (repo, revision, file, symbol) in your report; use `.vendor` (KWin, gamescope,
  Hyprland, smithay-master, xwayland-satellite, cosmic-epoch, sway, wlroots, icewm-master, xfwm4-master, jay).
- Write regression tests, self-review twice, report under 10 lines: files, behavior, tests, unverified.

## Canonical design
- One typed presentation mapping per (surface, output, generation): spaces = buffer px, surface-local logical,
  X client/root units, global logical, output-local logical, output physical px. One forward map (render, cursor,
  damage, capture, popups, planes) and its exact inverse (pick, motion/button/axis, confinement, warps).
  Honor committed wp_viewport src/dst, buffer scale/transform, subsurface offsets, window geometry; never
  double-scale when XWayland already emulates resolution with a viewport.
- Relative/raw pointer is a separate stream: not remapped, not accelerated twice, never throttled.
- Policy: normal window keeps its size; fullscreen/borderless-fullscreen covers the chosen output at desktop mode
  (no modeset), one scaling stage, aspect policy stretch/fit/integer; XWayland emulated exclusive keeps desktop
  mode; true temporary mode switch only on supported native paths with per-output owner/generation, atomic
  test+commit, rollback, restore on focus loss/Alt+Tab/minimize/exit/crash/VT/hotplug; never overwrite user changes.
- Override-redirect: classify by explicit intent; menus/tooltips/launchers are never forced fullscreen.
- Alt+Tab: title/icon/highlight immediately, previews async and bounded, above fullscreen on the right output,
  direct scanout falls back to composition and returns; no capture/lock leaks; reuse existing switcher.

## Task table (G01-G40)
G01 TF2 session evidence + protocol trace fixture | G02 X11 initial EWMH fullscreen/map ordering | G03 OR
classification, transient ownership | G04 XWayland RandR/VidMode emulation + viewport | G05 native Wayland
requested output + configure/ack | G06 canonical typed presentation transform | G07 SurfaceView/buffer/viewport/
subsurface | G08 managed render elements per-output | G09 picking inverse + popups | G10 seat abs motion/button/axis
+ implicit grab | G11 relative pointer semantics | G12 lock/confine/hints/warps | G13 cursor geometry/hotspot |
G14 stationary hover refresh | G15 fullscreen model transitions/restore | G16 auto policy + aspect options |
G17 X11 RandR baseline/lease/focus restore | G18 root framebuffer/CRTC restore ordering | G19 DRM mode
transaction | G20 per-output ownership/spanning | G21 hotplug/suspend/VT recovery | G22 scene stacking/panel
suppression | G23 X11 shortcut/grab switcher parity | G24 Wayland Alt+Tab shortcut/modifiers/grab | G25 switcher
state/IPC wakeups | G26 shell switcher immediate feedback | G27 async bounded thumbnails | G28 direct scanout
transition for switcher | G29 focus loss/return no needless modeset | G30 fullscreen damage/buffer age | G31 GPU
scaling/plane eligibility | G32 dmabuf/explicit sync/queue bounds | G33 low-end CPU hot paths | G34 native X11
grid client | G35 XWayland emulated-res grid client | G36 native Wayland grid fixture | G37 frame sequence + input
oracle | G38 matched FPS/latency/CPU/PSS harness | G39 privacy/lock/grab/lifetime review | G40 duplication audit.

## Registry
See docs/FULLSCREEN_REGISTRY.md (task id, owner agent, files, state, review, validation).
