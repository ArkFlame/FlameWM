# Nested-browser runtime gate — feasibility verdict (deferred)

Date: 2026-12-09. Read-only scout; no display, process or network state was touched.

Chromium is installed as a strict snap (`/snap/bin/chromium`, 158.0.8127.88) with
x11, desktop, home, network, opengl and wayland plugs connected. AppArmor bind-mounts
the host `/tmp/.X11-unix/` into the snap's private `/tmp`, so a private Xvfb/XWayland
socket would likely be visible. A bounded launch/window-mapping smoke is therefore a
**conditional GO**, requiring a new documented `x11-browser` scenario in
`scripts/perf/scoped-scenarios` (reusing its private Xvfb, nested winit, XWayland
readiness and PID cleanup) with `env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS
XDG_SESSION_TYPE=x11 DISPLAY=<nested> chromium --ozone-platform=x11 --user-data-dir=<snap-writable> ... about:blank`.

It is **DEFERRED**, with evidence, because:
- the snap network plug is connected, so "no network" cannot be enforced at socket
  level without altering live host state;
- `about:blank` yields a static surface — this proves launch/X11 mapping only, not
  active web-content rendering, damage or composition share;
- the existing `flamewm-terminal` client already evidences X11 mapping, damage,
  titlebar/EWMH and XWayland content copy, so a browser adds little for the measured
  gate and would require new harness code plus sandbox/userns fallback work.

Firefox is absent and installing it needs network/apt changes. Steam has no repo
harness and a host launch would disturb the live KWin session. A real logout would
end the live session. These gates remain BLOCKED by safety/environment, not capability.
