# V19 cursor offset: arithmetic audit against v0.2.47

Source-only audit. No build, no run. Symbols: P = pointer in global layout logical units (f64),
H = hotspot (surface-local logical, i32), s_p = primary output scale, (X, Y) = output logical origin,
s_o = that output's scale, G = global physical origin of the cursor.

## Code paths

| Step | v0.2.47 | V19 working tree |
| --- | --- | --- |
| Origin math | `cursor.rs:32-39` `cursor_origin`: `G = round((P - H) * s_p)` (unchanged in V19) | same |
| Element for software and render path | `drm/mod.rs:2659-2663` `cursors.elements(.., state.output_scale())` | `drm/mod.rs:2980-2985` identical call |
| Snapshot origin | `drm/mod.rs:897-914` `pointer_snapshot`, origin = merged element `geometry.loc` (= G) | `drm/mod.rs:1140-1157` same logic |
| Plane move write | `drm/mod.rs:2742` `Point::from(origin)` = G | `drm/mod.rs:3078-3089` `output_local_origin(origin, s_p, output_logical_rect, s_o)` |
| Overlap clip | none | `drm/mod.rs:3012-3020` `physical_rect(rect, s_p)` |
| Plane move gate | none | `cursor_plane.rs:280-283` `FLAMEWM_CURSOR_PLANE_MOVE == "1"`, default off |

`output_local_origin` (`cursor_plane.rs:488-502`): `L = round((G / s_p - X) * s_o)` per axis.
It goes back to logical with the global scale, subtracts the output's logical origin, then
multiplies by the output's own scale. The subtraction is done in logical units, before scaling.

## Arithmetic

Rounding in `cursor_origin` happens once (G). The V19 conversion rounds once more (L).

(a) One output, s = 1, X = 0: G = P - H (integers). L = round(G / 1 * 1) = G. Difference 0.

(b) One output, scale f in {1.25, 1.5, 2}, X = 0: G = round((P - H) f). L = round(G / f * f).
G / f * f equals G within floating-point epsilon, so L = G. Difference 0. The plane sits
on the same physical pixel as the software element and as v0.2.47.

(c) Two outputs side by side. A at (0, 0) with scale s_A, B at logical X_B with scale s_B, pointer on B.
G = round((P - H) s_A), so G / s_A = (P - H) + d with |d| <= 0.5 / s_A.
- V19: L = round(((P - H) + d - X_B) s_B). The target is (P - H - X_B) s_B. Error <= 0.5 px + |d| s_B.
  When s_A = s_B this is at most 1 px, from the first rounding only.
- v0.2.47: L = G = round((P - H) s_A). For s_A = s_B = 1 the error is exactly X_B. A plane on
  output B is placed a full output width to the left, which is off screen.

Hotspot: applied once, through the position. Plane position = G = (P - H) * scale, and the
named or surface buffer is drawn at that origin. The hotspot is not baked into the buffer and not applied twice.
This holds in both versions because `cursor.rs` is unchanged.

Transform: `drm/mod.rs:3058` allows the plane move only when `current_transform() == Normal`.
Any other transform takes the render path. The software element ignores transform in both versions.

Clip test (`drm/mod.rs:3012`): global physical space is primary-scaled, so
`physical_rect(B_logical, s_p)` is the correct region for B's pointer in G space. This is not
a defect. The comment at `drm/mod.rs:3010-3011` says the same.

## Findings

1. The plane origin conversion is correct for every case above. It is equal to v0.2.47 for a single
   output, and it fixes the secondary-output plane that v0.2.47 placed a full output width away.
   `file:line` references: `cursor_plane.rs:488-502`, `drm/mod.rs:3070-3089`.
2. The software element is identical to v0.2.47 (`drm/mod.rs:2980-2985` against `2659-2663`).
   It is built once at the primary scale and is not offset per output. This is pre-existing, not a V19 change.
   The per-output relocation that would move it onto a secondary output was not found in the
   owned files. `render/mod.rs` is read-only for this task and was not traced.
