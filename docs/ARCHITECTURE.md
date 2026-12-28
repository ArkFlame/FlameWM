# FlameWM Architecture

## 1. Product boundary

FlameWM is now an independent Rust desktop with two sessions: the X11 window manager, which is the
default, and a Wayland compositor.

Historical IceWM-derived code is **reference material only**. Production behavior may be learned from it, but production ownership lives in FlameWM crates.

```text
.vendor/**                    exact historical/reference corpora
       |
       | engineering evidence only
       v
crates/flamewm-wm             X11 WM authority
crates/flamewm-wm-wayland     Wayland compositor authority
crates/flamewm-platform       product services/policy
crates/flamewm-*-core         pure product models
crates/flamewm-space          pixel spaces (Logical/Device/X11), Scale, the one KWin rounding rule
crates/flamewm-shell          V8 shell controller
crates/flamewm-finder          file finder window (Super+F, Ctrl+Alt+F), bounded filename index
crates/flamewm-render-*       compiled HTML/CSS renderer
crates/flamewm-gpu-backend    backend-neutral GPU capability and fallback model
crates/flamewm-vulkan-sys     Vulkan physical-device probe over a dlopen'd loader, picks the GPU that owns the DRM node
crates/flamewm-frame-source   frame producer seam shared by the compositor (exporter) and the screenshot portal consumer
crates/flamewm-ui-backend     X11/Wayland UI backend selection
crates/flamewm-ui-wayland     wl_shm presenter window shared with flamewm-lock
crates/flamewm-osk            on-screen keyboard for the Wayland session
crates/flamewm-pipewire       PipeWire native-protocol codec for the ScreenCast producer (no libpipewire link)
crates/flamewm-equalizer      global desktop equalizer with a PipeWire filter-chain graph
crates/flamewm-usage          AI subscription usage model and parsers
crates/flamewm-dm-ipc         greetd IPC client for the FlameDM greeter
crates/flamewm-dm-sessions    Wayland/X11 session discovery for FlameDM
crates/flamegreet-export      root helper copying allowlisted lock settings and images for FlameGreet
```

No active crate may include/link/load `.vendor/**`.

## 2. Window-manager authority

`flamewm-wm` owns:

- SubstructureRedirect/root WM ownership;
- client discovery and reparenting;
- SaveSet/frame lifetime;
- ICCCM close/state handling;
- EWMH root/client state;
- focus/activation;
- minimize/maximize/fullscreen;
- interactive move/resize;
- workspace assignment/count/current workspace;
- work-area/snap geometry.

It is implemented against `x11rb`; no IceWM executable or compatibility bridge runs underneath it.

Workspace topology has one owner: `flamewm-api::workspace` defines the product two-row layout
(`WORKSPACE_ROWS = 2`, `workspace_columns(count) = ceil(count / 2)`, row-major cells, no
wrap-around) and every layer consumes it instead of repeating the arithmetic —
`flamewm-platform::workspace` facades it (arrow moves go through `grid_neighbor`), `flamewm-wm-x11`
publishes the same grid through `_NET_DESKTOP_GEOMETRY`/`_NET_DESKTOP_VIEWPORT`,
and `flamewm-shell-core::workspaces` owns only the pager presentation (cell ids, metrics, labels)
derived from it. The earlier single-row rule that made up/down no-ops is superseded: left/right stay
inside the current row, up/down switch rows.

## 3. WebRender authority

WebRender owns only FlameWM-rendered presentation:

- compiled tree/style data;
- layout;
- hit testing;
- paint commands;
- typed runtime mutations;
- X11/Xft painting.

WebRender never becomes the authoritative model for managed X11 clients/workspaces.

## 4. FlameWM Render 0.0.6 source promotion

0.0.6 is used as an identity-preserving renderer tranche, not merely as a design description. The active renderer source was refreshed from its exact core/compiler/X11 owners, with only mechanical crate renaming and FlameWM-specific integration retained.

Important retained 0.0.6 contracts:

```text
MotionNotify -> collapse only contiguous same-window motions
             -> never search/reorder beyond ButtonRelease/other event
             -> mutate from newest currently-arrived coordinate

image copy -> cached server pixmap + optional 1-bit transparency mask
           -> GraphicsExpose disabled

interactive launcher -> release binary
```

## 5. V8 presentation

`ui/shell/index.html` and `ui/shell/flamewm.css` are derived from the 0.0.6 V8 showcase that visually converged against the supplied prototype. The source asset names/geometry remain stable on purpose.

Production compilation happens in `flamewm-shell/build.rs`; no HTML/CSS parser is retained at runtime.

## 6. Unsafe boundary

The product workspace forbids unsafe Rust where workspace lints are inherited. The Xlib/Xft renderer crate is the explicit FFI boundary and does not inherit that lint. `flamewm-wm` uses safe `x11rb` protocol APIs.

## 7. Integration direction

Near-term:

```text
flamewm-wm process            authoritative real X11 windows
flamewm-shell process         desktop/panel/popovers/settings presentation
```

Long-term convergence keeps one state authority and minimizes process duplication. The UI controller consumes typed state/events and issues commands; it never constructs a second hidden WM.

## 8. Wayland session boundary

`crates/flamewm-wm-wayland` (binary `flamewm-wayland`, Smithay 0.7) owns the Wayland session. It is
a separate compositor, not a second mode of `flamewm-wm-x11`:

