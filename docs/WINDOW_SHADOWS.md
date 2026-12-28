# Window shadows

The `windowShadows` setting casts a soft shadow under floating windows. It is
**off by default** and stays off until the owner changes it (owner order #454).

## Parameters

Shared policy: `crates/flamewm-render-core/src/window_shadow.rs`. Both backends use it.

| Parameter | Value | Source |
|---|---|---|
| Reach at 100% | 14 px beyond each frame edge | `SPREAD_LOGICAL` |
| Reach scaling | `spread = round(14 × titlebar_px / logical_titlebar)`, clamped to 1..=42 | `spread_px` |
| Peak darkening | 0.20, identical for active and inactive | `PEAK` |
| Falloff | `PEAK × t²`, `t = 1 − d / spread` (zero at `spread`) | `alpha_at` |
| Offset | none (centred on all four sides) | `OFFSET = 0` |
| Corner radius | the frame's own scaled corner radius | `scaled_corner_radius` |

The reach scales with the titlebar ratio exactly as the corner radius does, so
the shadow keeps its proportions at 125% and other scales.

## Precedent

KWin/Breeze, `.vendor/breeze-main/kdecoration/breezedecoration.cpp`
(`s_shadowParams`, `g_shadowStrength`, inactive opacity):

- Breeze Large (its default): offset y=12, blur 48 at opacity 0.8, plus blur 24 at opacity 0.2 with offset y=-6.
- Breeze inactive windows use opacity 0.5 (`shadowOpacity = isActive ? 1.0 : 0.5`).
- The cut-out is a DestinationOut rounded rect (radius `scaledCornerRadius + 0.5`, inner rect shrunk by 2 px).

Deviations, and why:

- **Reach 14 px, not 48.** On X11 each reshade darkens a snapshot of the area the shadow covers, so area is paid on every reshade. 14 px keeps that cost bounded and still reads as a shadow.
- **No offset.** The shadow is centred; a downward offset needs a larger ring to stay visible.
- **One layer.** A single quadratic falloff gives the same soft edge at a fraction of the work of two blurred layers.
- **Equal peak for active and inactive.** Focus does not change the pixels, so focus changes never trigger a reshade. Breeze's inactive dimming is not reproduced.

Breeze's source does not show a maximized/tiled exclusion. That rule is KWin policy and is implemented here (see Eligibility).

## Eligibility

A window casts a shadow when all three hold (`window_shadow::casts_shadow`):

1. It is visible.
2. Its frame is rounded: `Floating` placement only. Snapped/tiled, maximized and fullscreen frames are square and edge to edge, so they cast none.
3. Its kind is a normal or utility window. Docks, desktop windows and popups never cast one.

Dialogs are normal windows, so they are covered.

On Wayland the check is `shadow::casts`: a managed window that is not minimized, whose mode is `Normal`, and that is not an inferred borderless cover (`Managed::borderless_cover`). Client-side decorated windows do cast one, because their frame is the client rectangle, the same rectangle the outline ring traces. A client that draws its own shadow gets a second one beneath it; this is accepted, not hidden.

Focus does not change the cast, so a focus change repaints nothing new.

## Backends

- **X11** (`crates/flamewm-wm-x11`): implemented. `frame/shadow.rs` holds the pure shading, planning and nine-slice geometry; `wm/shadow.rs` owns the override-redirect shadow windows. Toggling the setting applies live: reconcile runs every reactor turn, and with the setting off every shadow is destroyed.
- **Wayland** (`crates/flamewm-wm-wayland`): implemented. `render/shadow.rs` holds the cache and the element builder; `render/titlebar.rs` (`Decorations`) owns the setting and the per-window emit helper; `control/mirror.rs` pushes `windowShadows` from the settings snapshot and runs a full redraw on a change. In `render/mod.rs` the cast is pushed beneath each window's group (after its elements, outside the occluder scan). A window that the scene skips as covered, or that is off the output, still emits its cast so the edge that reaches a visible area is not lost. A transitioning window emits none, because its frame is out of the scene. The buffers are logical pixels that the renderer scales, so the reach is `SPREAD_LOGICAL` (14) logical px at every scale.

## Known limitation (X11)

Without a compositor the shadow is a darkened snapshot of the desktop beneath it.
It falls on the desktop and not on other client windows that overlap the frame's
neighbourhood. This is inherent to the design.

## Cost

- Zero when disabled: no shadow windows, no snapshots.
- Motion never reshades. A drag slides the existing window (`plan_shadow` → `Move`); one reshade happens after the frames settle.
- Reshade only when the shadow's shape (radius or reach), size, membership, backdrop or root generation changes.
- Shading is table-driven (`shadow_keep_table`, sized by `MAX_SPREAD`).
- Wayland: the pieces are size-independent. A corner is `radius + spread` square and an edge is constant along its length, so each edge is rasterised two pixels long and stretched when placed. A resize moves and stretches the cached buffers (about 11 KB per window at radius 12) and rasterises nothing. Only a change of the effective corner radius rebuilds them. A `Decorations` owner keeps one set per window, so every element keeps a unique buffer id for damage tracking.
- Wayland damage: a move, resize, unmap or setting change takes a full scene repaint (`request_paint`). Scoped repaints (content and titlebar changes) cannot move a cast, so they need no shadow region.
- Multi-GPU offload is refused while shadows are on (`offload_scene_safe`), because the cast is a glow-only memory element like the outline ring.
- Direct scanout: the gate (`scene::covering_fullscreen`, `scanout_overlay_veto`) reads scene items, not render elements, so a cast does not change it. A cast can sit above a fullscreen window only when a floating window sits above it too, and that window is a scene item above the fullscreen one, which already blocks scanout.

## Tests

- `window_shadow.rs`: default constants, spread scaling, alpha profile, eligibility truth table, damage extent, nine-slice tiling and corner geometry.
- `frame/shadow.rs`: shading profile and corners, planning (first sight, motion, settle, root change, focus independence), nine-slice spans.
- `wm/shadow.rs`: eligibility per window kind and placement; shadow geometry follows the frame during drags.
- `live_settings.rs`: default off, and an explicit `true` is honoured.
- `render/shadow.rs`: eight pieces per radius, never the centre.
- `backend_matrix_tests.rs`: `windowShadows` is served on Wayland, so it is no longer an exception.
- `platform/settings/tests.rs` `window_shadows_default_off_round_trip_and_apply_outside_the_windows_switch`: default off, and an explicit `true` applies even with `windowsCustom` off.

These tests were written but **not run** (the night-coder rule forbids builds and tests). The Wayland path was checked by reading the source only, so no frame has been captured.