3. The plane move is opt-in (`cursor_plane.rs:280-283`). With the default environment,
   `output_local_origin` never runs. The cursor is drawn through the render path with element location G,
   which is the same as v0.2.47. So the output_local_origin change cannot be the source of a
   20 px offset in a default V19 session.
4. No difference was found in the owned files that produces a fixed 20 px offset on a single output at
   (0, 0). Both versions compute G = round((P - H) s), and both place the plane or element there.

## Verdict

No proven defect in `drm/mod.rs` or `drm/cursor_plane.rs` that accounts for a 20 px single-output
offset. No code was changed. Next evidence to collect: a single-output capture with
`FLAMEWM_CURSOR_PLANE_MOVE` unset and then set, comparing `G` (printed from `pointer_snapshot`)
with the observed pixel, and the hotspot the client sent (`CursorImageSurfaceData`). If the offset
appears in the render path, the cause is in element construction or scene splicing, which is outside
the two owned files (`render/mod.rs`, `scene.rs`).

## Second pass: named-cursor scale claim refuted

The earlier note said a named cursor is drawn at buffer scale 1 while its hotspot is multiplied by
output scale. That is wrong, and `cursor.rs` needs no change.

- `cursor.rs:379-387` builds the named buffer with `MemoryRenderBuffer::from_slice(.., scale = 1, ..)`.
  Its logical size is the pixel size (24 for a 24 px image).
- `third_party/smithay/src/backend/renderer/element/memory.rs:486-500` sets the element size to
  `buffer.size().to_logical(scale)` when `size` is `None`, and `memory.rs:556-557` gives
  `geometry(scale) = physical_size(scale)`. The image is therefore drawn at output scale, 24 logical
  px becomes 24 * s physical px.
- The hotspot is in image pixels, which are logical units at buffer scale 1. Scaling it by `s` matches
  the scaled image, so `cursor.rs:37-38` `(P - H) * s` is correct for named cursors. Surface cursors
  (hotspot in surface-local logical units, drawn with `render_elements_from_surface_tree` at `scale`)
  are also correct.
- The error term `H * (s - 1)` the earlier note described does not exist. Do not change `cursor_origin`.

Consequence: with identical `cursor.rs`, identical `drm/mod.rs:2980-2990` and `render/mod.rs:2020`
calls (both `output_scale()` / `scene_scale` = `current_scale().fractional_scale()`, unchanged in
`state/outputs.rs:247`), and `state.pointer` written only by unchanged paths (`state/mod.rs:1571`,
`input/pointer.rs:493/1119/1395`), the V19 default-path inputs to the cursor origin equal v0.2.47.
Any V19-only offset must come from a value that differs at run time (scale, pointer, or hotspot),
not from a changed formula in these files.

## Checked and ruled out in this pass

- `input/pointer.rs` V19 diff: only constraint-read and relative-target refactors. No location write changed.
- `state/outputs.rs` V19 diff: `output_name_ref` and surface-output sweeps. No scale or position change.
- `render/mod.rs` V19 vs v0.2.47 cursor block: identical apart from `letterbox` solid geometry
  (the `Elem::Solid` rectangle, not the cursor). No relocation or output-offset translate exists in
  `drm/mod.rs` or `render/mod.rs` in either version.
- `presentation_scale.rs`: feedback and scale-change notification only, no position math.

## Remaining candidates (outside the owned files, not proven)

1. Run-time scale differs from the v0.2.47 session (`output.current_scale()` other than 1). Any
   per-output mismatch is then the two-output case (c) above, which is a full-output-width error
   for the secondary output, not 20 px on the primary.
2. Hotspot value: a theme loaded at a different `XCURSOR_SIZE` (`flamewm-wm/src/main.rs:632` sets 48)
   or a client cursor with a different hotspot. Print `Named.hotspot` and `CursorImageSurfaceData.hotspot`
   with the origin in `Cursors::elements` to confirm. Both are read-only reads; no fix is implied.
3. A click-point mismatch rather than a drawn-position mismatch: compare the hit point used by
   `pointer_hit` / `output_name_under_pointer` against `state.pointer`. Not traced in this pass.

