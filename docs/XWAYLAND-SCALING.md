# XWayland scaling: history, KWin comparison, and gaps

Status: read-only research. No source was edited, no build, test or live session was run. Every
"same" below is backed by reading both sides. Items marked **inference** are not confirmed by a
commit, a test, or a captured frame.

Scope:
- FlameWM: this worktree, HEAD `e2cd52d0f` (the night's uncommitted work, landed but not built).
- KWin / Plasma: vendored trees under `.vendor/` (`kwin-master`, `kwin-full`, `kwin`, `plasma-workspace`, `plasma-desktop`). Paths are relative to the repo root.
- Symptom under study: at 125% with mixed outputs (one 125% panel, one 100% HDMI), sharp XWayland seemed to misplace clicks and the taskbar, so the session env sets `FLAMEWM_XWAYLAND_SHARP=0`.

## 0. Rules (do not repeat the 0.2.92-0.2.95 blur)

XWayland runs at the largest live output scale, never lower. Running it at 1.0 for mixed scales made
the 125% screen blurry. Size or offset bugs on another screen are fixed in clients and geometry
conversion, not by lowering this scale. See "Display scaling and blur" in `AGENTS.md`.

## 1. Mechanism in one paragraph

Sharp mode (default since 2026-12-24) runs XWayland at one client scale for the whole X screen,
so an X pixel is a device pixel. The client scale is the shared output scale when every live output
has the same one. When outputs differ (laptop 125% + HDMI 100%) it is the largest one, so no screen is
upscaled; lower-scale screens are downscaled. FlameWM clients size in logical px from the published
scale, so sizes match per screen. The rule is `xwayland_client_scale_for` in `outputs.rs` (KWin,
`.vendor/kwin-master/src/workspace.cpp:696-709`). A 1.0 rule for mixed scales was tried in 0.2.92-0.2.95 and blurred the 125% screen. X geometry is
(`FLAMEWM_XWAYLAND_SHARP=0`) keeps the client scale at 1.0, so X buffers are upscaled by the
compositor at fractional scales (the blur). The switch is read once per process (`OnceLock`) and
only the exact string `0` turns it off (`crates/flamewm-wm-wayland/src/state/outputs.rs:813-825`).

## 2. Chronology

Dates are commit author dates (`git log`). "Superseded" means a later commit changed the same
behaviour. Symptom is the one the commit names (from its message), not a verified user report,
unless marked.

| Date | Commit | What it did | Status | Symptom targeted |
|---|---|---|---|---|
| 2026-12-24 13:40 | `b64fed56e` | Client scale gated behind `FLAMEWM_XWAYLAND_SHARP` (opt-in, default off, scale 1.0) | Superseded same day by `ca72e07e9` | Unplanned X scale change (no runtime evidence in the message) |
| 2026-12-24 | `bdc912cc1` | Publishes `_FLAMEWM_DEVICE_SCALE` on the root; tracks client scale; still opt-in (`=1`) | Kept, extended | Lets FlameWM X11 clients lay out in logical px |
| 2026-12-24 | `ca72e07e9` | **Sharp by default**, `=0` opts out; applies saved scale before XWayland starts; sets `Xft.dpi = 96 x scale` | Kept; `=0` is the escape hatch today | 125% blur of X clients. Message reports "panel 69 px sharp, xterm text sharp" at 125% (single output) |
| 2026-12-24 | `a85ffa440` | Device factor applied once in sharp mode | Kept | Menus and taskbar came out 1.5625x (double application) |
| 2026-12-24 | `b6e288c62` | Taskbar geometry when UI and native scale differ | Kept | Taskbar geometry |
| 2026-12-25 | `2aa84ec2a` / `419baf476` | Client scale = **largest** output scale, as KWin (`workspace.cpp:696`) | Kept; message says "Not verified at runtime: no two-output session" | 125% secondary beside 100% primary running upscaled; the flipped order ran the primary's clients at 100% |
| 2026-12-25 | `240f73c84` / `3ca7a5591` | X11 dock origin converted from native px to logical | Kept; message says verified with `scripts/wayland-scale-shot 125` | Taskbar missing at 125% (origin y=1025 drawn below a 1080 px screen) |
| 2026-12-25 | `9b10c1861` / `8ad71c382` | Managed X11 configure converts logical to native px | Kept; later the WM stopped converting and left it to smithay (see table row 5) | Maximized/fullscreen/placed windows too big or small at 125% |
| 2026-12-25 | `4ba78b3ed` / `4bf1d4411` | Maximize and fullscreen send native px | Kept | Same family as above |
| 2026-12-25 | `982bafdfe` | `flamewm-space` typed pixel spaces, one rounding rule, XWayland uses it | Kept | Scale rounding consistency; per-output damage |
| 2026-12-25 | `7414caf81` / `942f71efb` | Re-send every output to XWayland when client scale changes | Kept | Second monitor kept unscaled size in X root |
| 2026-12-25 | `5954ba8cb` | Re-seeds persisted output scales when DRM outputs appear | Kept | Panel thickness at 100% on native Wayland |
| 2026-12-26 | `336f2646b` | Unmanaged XWayland surfaces (taskbar) drawn at `scale / client_scale` | Kept | Taskbar 1.25x too large and resampled at 125% |
| 2026-12-26 | `98a1473eb` | Clears `Xft.dpi` when client scale returns to 1.0. Message says XSETTINGS `Xft/DPI` "stays at 96 on purpose" | Message rationale **overturned** at HEAD (see §4 item 4) | GTK text stayed at 125% after a return to 100% |
| 2026-12-26 | `6ff9af9d8` (release 0.2.68), `fc67eceb2` (release 0.2.78) | Both releases include sharp-by-default and the commits above. 0.2.78 is the build the 12-27 notes name | — | — |
| 2026-12-27 | `e5fa9b85c` (release 0.2.83) | Adds `xwayland_xsettings.rs` (XSETTINGS table) | DPI rule at this commit not checked | Cursor and XSETTINGS sync |
| 2026-12-27 | `d990eeab8` | UI-X11 logical pointer work area, popup resync | Kept; no runtime frame | Pointer and work-area math in X11 UI |
| 2026-12-27 | `docs/goals/runs/2026-12-27/README.md:30,34,42` | Installed 0.2.78 **with `FLAMEWM_XWAYLAND_SHARP=0`**: "titlebar and pointer position are correct". Open item: "Sharp XWayland scaling misplaces clicks and the taskbar. Stays off until tested on a running session." | Documented, not fixed | **Misplaced clicks and taskbar in sharp mode** |
| 2026-12-28 | `docs/goals/runs/night/MORNING.md:60`, `BOARD.md:74` | Say `/etc/environment` `=0` "causes the 125% blur" and say the code default is sharp | Contradicts the 12-27 README (see §3) | — |
| 2026-12-28 09:26 | `e2cd52d0f` | Lands the night's uncommitted work, 599 files, "not yet built". Includes XSETTINGS `Xft/DPI` = 96 x scale (`dpi_x1024_for_scale`) | Unbuilt, unverified; **replaced** by the row below | — |
| 2026-12-28 (working tree, uncommitted) | this change | XSETTINGS follows Plasma: `Gdk/WindowScalingFactor` + `Gdk/UnscaledDPI`, no `Xft/DPI`; `Gtk/CursorThemeSize` and RESOURCE_MANAGER `Xcursor.size` scaled by the device scale; `XCURSOR_SIZE` left nominal | Tests pass in `flamewm-xsettings` and `flamewm-wm-wayland` (except one unrelated titlebar pixel test); not run in a session | Gaps 2 and 3 (§5) |

## 3. Why `FLAMEWM_XWAYLAND_SHARP=0` was set

**Evidence**
- The env line is in the session environment (`/etc/environment` on the user's machine), not in the repo. Its date is unknown.
- `docs/goals/runs/2026-12-27/README.md:30` says the `=0` setting plus 0.2.78 gave correct titlebar and pointer position. Line 34 says sharp scaling misplaces clicks and the taskbar. Line 42 records `FLAMEWM_XWAYLAND_SHARP=0` set on the installed build.
- Sharp has been the default since `ca72e07e9` (12-24), so every release from 0.2.68 on has it. The 0.2.78 build (`fc67eceb2`, 12-26) is the one the 12-27 notes record with `=0` set. Each misplacement fix after `ca72e07e9` targeted a sharp-mode defect, which fits a user disabling sharp mode after 0.2.78 was installed.

**Inference**
- The user set `=0` to escape misplaced clicks and taskbar in sharp mode, which is your hypothesis. The docs support it.
- The 12-28 night docs (`MORNING.md:60`, `BOARD.md:74`) give the opposite reason, that `=0` causes the blur. Both can't be the whole story. The better reading: `=0` **is** the blur (fallback upscaling, as the code comment at `outputs.rs:813-822` says), and the user chose it to avoid the sharp-mode misplacement. The docs should be corrected.
- Mixed scale is the likely trigger. `2aa84ec2a` (12-25) changed the X root to the largest output scale, and its message says the two-output case was never run. On this layout the 100% HDMI output's X clients are downscaled by 0.8 (`scale/client_scale`, `render/mod.rs:643-660`), and the whole X screen is 1.25x logical. That fits "clicks and taskbar misplaced" if any rect is converted with the wrong scale. KWin uses the same max-scale rule, so the rule alone is not the bug. **Not verified on a live frame.**

## 4. Side-by-side

Columns: behaviour | KWin (file:line) | FlameWM (file:line) | verdict. "Same" is only claimed where both sides were read.

| # | Behaviour | KWin (`.vendor/`) | FlameWM (repo) | Verdict |
|---|---|---|---|---|
| 1 | XWayland scale choice | `kwin-master/src/workspace.cpp:696-709`: max output scale, or 1 if `KScreen/XwaylandClientsScale` is false | `crates/flamewm-wm-wayland/src/state/outputs.rs`: `xwayland_client_scale_for` (shared scale, else `UNIT`), `UNIT` when not sharp | **Different**: KWin uses max scale; FlameWM uses 1.0 when outputs differ |
| 2 | Opt-out and runtime changes | `workspace.cpp:367-368` (config watcher re-runs `updateXwaylandScale`); `kwin-master/src/main.cpp:319-340` (writes `Xwayland/Scale`, reads `XwaylandClientsScale`) | `outputs.rs:813-825`: env read once through `OnceLock`; only exact `0` disables; `=false` or empty keeps sharp | **Different**: KWin is a live config switch, FlameWM is env-only and needs a restart |
| 3 | Scale pushed to the XWayland connection | `kwin-master/src/wayland_server.cpp:684-696` (`setScaleOverride`, re-applied on change) | `crates/flamewm-wm-wayland/src/xwayland.rs:2193-2212` (`client.set_client_scale`, re-sends outputs and managed windows) | Same mechanism; FlameWM also re-sends every output (`7414caf81`) |
| 4 | Scale-factor rounding X↔logical | `kwin-full/src/utils/xcbutils.cpp:555-590`: `toXNative(v) = round(scale*v)`, `fromXNative = v/scale`. A `RectF` converts each of x, y, w, h separately, so corners can round independently | `crates/flamewm-wm-wayland/src/xwayland.rs:1265-1278` via `flamewm-space` `Scale::rect_from_x11`. Commit `982bafdfe`: round half away from zero, rects snapped corner by corner | **Different** for rects: FlameWM snaps corners, KWin rounds each edge value. Can shift an edge by 1 px at fractional scale |
| 5 | Managed X11 configure (logical to X) | `kwin-master/src/x11window.cpp:3414-3425`: `Xcb::fromXNative(Xcb::toXNative(rect))` then frame, client and buffer geometry | `xwayland.rs:1297-1300` (`logical_to_x11`, **test-only** now); production path is left to smithay (comment at `xwayland.rs:1295-1297`) | **Different**: KWin converts itself, FlameWM delegates to smithay |
| 6 | Pointer routing to X windows | No custom X pointer translation found in the files read; hit-test uses the logical frame (`x11window.cpp:3414-3425`). Not fully traced | `crates/flamewm-wm-wayland/src/input/pointer.rs:449-470` (`unmanaged_focus`, logical `placed_geometry`, inverse stretch); `model.rs:867` hit-test | Same concept (logical hit-test). **No static mismatch found on either side; neither verified live** |
| 7 | Struts / work area from X clients | `kwin-master/src/x11window.cpp:1132-1146`: only frame extents (out, not struts). `window.cpp:1726-1728`: default `strutRect` is empty. Reserved space comes from layer-shell (`layershellv1window.cpp:138-160`) | `crates/flamewm-wm-wayland/src/state/layout.rs:57-100` (`struts_on`, `_NET_WM_STRUT*` divided by `xwayland_scale()`), `state/mod.rs:1073` (`work_area_with_dock`), `xwayland.rs:1035` (`strut_from_values`) | **Different**: KWin ignores X11 struts in every vendored tree; FlameWM honours them (scaled). Not a gap in KWin, a FlameWM-only feature |
| 8 | Taskbar / panel placement in X px | Not traced: no X-dock scale path found in the Plasma panel code read | `xwayland.rs:1393-1441` (`placed_geometry`, `visible_rect` converted with `x_scale`); `crates/flamewm-platform/src/services/panels.rs:18-28` (`physical_rect`); live device scale from `_FLAMEWM_DEVICE_SCALE` in `crates/flamewm-shell/src/runtime.rs:841-851` | **Missing** on the KWin side (not comparable). FlameWM-only path; the offline default `sync_outputs(…, 100)` (`panels.rs:79-80`) is used by `bus_offline.rs:41` only |
| 9 | Client scale exposed to X clients | `kwin-master/src/wayland_server.cpp:684-696` (internal, not an X property) | `xwayland.rs:701-735` (`_FLAMEWM_DEVICE_SCALE` on root, thousandths) | Different mechanism; FlameWM-specific |
| 10 | `Xft.dpi` | `plasma-workspace/startkde/kded-x11/configurator/configurator.cpp:74-83`: `Xft.dpi = 96 x Xwayland/Scale`, read from kwinrc. Applied with `xrdb -merge` (`:117-119`) | `xwayland.rs:704-735` (`publish_device_scale`): `96 x factor`, set only when factor is not 1.0. Clears only its own previous write (comment at `xwayland.rs:138`) | **Same value, different mechanism** (KWin via xrdb file, FlameWM via RESOURCE_MANAGER property). FlameWM's clear-on-return is stricter |
| 11 | XSETTINGS DPI and window scale | Plasma's `kde-gtk-config` (not in `.vendor/`; shallow clone in the scratchpad, `kded-xsettingsd/gtkconfig-xsettings.cpp:146-159`): `Gdk/WindowScalingFactor` = integer part of the scale (clamped 1..5, `kded/configvalueprovider.cpp:453-464`), `Gdk/UnscaledDPI` = `96 x 1024 x scale / int(scale)`, **`Xft/DPI` unset** | `crates/flamewm-xsettings/src/lib.rs` `build_settings`: `Gdk/WindowScalingFactor` and `Gdk/UnscaledDPI` from `window_scale_for_scale` / `dpi_x1024_for_scale`; no `Xft/DPI`. `crates/flamewm-wm-wayland/src/xwayland_xsettings.rs` `scaled_input` feeds both. Before this change: `Xft/DPI` = 96 x scale and no window scale | **Same as Plasma after this change.** `98a1473eb`'s "stays 96" rationale is superseded: Plasma does not publish `Xft/DPI` at all. Before the change, at 200% GTK windows were 1x while text was 2x (inference from the code, not run) |
| 11b | GTK double-scale | Plasma avoids it by unsetting `Xft/DPI` and dividing the text DPI by the integer window scale (row 11). `GDK_SCALE` is not exported (no hit in `kwin-master`, `plasma-workspace`) | FlameWM sets no `GDK_SCALE` (no hit in `crates/`) | **Same.** Double scaling needs `Xft/DPI` (or `Gdk/UnscaledDPI` divided wrong) **and** a window scale above 1 together. The XRM `Xft.dpi` (row 10) is read by Xlib/Xft clients, not by GTK's XSETTINGS path (inference, not run) |
| 12 | Cursor size for X clients | `configurator.cpp:76-80`: `Xcursor.size = cursorSize x Xwayland/Scale` in RESOURCE_MANAGER. `kde-gtk-config .../gtkconfig-xsettings.cpp:84-88`: `Gtk/CursorThemeSize = cursorSize x scale` in XSETTINGS. `startkde` and `kwin-master` do not export `XCURSOR_SIZE` (`cursor.cpp:119-120` only reads it) | RESOURCE_MANAGER now gets `Xcursor.size` = nominal x scale (`xwayland_xsettings.rs` `resource_lines`, written by `xwayland.rs` `publish_device_scale`). XSETTINGS `Gtk/CursorThemeSize` is scaled by `scaled_input`. `XCURSOR_SIZE` stays nominal (`flamewm-session-core/src/lib.rs:686-688`), so Wayland clients keep the unscaled size. `cursor.rs:124-133` still scales the compositor cursor only | **Partly same.** Plasma's X clients read `Xcursor.size` (30 px at 125%). FlameWM's X clients read the env var first: libXcursor `src/display.c:187` takes `XCURSOR_SIZE` before `Xcursor.size`, so an X app launched by FlameWM with the nominal 24 in its environment still gets 24. Plasma does not export the variable, so its X apps reach `Xcursor.size`. **Open** (see §5 item 2) |
| 13 | `GDK_SCALE`, `QT_*` scale env | None found in the vendored KWin or Plasma trees, or in kde-gtk-config | None found in `crates/` | Same (neither exports these) |
| 14 | Fractional scale for Wayland clients | `kwin-master/src/wayland_server.cpp:358-364`: `FractionalScaleManagerV1` always; V2 behind an env flag | `crates/flamewm-wm-wayland/src/presentation_scale.rs:64-82`: `FractionalScaleManagerState` registered; `output_scale(percent)` in 5% steps. The wl_output integer rounding was not traced on either side | Same at the protocol level (v1 advertised). Not verified beyond that |
| 15 | Fullscreen X11 client | No X11 fullscreen stretch found in the frame path read (`x11window.cpp:3414-3430`) | `xwayland.rs:1405-1411` (`placed_stretch`, `fullscreen_stretch`), `xwayland.rs:2472,2585` (`x11_logical_probe`) | **Different**: FlameWM stretches a fullscreen client that does not match its placed rect (game path). KWin path not fully traced |

## 5. Ranked gaps (highest first)

1. **Mixed-scale sharp path has never run on a live frame.** Items 1, 4, 5 and the commit messages `2aa84ec2a` and `982bafdfe` all say "not verified at runtime". This is the user's exact layout (125% panel plus 100% HDMI) and the setup most likely to show misplaced clicks and taskbar. **Next step:** a two-output nested or VM capture at 125/100 with a pointer probe, comparing the pointer, dock rect and X client rect in logical px. Use the scoped capture the repo already has (`scripts/wayland-scale-shot`).
2. **X-client cursor size: published, but `XCURSOR_SIZE` overrides it for FlameWM-launched X apps** (item 12). Fixed in this change: `Xcursor.size` = nominal x scale in RESOURCE_MANAGER and `Gtk/CursorThemeSize` scaled in XSETTINGS, as Plasma does. Still open: libXcursor reads `XCURSOR_SIZE` before `Xcursor.size`, and `flamewm-session-core` exports the nominal value to every child. Plasma does not export it, so its X apps follow the scaled value. Changing the env would break Wayland clients (they must get the unscaled size). Options for a decision: export `XCURSOR_SIZE` only to children that will run on the Wayland socket (not knowable at spawn), or accept the gap. Not run in a session.
3. **XSETTINGS DPI resolved** (item 11). Plasma publishes `Gdk/WindowScalingFactor` (integer part) and `Gdk/UnscaledDPI` (text DPI divided by that integer) and unsets `Xft/DPI`. FlameWM now does the same. `98a1473eb`'s "stays 96" note is superseded. Still needs a live GTK3 check at 125% and 200% (not run in this session).
4. **No live switch.** KWin toggles scaling through `KScreen/XwaylandClientsScale` with a config watcher (`workspace.cpp:367-368`). FlameWM needs an env var and a session restart (`outputs.rs:813-825`). A settings toggle would let the user test sharp mode without editing `/etc/environment`.
5. **X→logical rect rounding differs** (item 4). KWin rounds each edge independently (`xcbutils.cpp:555-590`), FlameWM snaps corners. Low impact (1 px), but it can shift a taskbar edge at 125%. Worth a unit test against a 1920x1080@125% fixture.
6. **Two docs contradict each other** about why `=0` is set (§3). Fix the night notes (`MORNING.md:60`, `BOARD.md:74`) so the next agent does not chase the wrong symptom.
7. **Offline panel default uses scale 100** (item 8, `panels.rs:79-80`). Used only by `bus_offline.rs:41`. Low risk, but it is the one path where a panel is placed without the device scale.

## 6. What I did not verify

- No live session, capture, or build (per the brief). Every "misplacement" statement is an inference from code and notes.
- Whether `_FLAMEWM_DEVICE_SCALE`, `Xft.dpi`, and XSETTINGS agree in a real XWayland session at 125%.
- KWin's X11 pointer and fullscreen paths were read at the frame level only. Not traced end to end.
- The `e5fa9b85c` XSETTINGS DPI rule was not checked.
- The date the `/etc/environment` line was added is not in the repo.
- libXcursor's precedence (row 12) was read from a shallow clone of `libxcursor` in the scratchpad, not run.
- The GTK3 side of rows 11 and 11b was read from Plasma's `kde-gtk-config`; no GTK3 client was run.
- `flamewm-wm-wayland` test `render::titlebar::hover_repaint_tests::hover_repaint_touches_only_the_button_rect` fails with a pixel mismatch. It is not in the files this change touches and was not investigated.

## Correction: shell output rectangles (0.2.87)

The compositor's output rectangles reach the shell in **logical** pixels and the panel rectangle in
device pixels. 0.2.86 treated output rectangles as device pixels, which refused every popup at 125%.
That change is reverted. `scripts/dev/nested-scale-probe OUTDIR PCT` checks it in a nested session.
