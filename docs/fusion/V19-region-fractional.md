# V19: region (partial) repaint at fractional and HiDPI scale

Status: NOT ENABLED. Source-only analysis; nothing built or run.

## Problem

`region_eligible` (`crates/flamewm-render-x11/src/app/damage_plan.rs`, `scale == 1.0` gate)
forces `RedrawPlan::Full` at any scale other than 1.0. A taskbar or tray hover at fractional or
HiDPI scale therefore repaints the whole surface.

## Why the gate exists (from the code comment at damage_plan.rs ~288-296)

`command_bounds` and `pixel_region` treat logical coordinates as device pixels. Outward rounding
of `rect * scale` would bound fills, but text, image and shadow bounds, and the XRender clip
paths, have no device-space proof. The comment is accurate. Each finding below was checked by
reading the code.

## Blocking facts (each one is a path that is not proven)

1. **Bounds are logical.** `command_bounds(command, viewport)` (damage_plan.rs ~188-246) takes no
   scale. Every arm (fills, strokes, scrollbar thumb, text, image, text shadow) computes a logical
   rect. The paint path draws in device pixels, so the bound is wrong at scale != 1.
2. **Fills are rounded per edge.** `paint.rs` FillRect/StrokeRect use `scale_rect`, and
   `primitives.rs:116 snap_device_rect` rounds each edge with `.round()`. Outward floor/ceil of the
   scaled rect plus a 1 px guard covers this (error is at most 0.5 px per edge). Provable.
3. **Stroke width is clamped in device space.** `paint.rs:105` uses `width * scale`, and the
   stroke path clamps to 1..=8 px device (`damage_plan.rs:719` for the coverage path). When
   `width * scale < 1` the device width becomes 1 px, which the logical `width.max(radius)` reach
   does not model. The reach must be computed in device space: `max(clamp(width*scale,1,8), radius*scale)`.
4. **Text geometry is scaled.** `paint.rs:361-363` sets `x, y, size` to `* scale`. The text bound
   in `command_bounds` uses the logical `size` (`y - size`, height `3*size`). It must use
   `size*scale`. The Xft path also crops by hand (`paint.rs:379-390` uses `region_text_clip`), and
   the region clip rounds `stack_bounds` with `.round()`. The crop must be proven in device pixels.
5. **Text shadow pad uses logical blur.** `command_bounds` pads with `blur_radius.clamp(0,8)*3`.
   The paint path uses `radius = (blur_radius*scale).clamp(0,8)` (`paint.rs:326`) and `size*scale`
   (`paint.rs:323-325`). The pad must be derived from the device radius. The fallback glyph
   (`paint.rs:340-349`) is drawn at `x/scale`, which is a second geometry that must be bounded.
6. **Images.** `command_bounds` pads the logical rect by 1 px. The paint path uses
   `snap_device_rect` (`paint.rs:163`) and resampling (`images.rs`). The device rect must be used,
   and the resampling footprint (kernel support) must be bounded. Not written.
7. **Scrollbar thumb radius.** `paint.rs:296-297` uses `3*scale`. The bound uses a fixed 3.0 logical.
8. **Validation and diff use the same logical bounds.** `paint_regions` (`paint_region.rs` ~93-98)
   validates with `command_bounds(command, viewport)` with no scale. `diff_region_any`
   (damage_plan.rs ~1327) takes `viewport` only. Both need scale plumbed in. The equivalence tests
   in `region_equivalence_tests.rs` and the in-file tests in damage_plan.rs assume scale 1.
9. **GPU frames are not region-aware.** `paint_full.rs:59-65` paints the full frame through
   `paint_full_gpu` when `render_acceleration() == Gpu`. `paint_region_commands` (paint_region.rs)
   has no GPU check and always uses the CPU `paint()`. A region frame on a GPU build would mix a
   CPU-painted region into a GPU-painted backbuffer. This is unproven and is a blocker on its own.
   Region must be refused when the GPU path is active, or the GPU path must support region clips.
10. **Consumers.** Backbuffer restore, `XCopyArea` (paint_region.rs Copy op), and XRender
    `set_destination_clip` all take the device `PixelRegion`. They are consistent with each other
    only if the planner emits device rects. `present.rs` `restored()` and `base_valid` already assume
    region frames break Expose restore. That behaviour does not depend on scale.

## Proposed design (not implemented)

1. Add `pub(crate) fn device_pixel_region(rect: Rect, scale: f32, viewport: (u32,u32)) -> Option<PixelRegion>`
   that maps `rect * scale` with floor min / ceil max, clips to viewport, and adds a 1 px guard.
   Pure, testable on the host, and the only rounding function used by every bound.
2. Thread `scale` into `command_bounds`, `supported_bounds`, `diff_region_any`, and
   `paint_regions` validation. Every arm computes its bound in device space, using the same
   transforms as `paint.rs` (scale_rect, size*scale, radius*scale, device stroke width clamp,
   device blur pad, `snap_device_rect`, scrollbar `3*scale`).
3. Refuse region when `render_acceleration() == Gpu` (or port the GPU path to region clips).
4. Keep `region_eligible` as the single gate. Remove the `scale == 1.0` check only in the same
   change that adds the device bounds, and add in-file tests for: fractional scale 1.25 and 1.5,
   1-px stroke at 0.5 scale, text at 1.25 with a 1 px guard, image at 2.0, and a shadow with blur.
5. Enable behind `FLAMEWM_RENDER_REGION=1` first. Measure the taskbar hover frame with
   `FLAMEWM_PLAN` and the region counters before the default flips.

## Decision

Not enabled in this change. The planner still returns `Full` at scale != 1.0, unchanged. Items 4
(text), 5 (shadow), 6 (image), and 9 (GPU) have no device-space proof, and nothing was compiled or
run, so the in-file tests cannot be trusted yet.
