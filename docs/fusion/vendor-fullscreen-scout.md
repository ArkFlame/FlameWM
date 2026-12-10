# Vendor fullscreen / gaming scout (remaster G02-G29 input)

Scope: read-only scout of `.vendor` against FlameWM fullscreen, scaling, focus restore, Alt+Tab and scanout.
No cargo was run. Patches H1-H3 are new pure modules with host tests, NOT compiled or tested here.

## Vendor revisions (git -C .vendor/<x> log -1)

| repo | revision | note |
|---|---|---|
| kwin-master | b5e8906 | git checkout |
| gamescope | 4c506b0 | git checkout |
| sway | c320345 | git checkout |
| wlroots | efb9f03 | git checkout |
| cosmic-epoch | e98f828 | git checkout |
| xwayland-satellite | 6f6b617 | git checkout |
| icewm-master, xfwm4-master, smithay-master | none | NOT their own repo: `git -C` resolves to the FlameWM parent (33c1dda47). The ledger's 882fe4eee is an archive snapshot, unverified here. |
| hyprland | absent | not in `.vendor`; XWaylandManager/fullscreen controller could not be cited |

## Findings per area

Legend: have = FlameWM symbol, missing = gap, patch = hunk id below.

**(a) Override-redirect fullscreen detection**
- KWin: `kwin-master/src/x11window.cpp:806` `setFullScreen(rules()->checkFullScreen(info->state() & NET::FullScreen, !isMapped))`; body `x11window.cpp:3711` (`setFullScreen`, restore via `setFullscreenGeometryRestore`, `NET::FullScreen` at :3738).
- Gamescope: `gamescope/src/steamcompmgr.cpp:5809-5846` (old SDL pattern: OR window with exactly one managed InputOutput child, child is the game, moved to 0,0, `ignoreOverrideRedirect = true`); `:5902` reads `netWMStateFullscreenAtom`.
- cosmic-comp: `gamescope`-free; `cosmic-epoch/cosmic-comp/src/xwayland.rs:871` `mapped_override_redirect_window`, `:812` fullscreen taken from `window.is_fullscreen()`.
- Sway: `sway/sway/desktop/xwayland.c:533` `view_map(..., xsurface->fullscreen, ...)`.
- FlameWM has: `crates/flamewm-wm-wayland/src/xwayland_fullscreen.rs` `classify()` (Explicit / CoversOutput / None; menu veto; OR must sit at output origin). Wired through `xwayland.rs:11` `#[path]`.
- Missing: OR-parent-with-one-child (gamescope rule). Patch **H1**.

**(b) Emulated resolution and input scaling**
- Gamescope: `wlserver.cpp:3812-3830` pointer mapped by output size, focused-window offset and scale, then clamped to cursor bounds; `steamcompmgr.cpp:2509/2518` `focusedWindowScale`.
- cosmic-comp: `xwayland.rs:931` `configure_request` refuses client resizes while `window.is_fullscreen()`.
- KWin: `x11window.cpp:3711-3749` fullscreen moves to `FullScreenArea` of the output; no emulated scaling in this path.
- FlameWM has: `crates/flamewm-wm-wayland/src/fullscreen_stretch.rs` `stretch`, `window_stretch_for`, `to_client_space`, `to_output_space`; used at `input/pointer.rs:134,234`, `input/capture.rs:83`, `xwayland.rs:1078`. `presentation.rs` `fit()` takes an `AspectPolicy`.
- Missing: `stretch()` hardcodes `AspectPolicy::Stretch` (fullscreen_stretch.rs:31); no fit/integer selector (remaster G16). Patch suggestion (not implemented, owner of presentation.rs): add `stretch_with(policy, client, target)` and pass the setting from `window_stretch_for`.

**(c) Restore on focus loss**
- KWin: `x11window.cpp:3719-3722` saves `moveResizeGeometry()` on enter, `:3748-3749` restores on exit.
- xfwm4: `xfwm4-master/src/cycle.c:206` `clientAdjustFullscreenLayer(focused, FALSE)` on cycle; `stacking.c:529-548` saves and restores `pre_fullscreen_layer` (layer only, geometry untouched).
- Gamescope: keeps the mode on focus change (no restore).
- FlameWM has: `model.rs:145` `RestorePending`, `model.rs:204-210` `fullscreen_restore_rect`/`_mode`.
- Missing: no per-mode focus policy. Desktop-mode fullscreen should not restore on focus loss (G29), a temporary mode switch should. Patch **H2**.

