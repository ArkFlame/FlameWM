# V19 taskbar and tray hover damage (source read, not compiled)

Scope: pointer hover over one taskbar or tray slot in the panel surface. Source-only review; no build, no
test run, no capture. Every claim below is from reading the cited lines.

## Path traced

1. Pointer motion sets `self.interaction.hover` (`crates/flamewm-render-x11/src/app/events/event_loop.rs:562`,
   `:678`) and calls `mark_input_repaint`. Document damage is not touched.
2. `redraw_if_dirty` (`app/render/frame.rs:91`) sets `skip_eligible` for input-only frames and calls `redraw`.
3. `redraw` (`app/render.rs:229`) rebuilds the command list with the new interaction state. The `:hover` CSS
   (`ui/shell/flamewm.css:139`: `.task-button:hover, .task-slot:hover, .tray-button:hover, ...
   { background: var(--hover-fill); border-radius: var(--r-md); }`) changes one `FillRect` per slot. Those
   rules set no border, no shadow, no outline and no text shadow.
4. The planner compares old and new command lists (`damage_plan.rs` `diff_commands_at`, ~`:1590`). Damage is
   the union of the old and new device bounds of every changed command. The `SurfaceDamage` rects and
   `paint_halo` (`render-core/src/model/damage.rs:470`, `:733`) do not feed this path. `plan_redraw` that
   consumes `SurfaceDamage` is `#[cfg(test)]` (`damage_plan.rs:69`), and `redraw_if_dirty` only uses it to
   latch Full.
5. `plan_region_paint` (`damage_plan.rs:533`) then applies the gates: `enabled` is `region_paint || interaction_only`
   (`render.rs:357`), so hover is always on the region path. Then `region_eligible`, the scale gate,
   `node_backdrops_replayable`, `region_supported_all(old)`.
6. `paint_regions` (`app/render/paint_region.rs`) clears the region, restores the surface backdrop, replays
   every command whose bounds intersect the region under a destination clip, then copies the region to the window.

## Answer 1: damage rect versus slot rect

- Slot rect: `.task-slot` / `.tray-button` are 42 px / 30 px wide, 100% high (`flamewm.css:137`, `:165`).
- Damage for the fill change: `command_bounds_at` for `FillRect` is the box grown by `radius + 2 px`
  (`damage_plan.rs` `device_grown`, `pad = ceil(reach) + 2`). That is slot plus about 2 px, which covers the
  rounded corner and anti-aliasing. Not over-damaged.
- Halo: the hover adds no paint outside the box, so halo 0 is correct. There is no ghost from a clipped halo on
  the live path, because the diff bounds old and new commands and paints only what the planner names.
- Latent, not on the live path: `resolve_node_damage` (`render-core/src/model/damage.rs:733`) sizes its halo from
  the current interaction state only, so a hover that enlarged a halo would leave the old halo undamaged when it
  ends. It does not reach the present path for hover, so it is recorded, not fixed.
- Full-panel over-damage: YES, provable by reading, in separate-mode taskbars. The panel paints each capsule with
  a translucent fill and a node backdrop (blur). `projection/panel.rs:241-267` sets `node_backdrop` for
  `start-capsule`, `tray-group`, `clock-capsule`, `workspace-pager` and `task-slots`. DOM order in
  `ui/shell/panel.html` is start, task-slots, workspace-pager, tray-group, clock-capsule. The old rule
  `node_backdrops_replayable` required every changed command to come after the last `NodeBackdrop` in the list.
  Any hover on a task slot, the workspace pager or the tray then has a later glass (clock or tray) and is refused,
  so the frame falls back to `Full` with reason `node_backdrop_unreplayable`. Hover on the clock or show-desktop
  stays region. Unified mode sets no node backdrops, so it is unaffected. This matches the reported full-panel
  repaint on hover. Measurement still needed: `FLAMEWM_DEBUG_PLAN=1` prints `FLAMEWM_PLAN full reason=...`.

## Answer 2: NodeBackdropCache replay

- The replayed blur is computed over the whole clipped capture rect (`paint_node_backdrop`, `surface_backdrop.rs:608`),
  not over the region. Replay blits that pixmap clipped by the destination clip (`paint_node_backdrop_cached`,
  `surface_backdrop.rs:695`). The kernel never runs on the region, so the region clip cannot shrink the blur
  source. The cache key pins rect, clip size, radius, blur and opacity. The source pixels are not compared on
  replay (`cached()`, `surface_backdrop.rs:456`).
- Therefore replay equals a fresh Full blur exactly when the pixels inside the clip rect equal the ones the entry
  was blurred from. The planner proves that from commands, not pixels.
- Wallpaper and window-behind changes: a changed surface backdrop uploads a new pixmap, and the planner compares
  pixmap identity (`render.rs`, `surface_backdrop_unchanged`). A changed window snapshot is caught by its
  generation (`window_backdrop_unchanged`, `window_backdrop.rs:668`) through `backdrops`. Both force Full. Verified.
- DEFECT FOUND (fixed): `surface_backdrop_unchanged` treated a removed surface backdrop as unchanged
  (`None` => `is_none_or` true). The backbuffer was painted over the removed pixmap, so a region paint would
  restore nothing and leave stale snapshot pixels outside the region. Fixed in `render.rs` (see Changes).
- The old replay rule was conservative but correct. The new rule (below) keeps the same soundness argument
  per step: pixels outside the affected set are equal between old and new lists after every command before the
  glass, so the clip the blur samples is unchanged.

## Changes (source only, not compiled or run)

1. `crates/flamewm-render-x11/src/app/damage_plan.rs` `node_backdrops_replayable` (`:392`): now refuses a
   replay only when a changed or unchanged command painted before a glass reaches the glass clip. It takes
   `viewport` and `scale`. Call site at `:607`. Changed glass, changed no-pixel commands, and unbounded commands
   still refuse. Unchanged commands over changed pixels propagate the affected set. Tests in
   `node_backdrop_replay_tests` updated: a disjoint change now replays, an overlapping change refuses, a
   propagated change refuses, a resized glass refuses. Expected impact: hover over task slots, pager or tray keeps
   the region path in separate mode.
2. `crates/flamewm-render-x11/src/app/render.rs` (`:346`): `surface_backdrop_unchanged` returns false when the
   backbuffer was painted over a surface backdrop that has since been removed.

## Not proven

- Compile and test status: UNVERIFIED. Run the canonical scheduler gates (`test --offline`) for
  `flamewm-render-x11` and read the new tests before claiming PASS.
- Whether the panel is window-backdropped and therefore `translucent` is false on hover: not read here.
  If it is, the region path is refused for translucent slot fills and the over-damage is elsewhere.
- Visual result: no frame has been captured. Hover must be captured in separate mode with
  `FLAMEWM_DEBUG_PLAN=1` (expect `FLAMEWM_PLAN region` rather than `full reason=node_backdrop_unreplayable`).

## Evidence to collect with FLAMEWM_PARANOID_DAMAGE=1

`FLAMEWM_PARANOID_DAMAGE=1` (`app/render.rs:490`, `app/paranoid_damage.rs`) keeps the region frame, presents
a full repaint, and compares the two backbuffers pixel by pixel (`paranoid_compare_full`). Running hover over
every task slot, the tray, the pager and the clock in separate mode, with glass on, would prove:

- zero mismatch between region and full pixels for each hover transition (proves the replay equivalence and the
  `RestoreBackdrop` base), and
- which hover transitions still fall back to Full after the fix (expect none for clock and show-desktop only).