- `model.rs` owns the window model (stacking, workspaces, cascade, min/max/fullscreen, grabs) and
  does not depend on Smithay; `handlers.rs` maps xdg-shell, server-side decorations, layer-shell and
  seat events onto it.
- Seat access is a systemd-logind client implemented in `logind.rs` over the system bus
  (`TakeControl`/`TakeDevice`, `PauseDevice`/`ResumeDevice`). When login1 is unavailable,
  `logind/seatd.rs` takes the seat through libseat (seatd, socket `SEATD_SOCK` or `/run/seatd.sock`);
  `FLAMEWM_SEAT=logind|seatd` forces one backend. DRM/KMS and libinput live in the `drm/` module
  behind the crate feature `drm` (which also links libseat). `Cargo.toml` sets
  `unsafe_code = "deny"` for the crate; the unsafe sites (smithay/EGL, D-Bus fd transfers, `main.rs`
  allocator and dlopen calls) opt in item by item with `#[allow(unsafe_code)]`.
- The shell, desktop, settings, launcher and screenshot processes remain the X11 clients running on
  the compositor's XWayland display (`xwayland.rs`). They are not Wayland-native, the compositor's
  window model stays the only stacking/workspace authority for them, and
  `flamewm-desktop-services` (the Python companion `tools/flamewm_desktop_services.py`, installed to
  `libexec/flamewm`) provides the control/settings services that `flamewm-wm` provides in the X11
  session.
- Shared product policy stays shared: `flamewm-api` (shortcut action names, workspace grid) and
  `flamewm-platform` (shortcut registry, terminal/open-files actions) are consumed by both sessions,
  so workspace topology and shortcut names cannot drift between them.
- Frame scheduling is backend-neutral in `state/frame_pacing.rs` (`plan_frame`, `arm_retry`, `OutputFrames`): a
  redraw request is drawn or deferred to the queued frame, and there is no idle paint timer.

Ownership rules for the Wayland path are recorded in
[`WAYLAND_PLAN.md`](WAYLAND_PLAN.md), together with the diagnostics and the unverified items.


## 10. Compile-time scorecard and next refactor targets

Source: cold dev build report `cargo-timing.html` (433 units, measured 2026-11-08 under lock contention; see `docs/BUILD_TIMES.md`). Unit durations are wall time under contention and are used for ranking only.

| Rank | Unit | Seconds | Owner | Next action |
|---|---|---|---|---|
| 1 | `syn 2.0.119` | 156.5 | external (proc-macro via thiserror 1, num-derive, profiling) | Unify with `syn 3` only after smithay/winit upgrade. Not a FlameWM refactor target. |
| 2 | `flamewm-wm-wayland` | 62.8 | workspace | Refactor target: split the largest modules (`handlers.rs`, `state.rs`) into a separate crate boundary only where the public API is stable; measure again. |
| 3 | `x11rb-protocol 0.13.2` | 62.1 | external (smithay and winit pin) | Not actionable until smithay/winit upgrade. |
| 4 | `smithay 0.7.0` | 57.3 | external | Keep features minimal; no FlameWM action. |
| 5 | `usvg 0.48.1` | 53.9 | external (resvg, via flamewm-image-core) | Check whether `flamewm-image-core` needs the full SVG path; drop unused resvg features if any. |

Actionable inside this repo: rank 2 only. The other four are upstream pins; reducing them needs dependency upgrades, tracked in `docs/BUILD_TIMES.md`.

## 9. Measured inventory

Measured at `2c7a33d8`, 2026-11-09. Re-measure with the commands below; do not edit these numbers by hand.

| Measure | Value | Command |
|---|---|---|
| Workspace crates | 57 | `ls -d crates/*/ \| wc -l` |
| Path-level architecture exceptions | 76 | `grep -c '^\[\[exception\]\]' docs/ARCHITECTURE_EXCEPTIONS.toml` |
| Production source files | 1013 | script below (excludes test-named files) |
| Production files over 600 lines | 49 | script below |

Largest production files (`source_loc`: non-test, non-comment lines, the guard's own count):

| Lines | Path |
|---|---|
| 1832 | `crates/flamewm-x11-canary/src/scenarios/interaction_regressions.rs` |
| 1321 | `crates/flamewm-x11-canary/src/scenarios/t15_t18.rs` |
| 1295 | `crates/flamewm-desktop/src/widgets/mod.rs` |
| 1130 | `crates/flamewm-lock/src/run.rs` |
| 1068 | `crates/flamewm-integrations-linux/src/icons/mod.rs` |

The two x11-canary scenario files are test harness code without test-style names; they stay in the count.

Command (run from the repository root):

```sh
python3 -I - <<'PY'
import sys, pathlib, re
sys.path.insert(0, "tools")
import architecture_guard as g
root = pathlib.Path(".").resolve()
files = []
for p in sorted((root / "crates").glob("*/src/**/*.rs")):
    rel = p.relative_to(root).as_posix()
    if re.search(r"(^|/)tests?(/|\.rs$)|_tests\.rs$|/tests_", rel):
        continue
    files.append((g.source_loc([p]), rel))
files.sort(reverse=True)
print("production files", len(files))
print("over 600", sum(1 for n, _ in files if n > 600))
for n, f in files[:5]:
    print(n, f)
PY
```
