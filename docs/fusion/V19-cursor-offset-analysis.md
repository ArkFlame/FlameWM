# V19 cursor offset analysis (source-only, read-only)

Scope: `crates/flamewm-wm-wayland/src`. No build, test, git or run was performed. Every claim below is from reading source. Nothing here is runtime-verified. No `.rs` file was edited.

Reported symptom: on-screen cursor appears about 20 px away from where clicks land and where the game aims (Wayland session, XWayland game fullscreen).

## What was checked and found consistent

- Hotspot is applied once. `cursor.rs:37-38` computes `(pointer - hotspot) * scale` with one rounding. Client surfaces use the same helper (`cursor.rs:296-303`, `cursor.rs:303`). Named cursors use `cursor.rs:316`. `hotspot` appears nowhere else in the crate (only `cursor.rs` and a comment in `drm/device.rs:26`). No double application found.
- Named cursor image is a scale-1 `MemoryRenderBuffer` (`cursor.rs:379-390`). Its logical size equals its pixel size, so the image and its scaled hotspot agree at fractional scales.
- Fullscreen placement math is an exact inverse pair. `presentation.rs:409-421` (`to_global` / `to_client`). `fullscreen_stretch.rs:126-141` (`to_client_space`, `to_output_space`). `presentation.rs:552-569` builds the forward and inverse maps from the same placement.
- Client point convention matches smithay. `client_mapping` (`input/pointer.rs:198-210`) returns a point relative to the global origin, and smithay sends `point - origin`. This yields client-local coordinates for both 1:1 and stretched windows.
- Lock-release hint warp uses the same placement as pointer focus. `warp_to_lock_hint` (`input/pointer.rs:1370-1391`) and `window_surface_frame` (`input/pointer.rs:891-912`) match `client_origin` (`xwayland.rs:1232-1239`). No titlebar offset: 1:1 surfaces are drawn at `rect.x, rect.y` (`render/mod.rs:645`), so `rect` is the client rect.
- Output size and scale at 100%: `output_layout.rs:87-100`, `drm/input.rs:117-120`. No error beyond one logical pixel found.

No static code path produces a constant 20 px error in a single-output, 100%-scale setup. The ranking below is therefore by how plausibly each mechanism produces the observed magnitude.

## Ranked hypotheses

### H1. Cursor is presented one or more vblanks behind the pointer that clicks use (velocity-dependent, about 20 px)

Evidence:
- Pointer motion is only applied at paint time (`drm/input.rs:76-88`, `drm/input.rs:160-178`, `drm/mod.rs:2700-2704`). Clicks flush pending motion first (`drm/input.rs:132-134`), so clicks use the newest pointer.
- The cursor is only re-presented when an output is repainted. On an output with a flip in flight the cursor-only pass skips it entirely: `drm/mod.rs:2784-2786` (`if out.frames.queued { continue; }`) and `drm/mod.rs:2791-2793` (`if !clear_ok { continue; }`). The snapshot is not advanced there, so the next vblank must catch up.
- The hardware plane fast path that would move the cursor without a flip is opt-in and off by default: `drm/mod.rs:2798-2821` (`plane_move_opt_in()`), with the default false in `cursor_plane.rs`.
- Magnitude: 20 px at 1 frame (16.7 ms at 60 Hz) is about 1,200 px/s; at 2 frames it is about 600 px/s. Any error scales with pointer speed, so this matches "about 20 px" only at a particular speed.

Confidence: medium on mechanism, low-to-medium that it is the whole story. It explains clicks being right and the drawn cursor trailing.

Minimal fix (not applied): enable the existing cursor plane move path for the hardware path (`drm/mod.rs:2798-2821`), after H2 is fixed so the plane origin is output-local. Then measure: capture a frame while moving the pointer at a fixed speed and compare the drawn cursor centre with the logged `state.pointer`.

### H2. Cursor (and scene) use global coordinates and the primary output's scale on every output

Evidence:
- Cursor elements are placed at `state.pointer` in global logical space: `drm/mod.rs:2731-2736` and `render/mod.rs:2012-2017`. The scale is `state.output_scale()`, which is the primary output only: `state/outputs.rs:231-233`. Per-output scale exists separately (`state/outputs.rs:213-221`, `surface_scale`) but the cursor does not use it.
- The plane snapshot origin is the global `geometry.loc` (`drm/mod.rs:945-962`, especially 960), and the clip uses the global output rect (`drm/mod.rs:2760-2766`). `move_cursor_plane` receives that global origin unchanged (`drm/mod.rs:2814-2815`).
- One element list is composed for every output: `drm/mod.rs:2972` (`scene.elements`), `drm/mod.rs:3661`, `drm/mod.rs:3714`. There is no per-output translation. The render output spec has origin (0,0) (`render/mod.rs:624-631`), so the scene is in global layout space.
- Effect: on an output whose origin is not (0,0) the cursor is drawn at the global position, not shifted into that output. With a fractional primary scale, the cursor's physical position is pointer times primary scale, which is wrong on a secondary output with a different scale.

Confidence: high that the coordinate spaces are inconsistent for non-origin or differently scaled outputs. Medium that this is the reporter's 20 px, since a single-output 20 px offset is not produced by it.

Minimal fix (not applied): for the cursor, build one element per output with `pointer - output_origin` and `surface_scale`/per-output scale, and clip and snapshot in that output's local space. The scene needs the same per-output translation. The scene part is larger and should be a separate unit.

### H3. Pointer capture clamp uses the model rect, not the fitted client rect

Evidence:
- `compute_capture` stores `self.model.get(id)?.rect` (`input/capture.rs:388-396`). `clamp_to_capture_rect` clamps to that rect (`input/capture.rs:90-100`).
- For a letterboxed fullscreen window (`fullscreen_stretch.rs` `fullscreen_fit_for`, `xwayland.rs:1187-1228` `window_fit` / `window_placement`), the drawn client is the fit rect, not the model rect. The bars are inside the model rect, so a captured pointer can sit in a bar. In a bar `pick` returns None (`presentation.rs:602-610`), so clicks there do not reach the game, while the drawn cursor is still visible.
- Offset equals the bar width, so this gives a 20 px error only for a specific aspect ratio. Stretch policy has no bars and is not affected.

Confidence: medium that this is a real divergence for Fit/Integer fullscreen. Low that it is the reported 20 px.

Minimal fix (not applied): in `compute_capture`, when `window_placement(id)` is `Some` and has bounds, clamp to the client area: origin from `placement.origin()`, size from `bounds()` scaled by `stretch()`.

## Not traced in depth

- `zoom.rs` only re-exports `flamewm_api::zoom` (`zoom.rs:1-5`). Its viewport math was not read, so a zoom-induced offset is not ruled out.
- `drm/scaling.rs` and the `drm/cursor_plane.rs` probe path were read only for the opt-in plane move, not for the default scanout-plane placement.
- `presentation_scale.rs` `output_scale` and smithay's `DrmCompositor` cursor placement were not read.

## Suggested runtime checks (for a machine that can run)

1. Log `state.pointer` with the cursor origin each paint. Compare with the drawn cursor centre in one screenshot at rest. If they match at rest, the offset is motion-dependent (H1).
2. Repeat at two pointer speeds. A constant offset points away from H1.
3. Check `XCURSOR_SIZE` and `cursorSize` against the cursor file's nominal sizes and log the chosen frame size (`cursor.rs:401-409`).
4. Check output origins in the output layout log. If the reporter has a secondary output, H2 is the first suspect.

Status: DONE (source analysis complete; runtime verification not performed and not claimed)
