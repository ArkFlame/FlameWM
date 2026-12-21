# opt-render-x11-b: analysis (no code change, 2026-12-21 night pass)

Status: analysis only. No cargo run (before 09:00 rule). Code not edited.

## Cost composition by reading (static, not measured)

- Scroll path (render-core): every wheel/thumb scroll ends in `touch_light()` (model/document.rs:933), which bumps
  `layout_revision`, clears the layout patch set and sets `dirty.full = true`. That forces a relayout and a Full damage
  decision, even for `apply_scroll_delta_in_viewport` (model/interaction.rs:265), which calls `mark_dirty(Region(viewport))`
  AFTER `touch_light` already latched `dirty.full`. The region is therefore dead: `take_incremental_damage_transformed`
  (model/damage.rs:967) returns Full on `dirty.full`. Largest single share for scroll-heavy frames.
- Backdrop (render-core damage.rs): any node backdrop forces Full; not analysed further.
- Region paint for Normal windows (render-x11 app/damage_plan.rs:871-880, app/render.rs:509): `region_paint_role_default`
  enables region paint only for Desktop, PopupMenu, DropdownMenu, Dock. Normal windows are Full every frame unless
  an `override_value` (damage_plan.rs:857) is set; its env name was not checked. render.rs:509 `enabled: self.region_paint || interaction_only`.

## Item (a): scroll without relayout / Full (proposed, NOT implemented)

Idea: a scroll-only path that (1) does not bump `layout_revision` or clear `layout_patch`, (2) does not set `dirty.full`,
(3) records `SurfaceDamage::Region(viewport)` only, with `revision` bumped so the incremental check sees a change.
Proof obligations before implementing:
- Layout must not read `scroll_offsets` (check `layout/engine.rs` `scroll_content_extent` and `scroll_metrics` callers;
  if layout clamps children by offset, the claim fails).
- `take_incremental_damage_transformed` requires `new.revision == self.revision`; a scroll that keeps layout but changes
  paint needs the same `LayoutResult` revision logic re-checked, otherwise the path falls back to Full (safe but no gain).
- Paint of descendants uses the offset only via clip/translate in `paint.rs` (`scroll_clip`, line 71).
- Stale pixels: the viewport rect must cover the scroll container's clip rect in surface coordinates, including the
  scrollbar. Not verified.
Not done tonight: the Start-menu blank-rows investigation makes any damage reduction a risk; this needs a compile and a
frame diff (before/after PNG pixel equality) first.

## Item (d): region paint for Normal windows (NOT enabled)

Not provable tonight. The region path replays commands only for changed rects, so it depends on the Expose handler and
the Skip logic repainting every exposed area from the cached command list. Those paths were not read in this pass. Enabling
it by default for `X11WindowRole::Normal` would change which pixels are rewritten on Expose and after window
restacking. Do this only after: (1) reading the Expose and Skip code, (2) a frame diff of Normal windows with region paint
on versus off across scroll, hover, and overlap sequences, (3) the Start-menu blank-rows bug is closed.

## Unfixed ideas (in priority order)

1. Make the scroll viewport region effective: do not latch `dirty.full` in the scroll path (item a above).
2. Per-frame scratch reuse in paint/layout (item c): not started; needs a read of `paint.rs` allocations.
3. Style-resolution cache keyed by revision: not started.
