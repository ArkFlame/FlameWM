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
