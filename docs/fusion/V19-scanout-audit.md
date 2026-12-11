# V19 direct-scanout audit (source-only)

Status: findings 1-4 implemented in `crates/flamewm-wm-wayland/src/drm/mod.rs`. Source-only: not built,
not run, no gate evidence. Verify with the canonical gates before relying on it.

Note: the earlier version of this file held only a header and a broken tool pointer. The original
finding texts were not recoverable from it, so the findings below are restated from the V19 brief.

## Landed

1. **Software cursor is not scanout-eligible.** `ScanoutEligibility` gained `cursor_hardware`, set from
   `state.cursors.path() == CursorPath::Hardware` (the same path `paint` feeds `frame_flags`). A
   `Software` path returns the distinct reason `software_cursor`. A hardware cursor plane keeps the
   frame eligible, so the hardware-plane path is unchanged.
2. **Opaque region honoured.** `surface_opaque` reads the committed `SurfaceAttributes::opaque_region`
   alongside the buffer format. `opaque_candidate(buffer_alpha, region_covers, opacity, blur)`:
   `Some(false)` is opaque as before; `Some(true)` (ARGB) is opaque only when `region_covers` holds;
   `None` is never opaque. `region_covers` is a conservative test over Smithay's `RegionAttributes`
   (`third_party/smithay/src/wayland/compositor/mod.rs`): one `RectangleKind::Add` rectangle spans the
   surface and the region has no `Subtract` rectangle. Smithay's own `contains` is point-only, so it is not
   used. The extent is the surface's own size from `renderer.surface_size()`, read in `surface_opaque`. With no
   renderer size, `covers` is false.
3. **Rejection table sized from the reasons.** `REJECTION_REASONS` lists all 20 reason strings and
   `REJECTION_SLOTS = REJECTION_REASONS.len()` sizes `PresentationStats::rejections`. It was 14 slots
   for 20 reasons, so the last six were silently dropped. The test `rejection_table_holds_every_reason`
   checks that every listed reason is counted.
4. **Hold reset on `plane_not_assigned`.** When a scanout-requested frame comes back as
   `PrimaryPlaneElement::Swapchain`, `out.scanout_hold` is reset to `ScanoutHysteresis::default()`, so
   re-entry needs `SCANOUT_ENTER_FRAMES` consecutive eligible frames again.

## Unchanged

Alt+Enter, 0.2.47 fullscreen behaviour, VRR hold (`vrr_exit_frames`), and capture paths are not touched.
The reason order in `scanout_eligible` is unchanged; `software_cursor` is checked last.

## Risks

- `software_cursor` makes every output without a hardware cursor plane (`CursorPath::Software`:
  `FLAMEWM_CURSOR=software`, no plane, no ARGB8888, zero cursor size) ineligible for scanout. Those
  outputs lose primary-plane scanout that they had before. This is what finding 1 asks for, but it is a
  visible perf change on such hardware.
- The opaque-region test uses the surface's own size (`renderer.surface_size()`), not the window's logical
  rect. If that size is unavailable, `covers` is false and the surface is not treated as opaque (composite),
  which is the safe direction.
- Tests added: `opaque_region_covering_the_surface_makes_an_argb_buffer_opaque`,
  `rejection_table_holds_every_reason`, and a `software_cursor` case in
  `direct_scanout_precheck_rejects_every_composited_case`. They have not been compiled or run.