Next evidence (not yet collected, needs one run): one capture at scale 1 and one at the V19 scale,
recording `P`, the hotspot, and `G` from `Cursors::elements`, then measuring the tip pixel.

## Third pass: candidate (a), (b), (c) hunt over HEAD (v0.2.47..HEAD, committed diff only)

Method: `git diff v0.2.47 HEAD -- crates` (29,291 lines, saved to scratchpad), then grep of every added
line for offset literals (20, 24, 0.5, 256), `loc`/`origin`/`location` arithmetic, and hit-test call sites.
Only the committed diff was read. The uncommitted working-tree edits were checked separately for X11
chrome and backdrop origin math and contain none.

### Ranked findings

1. (a, c) Hit gate rounds the logical output size through an integer percent. Medium confidence on
   impact, edge-only, not a 20 px offset.
   - `crates/flamewm-wm-wayland/src/drm/outputs.rs:1334-1341` builds each `pointer_layout` rect with
     `percent = (scale * 100.0).round()` and `logical_size(mode, percent)`.
   - `crates/flamewm-wm-wayland/src/output_layout.rs:87-94` divides by that rounded percent.
   - `crates/flamewm-wm-wayland/src/input/pointer.rs:1432` then drops any point outside those rects
     (`hit_on_layout`, `output_layout.rs:217`). The drawn cursor uses the exact fractional scale
     (`cursor.rs:37-38`), so the two disagree on the right and bottom edges.
   - Example: scale 1.6667 gives percent 167. A 3840 px mode gives 3840 * 100 / 167 = 2299 logical,
     while the true size is 2304, so the rightmost 5 px have no hit owner. Scale 1.3333 gives percent
     133 and a 4 to 7 px overshoot.
   - Proposed fix: compute the logical size from the exact scale, `((mode as f64) / scale).round()`,
     in `drm/outputs.rs:1338-1339`. Keep `logical_size` for the existing percent tests. Add a test with
     1.6667 and 1.3333 on 3840 and 2560 modes.

2. (b) Ruled out: stale or coalesced X motion. `render-x11/src/app/events/event_loop.rs:494-549`
   consumes the newest contiguous same-window MotionNotify before `hit_test(motion.x, motion.y)`, so
   the hover and press point is the newest window-relative coordinate. Window-relative is correct
   there (`xmotion.x/y` are relative to the window). `pointer_sample_point` (`events.rs:435`) is
   unchanged. `ui-x11/src/lib.rs` pending-motion coalescing flushes before any press, key or
   reactor tick. It only delays absolute values, never changes them.

3. (b) Ruled out: X11 window origin or ConfigureNotify. The only V19 change at
   `wm-x11/src/wm/events.rs:51-54` adds a switcher hook before the unchanged `handle_configure_notify`.
   `zoom_transform.rs:106` is unchanged and uses root coordinates only for zoom. The
   `REACTOR_DEFERRAL_LIMIT = 64` deferral (`render-x11/src/app/events/window.rs:6,65`) only delays the
   reactor callback and does not change any coordinate.

4. (c) Ruled out: `CURSOR_EDGE_MARGIN = 256` (`drm/mod.rs`, added with `software_cursor_drawn_on`)
   gates scanout eligibility only. It is not applied to any coordinate.

5. Ruled out: literal grep. Added code contains no 20 or 24 px offset in any origin, hit or cursor path.
   The `24` hits are test fixtures (`drm/cursor_plane.rs` damage rect, `TAB_TITLE_CHARS`) and the
   `COALESCE_WINDOW` 20 ms timer.

### Verdict

No committed V19 change moves a window origin, a hit point or a cursor origin by about 20 px. The
strongest source-level candidate is finding 1, which is at most single-digit px at the far edge of a
fractional-scale secondary output. The 20 px symptom is therefore more likely a runtime value (scale,
hotspot, or the `XCURSOR_SIZE` 48 theme image) than a changed formula. Next evidence is unchanged
from the section above. Add one log line at `drm/outputs.rs:1338` printing `scale`, `percent` and the
rect, and one at `input/pointer.rs:1432` printing `location` when `hit_on_layout` fails. Read both
from one run.

