# FPS cap audit: X11 WM and render path

Scope: `crates/flamewm-wm-x11`, `crates/flamewm-render-x11`, `crates/flamewm-render-core`, read-only.
Vendor reference: `.vendor/kwin-master`. `.vendor/icewm-master` has no relevant compositing path for this question.

## Verdict

No code path found that caps a fullscreen game to ~30 fps. FlameWM is not a compositor, so there is nothing to unredirect. The 30 fps symptom must come from elsewhere (driver vsync, the game, or a per-frame cost on the frame window stacked above the game). That is unproven and needs a measured check.

## Ranked findings

1. **No compositor, so no unredirect decision exists.** `crates/flamewm-render-x11/src/xcomposite.rs:3-8` states that nothing redirects windows and `_NET_WM_CM_Sn` is never claimed. A fullscreen game is scanned out directly by the driver. KWin needs `unredirect()` (`.vendor/kwin-master/src/effect/offscreeneffect.cpp:94`, called from `animationeffect.cpp:381,403,650`) because it composites. FlameWM has no equivalent gate, so it cannot cap a game this way.
2. **Fullscreen stacking raises the whole frame above the game.** `crates/flamewm-wm-x11/src/wm/window_ops.rs:357-400` calls `StackMode::ABOVE` on the frame for fullscreen and keeps reveal strips above it. If the frame or its strips paint or hold a shape per frame, they cost the game. Fix: when a fullscreen client is focused, unmap or input-shape the frame and reveal strips so they stop drawing. Verify with `xtrace` or a `render.present` profiler count during a game.
3. **Live backdrop refresh is 20 Hz.** `crates/flamewm-render-x11/src/app/live_backdrop.rs:28` (`LIVE_INTERVAL` = 50 ms), used at `app/window_backdrop.rs:262,540`. This only runs while a blurred window sits over the game. Fix: pause the backdrop refresh while a fullscreen client is focused (gate in `set_fullscreen`, `window_ops.rs:357`).
4. **Transition frame is 60 Hz (16 ms).** `crates/flamewm-wm-x11/src/wm/mod.rs:14` (`TRANSITION_FRAME`), consumed at `wm/transition.rs:332`. Active only during open/close/minimize (`animation.rs:21-24`, `LINGER_MS` 250 at `animation.rs:465`). Not a steady-state cap. Fix: skip the open animation for fullscreen windows.
5. **Chrome move repaint is paced to 16 ms.** `crates/flamewm-wm-x11/src/wm/paint.rs:26,31,37-47`. Only during an activated move. Not a game cap. No change needed.
6. **Event pump waits are not polling.** `crates/flamewm-wm-x11/src/wm/event_loop.rs:6-11` returns `None` (block) when no display transaction is pending. Only the DnD path sleeps 1 ms (`crates/flamewm-render-x11/src/app/xdnd.rs:894`). Not a cap.
7. **Background timers are slow.** Power CPU sampling at 1 s (`runtime/providers.rs:14`), idle recheck at 30 s (`idle.rs:22`). Not a cap.
8. **Not present in tree:** `game_fast_paint`, power-saving fps caps, `_NET_WM_BYPASS_COMPOSITOR` handling, DRI3/Present/swap-interval code. Zero matches in the three crates. Vsync is not set by FlameWM, so driver or `vblank_mode` settings govern it.

## Minimal fixes

- Fullscreen focus gate: in `set_fullscreen` (`window_ops.rs:357`) set a flag that pauses `LIVE_INTERVAL` refresh and transitions, and clear it on leave.
- Frame under fullscreen: unmap the frame and reveal strips (or set an empty input/bounding shape) while the client is fullscreen and focused.

## Measure before changing code

Run a fullscreen game (or `glxgears` with `vblank_mode=0`) and compare FPS with FlameWM and with a bare X session. If FPS matches bare X, the cap is not in FlameWM. If it is lower, profile `render.present` and count frame-window paints during the game.

Unverified: I did not run the WM, so findings 2 and 3 are static reads only.