**(d) Alt+Tab over fullscreen**
- KWin: tabbox wiring in `kwin-master/src/input.cpp`, `workspace.h`, `keyboard_input.cpp` (no `src/tabbox` directory in this checkout).
- Sway: `sway/sway/tree/view.c:702-707` view opened under a fullscreen view is not focused.
- xfwm4: `cycle.c:204-207` drops the fullscreen layer of the old focus while cycling.
- FlameWM has: `crates/flamewm-shell/src/switcher.rs:107` `fullscreen_focus_output`, `:117` `fullscreen_focus_target`; `render/switcher_thumbs.rs` (one capture per frame budget); `drm/mod.rs:346-348` `no_switcher_overlay`.
- Missing: nothing firm from this scout. Runtime proof owed (G24-G27).

**(e) Direct scanout veto for overlays**
- KWin: `kwin-master/src/scene/workspacescene.cpp:414` `effects->blocksDirectScanout()`, implemented by `plugins/blur/blur.cpp:941`; `compositor.cpp:403` `prepareDirectScanout`; `backends/drm/drm_layer.cpp:169-176` no scanout during a modeset.
- FlameWM has: `crates/flamewm-wm-wayland/src/drm/mod.rs:353` `scanout_eligible` with `ScanoutEligibility` (:335-349). Only the switcher is a veto reason.
- Missing: layer-shell top/overlay, notifications/OSD, popups, lock cover. Patch **H3** (drm/mod.rs owned by another agent, hunk only).

**Gamescope DRM plane choice**: `gamescope/src/Backends/DRMBackend.cpp:117-121` (`planes`, `pPrimaryPlane`). The selection function was not located in this checkout (no `drm.cpp`); not cited.
**Cosmic pointer/output**: `cosmic-comp/src/wayland/handlers/pointer_warp.rs:12` `warp_pointer`; `output_configuration.rs:23,26` `test_configuration` / `apply_configuration` (atomic test then apply, supports G19 pattern).
**icewm**: `src/icesh.cc:5962` fullscreen action only; no restore logic found in `wmframe.cc`. Not a model for restore.

## Implemented (new pure modules, host tests written, NOT compiled)

- H1 `crates/flamewm-wm-wayland/src/fullscreen_or_child.rs`: `sdl_game_child(parent, children) -> Option<Placement>`. Port of gamescope `steamcompmgr.cpp:5809-5846`. Tests: single managed child, zero/two children, OR or InputOnly child, 1x1 popup, oversize child, exact-size child.
- H2 `crates/flamewm-wm-wayland/src/fullscreen_focus_restore.rs`: `on_event(Mode, Event) -> Action {Keep, ReleaseMode, Exit}`. Desktop fullscreen keeps on focus change; ModeSwitch exits on focus loss and Alt+Tab, releases mode on minimize. Tests cover each branch.
- H3 `crates/flamewm-wm-wayland/src/scanout_overlay_veto.rs`: `veto_reason(Overlays) -> Option<&'static str>` in fixed order. Tests for each reason and ordering.
- `crates/flamewm-wm-wayland/src/main.rs`: three `mod` lines added (alphabetical, next to `marquee`/`model`).

## Wiring hunks (owners must apply; nothing below was applied to shared files)

- **H1** `xwayland.rs` `new_override_redirect_window` / `mapped_override_redirect_window` path (forbidden file for this agent): when `xwayland_fullscreen::classify` returns `None` for an OR window that covers the output, query its children (XQueryTree + XGetWindowAttributes), build `Vec<fullscreen_or_child::Child>`, call `sdl_game_child(output_size, &children)`, and on `Some(p)` treat the OR window as the output cover and move the child to `p.at`. Needs `xwayland_fullscreen.rs` owner to accept the new Intent (or to call this from the xwayland side only).
- **H2** `handlers.rs` focus-change and minimize/unmap paths (`model.rs` restore state): map the event to `fullscreen_focus_restore::Event`, read `Mode` (ModeSwitch only when a real output mode was taken), apply `Action::Exit` through the existing `RestorePending` path, `Action::ReleaseMode` through the output power/mode owner.
- **H3** `drm/mod.rs` `scanout_eligible` / `scanout_candidate`: add `Overlays` gathered from shell/layer map/popups, call `veto_reason`, and return `Err(reason)` before `no_switcher_overlay` is reached. Replace the `no_switcher_overlay` bool with the struct once the caller is wired.

## Unverified / owed

- No cargo, no test run, no runtime frame. Claims above are source reads only.
- Hyprland evidence is missing (not in `.vendor`); the requested XWaylandManager/fullscreen controller comparison is not done.
- TF2 low-res fullscreen, input offset and Alt+Tab over the game: owed a live capture (G37/G38).
