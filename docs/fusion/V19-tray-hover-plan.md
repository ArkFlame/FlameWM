# V19 tray and taskbar hover: why render-x11 plans Full

Status: analysis only, static reading, nothing built or run. No code changed.

## Mechanism

A hover on a taskbar/tray icon reaches `plan_region_paint` (`crates/flamewm-render-x11/src/app/damage_plan.rs:440`)
through `render.rs:349-377`. The gates run in this order, and the first failing gate names the Full reason:

1. `viewport_changed` (damage_plan.rs:450)
2. `backdrop_or_clip` (453): `window_backdrop_pixmap` present and changed, or a non-empty `clip_stack`
3. `surface_backdrop_changed` (456)
4. `full_latched` (459)
5. `base_invalid` (462)
6. `no_previous_commands` (465)
7. Diff (475): identical lists skip when `interaction_only`; otherwise `no_local_diff` when a changed pair has no bounds
8. `region_disabled` (491): not reached for hover, since `render.rs:356` sets `enabled = self.region_paint || interaction_only`
9. `new_commands_ineligible` (494): `region_eligible(new, scale, translucent)` fails
10. `scaled_paint_path` (511), then `old_commands_ineligible` (514)

Hover is `interaction_only`, so the region path is open. The blocking gate for a taskbar is step 9.

## Blocking command kinds

`region_supported` (damage_plan.rs:349) admits only:
- rect fills and strokes, and `ScrollbarThumb`, when opaque (or when `translucent`)
- `Text` when opaque (or when `translucent`)
- `Image` and `TextShadow` only when `translucent`
- `PushClip`, `PopClip`, `ScrollbarTrack` (no pixels)

Everything else is refused, and `NodeBackdrop` is the one that matters here.

- **`NodeBackdrop` (blocks every taskbar hover).** `paint.rs:130-143` in render-core emits one for any element or image
  node with a background alpha below 255 and a registered blur. The shell sets that on every surface root:
  `flamewm-shell/src/settings_projection/glass.rs:61-78` (`apply_surface_glass` calls `document.node_backdrop(root, Some(blur))`).
  The panel root is therefore a `NodeBackdrop` covering the whole panel rect. `supported_bounds` (161) and
  `command_bounds_at` (241) return `None` for it, so `region_supported` is false and `region_eligible` fails regardless of
  where the hover change sits. Only the new list is checked for this (step 9), so the Full happens even when the
  backdrop itself is unchanged.
- **Translucent fills, strokes, text, images, text shadows.** Admitted only when `translucent` (`region_translucent`,
  render.rs:365, damage_plan.rs:649). Taskbar icons are `Image` commands, so a window backdrop pixmap that changed
  since the last paint forces `backdrop_or_clip` instead.
- **Shadows.** `PaintCommand` has no box-shadow kind. Shadows are only `TextShadow`, which is backdrop-blended.
- **Scale.** `region_eligible` requires `region_scale_allowed(scale)` (damage_plan.rs:379): scale 1.0, or
  `FLAMEWM_RENDER_REGION_SCALED=1`. At a DPI scale other than 1 without that variable, the planner reports
  `new_commands_ineligible` with `first_unsupported=None`. That label is misleading: the real cause is the scale.
  Also `scaled_paint_path_active` refuses scaled regions on the GPU and tile paths.
- **Clip.** `PushClip`/`PopClip` are supported. The runtime `clip_stack` (render.rs:361) is different: any non-empty
  stack forces `backdrop_or_clip`.
- **`ScrollbarTrack` in a changed pair.** `command_bounds_at` returns `None` for it, so a change touching one
  gives `no_local_diff` (diff path, step 7), even though it draws nothing.

## Dirty rect

`diff_commands_at` (damage_plan.rs:1533) unions the `command_bounds_at` boxes of changed pairs, old and new. Device
space: scaled by `scale`, plus a 1 px guard at non-unit scale, plus a 1 px pad on images, and a
`device_grown` pad on fills and strokes. `Text` is `x-size .. viewport.width+size` horizontally, so any text change
dirties a full-width band, not just the glyph box (damage_plan.rs:252-263).

## Why extending NodeBackdrop support is not a pixel-identical fix

Its bounds are computable (`node_device_rect`, surface_backdrop.rs:503). A bounds-only extension, though, is not
equivalent:
- `paint_node_backdrop` captures the backbuffer inside the node rect at its z position (surface_backdrop.rs:612-620).
- Region replay (`paint_region.rs:156-169`) only restores and redraws the diff region. Pixels of the node rect outside
  that region hold the final previous frame, including later-z icons. The blur would sample them, while a full
  paint samples the intermediate state. The result is a visible ghost in the glass near the icon.
- So exactness needs a closure: any `NodeBackdrop` intersecting the change union must be fully inside the region.
  For the panel root that is the whole panel, so the region equals the viewport and the change is a Full repaint in
  effect. There is no saving to gain at this level of change.

A real fix therefore needs an architectural change (for example, a panel that is not one full-window backdrop, or a
different glass source). It is outside damage_plan.rs.

## What to look for at runtime (`FLAMEWM_DEBUG_PLAN=1`)

- Expected for a taskbar hover:
  `FLAMEWM_PLAN full reason=new_commands_ineligible scale=1 translucent=... commands=N first_unsupported=NodeBackdrop { rect: ..., radius: ..., blur_percent: ..., opacity: ..., node: ... }`
- Scaled panel: `reason=new_commands_ineligible scale=1.25 ... first_unsupported=None` (scale gate).
- Window backdrop changed: `reason=backdrop_or_clip`.
- Surface backdrop swapped: `reason=surface_backdrop_changed`.
- Diff-level: `reason=no_local_diff` (a changed pair with no bounds, e.g. `ScrollbarTrack`).
- Success would print `FLAMEWM_PLAN region area=... rect=WxH+X+Y`. None is expected for the panel while its root is a `NodeBackdrop`.

## Options (not taken)

1. Make the panel root not a `NodeBackdrop`, using a non-blur glass or a pre-blurred fill texture. Changes the visual,
   so it needs a decision.
2. Implement the closure above. Gains nothing when the root covers the window.
3. Raise the scale gate for taskbars via `FLAMEWM_RENDER_REGION_SCALED` after checking `scaled_paint_path_active`.
   This is a configuration change, not a code change.

Status for this slice: BLOCKED for a region-path fix inside damage_plan.rs. The mechanism is identified and documented.