Not traced: `render/mod.rs` layer and popup origin math, and `layer_shell` anchoring. They are outside
the owned files and were not in the V19 diff at the lines searched.

## Fourth pass: one-run diagnostic (source only, not built, not run)

Added, all behind `FLAMEWM_DEBUG_CURSOR=1` (default off; read once through a `OnceLock`; a disabled
site costs one cached bool test and formats nothing). Owned files only:

- `crates/flamewm-wm-wayland/src/cursor.rs`: `DEBUG_CURSOR_ENV`, `debug_cursor_enabled()`,
  `DebugSlot` (the rate limiter). Log sites: `cursor_origin` (line prefix `origin in`), `Cursors::elements`
  surface branch (`image kind=client-surface`) and named branch (`image kind=named:<icon>`).
- `crates/flamewm-wm-wayland/src/drm/cursor_plane.rs`: `plan_update` (line prefix `plane path=`). Every
  plane or software decision goes through it, so it reports the path, the plan (`PlaneMove`,
  `PlaneReload`, `PlaneHide`, `SoftwareDamage`), the origin it writes and the image size.
- `crates/flamewm-wm-wayland/src/input/pointer.rs`: `pointer_target`, before the `hit_on_layout` gate
  (line prefix `hit `). It prints the global logical pointer, the owning output index, the output-local
  point, `hit_on_layout`, and every layout rect as `(x, y, w, h)`.

Rate limit: each site has its own slot. A line prints only when its text differs from that slot's
last printed line and at least 1 s has passed since that print. A change inside that second is dropped,
so the final value of a fast motion may be missing. Every line starts with `flamewm-cursor-debug:`.

### Run recipe

1. Build with the normal flow once authorized (the flag adds no build inputs).
2. Start the session with `FLAMEWM_DEBUG_CURSOR=1` in the environment of the compositor process
   (`flamewm-wm` and everything it spawns, so `XWayland` inherits it). Keep the default
   `FLAMEWM_CURSOR_PLANE_MOVE` unset for the first run.
3. Stand the pointer on one known point, away from edges, on the primary output at scale 1. Take a
   screenshot. Move to a second known point. Take a second screenshot. Note the time of each capture.
4. Collect stderr: `grep flamewm-cursor-debug: <log>`. Keep the last `origin in`, `image kind=`,
   `plane path=` and `hit ` line from before each capture.
5. Repeat with the scale set to the V19 value (1.25 or 1.5) on the same points.

### Interpretation

Let P be `pointer_logical`, H the hotspot, s the scale. The correct tip pixel is round(P * s), because
the image top-left is `physical_origin = (P - H) * s` and the hotspot pixel sits `H * s` inside it.

- Measure the tip pixel in the screenshot and subtract round(P * s). A constant (dx, dy) across points
  and scales means the drawn image is displaced from `physical_origin`.
- If `physical_origin` equals round((P - H) * s) from the `origin in` line, the arithmetic is correct and
  the displacement comes from the image. Compare `size_logical` or `size_px` with `theme_size`
  (48 from `flamewm-wm/src/main.rs:632`) and with `hotspot_logical`. A hotspot that does not match the
  image size shifts the tip by the mismatch.
- For the plane path, `plan=PlaneMove { origin }` or `PlaneReload { origin, .. }` must equal the
  `physical_origin` of the matching `origin in` line. A mismatch means the plane write differs from the
  arithmetic. If only `plan=SoftwareDamage` lines appear, the pointer is drawn by the render path and the
  plane lines do not apply.
- If the tip is correct but the click lands 20 px away, compare the `hit` line. `pointer_global_logical`
  must equal the pointer the cursor used. If `hit_on_layout=false` at a point on screen, or
  `output_local_logical` is off by the output's origin, the fault is in the hit point, not the drawn cursor.
- No `plane path=` lines at all means `plan_update` was not reached in this run, not that the plane is
  correct. Record that and check which path `drm/mod.rs` took.

Record the chosen numbers as a table (point, scale, P, H, physical_origin, expected tip, measured tip,
offset) in this file. One run is enough to decide between image displacement, plane write, and hit point.
