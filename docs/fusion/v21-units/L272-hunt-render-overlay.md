V21-DONE
# L272-hunt-render-overlay

## Ownership
May edit crates/flamewm-render-x11/src/overlay.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-render-x11/src/overlay.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

Source studied: `crates/flamewm-render-x11/src/overlay.rs` (1128 lines at start), with read-only precedent checks in `crates/flamewm-render-x11/src/outline_overlay.rs`, `crates/flamewm-render-x11/src/app/mod.rs`, `crates/flamewm-render-x11/src/warp.rs`, `crates/flamewm-render-x11/src/lamp.rs`, `crates/flamewm-render-x11/src/xshape.rs`, `crates/flamewm-render-x11/src/xrender_transform.rs`, `crates/flamewm-render-x11/src/xcomposite.rs`, and `crates/flamewm-wm-x11/src/wm/overlay.rs`. No `.vendor` corpus was needed for these local defects.

### Defect 1 - compositing-manager atom hardcoded to screen 0

- Was: `overlay.rs:76` queried `_NET_WM_CM_S0` regardless of the display's default screen.
- Failing input: `DISPLAY=:0.1` (default screen 1) where the compositor owns `_NET_WM_CM_S1`: detection returns false, `warp_surface_for` picks the opaque backdrop, and the WM hides the frame unnecessarily (or fails the effect when no desktop frame is published). With a compositor only on screen 1 and a stale owner on screen 0 the reverse happens and an ARGB window is shown unblended.
- Fix: build `_NET_WM_CM_S{screen}` from `XDefaultScreen`, matching `app/mod.rs:513-518`. Now at `overlay.rs:70-82`.

### Defect 2 - unchecked `XCreateColormap` result

- Was: `overlay.rs:1034` stored the colormap without checking zero; on window-creation failure `overlay.rs:1064` called `XFreeColormap(display, 0)`, which is itself a BadValue X error, and a zero colormap attribute can fail `XCreateWindow` with BadMatch/BadValue. The default Xlib error handler terminates the process.
- Failing input: colormap allocation failure (server resource exhaustion, `XCreateColormap` returns 0).
- Fix: return an error when the colormap is 0 before creating the window, matching `outline_overlay.rs:100-102` and `app/mod.rs:555-557`. Now at `overlay.rs:1057-1060`.

### Defect 3 - full-window mask reset and three scans per animated lamp frame

- Was: `overlay.rs:541-542` cleared and resized the whole row scratch to `None` every frame, and `overlay.rs:558-569` scanned the whole window again for top, bottom, min x and max x. On a 3840x2160 window that is about 2160 writes plus three full passes per frame, on top of the band rows that are actually painted.
- Failing input: a Magic Lamp warp on a 4K output at 60 frames per second.
- Fix: keep a dirty-row list, clear only rows written by the previous frame, and accumulate top, bottom, min x and max x while filling bands; emit spans only over `top..=bottom`. Work now scales with the silhouette rows. Now at `overlay.rs:536-604`.

### Defect 4 - full-window clear/backdrop/copy on frames no pixel can show

- Was: `paint_fade` (`overlay.rs:799-810`) cleared the whole window and `paint_crossfade` (`overlay.rs:861-872`) composited the whole backdrop and copied the whole window even when the alpha mask was empty, which is exactly the first `In` frame (alpha 0) and the last `Out` frame.
- Failing input: first frame of a window-open fade or crossfade at `progress = 0` (`alpha = 0`): the bounding shape is empty, so the window is hidden and every drawn pixel is discarded.
- Fix: apply the empty mask and return before any drawing when alpha is 0. Now at `overlay.rs:778-785` and `overlay.rs:844-850`.

## Status

landed (source-only). Four defects fixed in `crates/flamewm-render-x11/src/overlay.rs`.

## Files changed

- `crates/flamewm-render-x11/src/overlay.rs` - screen-aware compositor atom, colormap error check, dirty-row mask bounds, alpha-zero early returns.

## Blockers

None for the source edits. No compilation, test or runtime check was run: this phase is source-only and `cargo`/`rustc` must not run in the shared checkout.

## Next worst problems found

- Opaque warp path still composites the full backdrop and copies the full window every frame (`begin_frame`/`paint_bands`); a damage-limited restore of the previous silhouette would cut both to the animated region.
- `composite_alpha` creates and frees a solid mask picture every frame.
- `mask_for_bands` and `mask_for_rect` still allocate their corner and span vectors per frame.
- `begin_styled` does not call `check_capture_size` before creating X resources; oversized or empty captures fail only at the first upload.
- `create_surface` does not reject zero union bounds before `XCreateWindow`/`XCreatePixmap`.

## Future acceptance observations (not tests)

- Multi-screen display (`:0.1`) with a compositor: warp uses the ARGB surface and blends; without one on that screen it uses the opaque backdrop instead of showing unblended ARGB.
- Colormap failure path: no BadValue from `XFreeColormap(0)` and the effect is skipped.
- Magic Lamp on a 4K output: identical silhouette, per-frame mask work proportional to silhouette rows rather than window height.
- First fade/crossfade frame: window hidden by the empty shape, no flash when alpha becomes positive.

