# Named efficiency techniques, 2026-12-06 optimization pass

Each entry: name, where, what it saves, competitor source if any, status.
All entries below were written without compiling (user hold until 19:00) and are
UNVERIFIED until the first compile and a measurement on hardware. Append new
entries here; do not delete reverted ones, mark them REVERTED.

## Wayland

- **Refresh-bound scene cap** (`state/redraw.rs` `paint_interval`, `state/resize_pacing.rs`).
  Resize-grab scene builds are capped at the output refresh clamped to 30..60 Hz;
  trailing edge always paints. Hard backstop against event floods. Source idea: cosmic-comp configure gating.
- **Changed-rect-only grab repaint** (`input/pointer.rs` `resize_scene`).
  Move grabs paint nothing from motion (cursor plane only); resize grabs paint only when the rect changed.
- **Full-scene-only output pruning** (`drm/mod.rs`). `prune_dead_surface_outputs` runs only on full builds, not cursor-only frames.
- **Own-decoration band skip** (`model.rs` `band_drawn`). Client-side-decorated windows (Firefox) reserve no titlebar band on maximize, snap, drag, resize and skip decoration work.
- **Single-hit motion** (`input/keyboard.rs`). One `model.hit` per pointer motion instead of two.
- **Role-gated layer lookup** (`handlers.rs` `commit`). The layer-map lookup runs only for surfaces holding the layer role; toplevel, cursor and subsurface commits skip it.
- **Dock-only strut read** (`xwayland.rs` `refresh_dock_strut_ids`). Property events for non-dock windows skip three blocking X round trips.
- **Event-driven strut refresh** (`xwayland.rs` `Props.event_driven`). Dock reservations are re-read only on X property events, not on input paths. Risk: one loop turn of staleness.
- **Flat-glass scene-order skip** (`render/dock_backdrop.rs`). No scene-order Vec per full paint when glass is flat.
- **Allocation-free pointer walk** (`scene.rs` `walk_front_to_back`, `input/pointer.rs`). Hit target found without building the front-to-back Vec per motion. Risk: layer-map guard held during the visit closure.
- **Single-Vec surface elements** (`render/mod.rs` `surface_elements`). One allocation instead of two.

- **Visible-output frame callbacks** (`drm/events.rs` `refresh_throttle`, `rects_overlap`, `on_screen`; competitor: cosmic-comp `state.rs:1300`, kwin `surfaceitem_wayland.cpp:259`). Throttle is 9/10 of the output vblank period; toplevels overlapping no layout output get no callbacks. RISK: a window dragged fully off-layout gets none until it returns. Nested winit `send_frame_callbacks` (`render/mod.rs` ~1210) still hardcodes 16 ms.
- **Stable solid-element ids** (`render/mod.rs` `SolidKey`, `SOLID_SLOTS`, `stable_solid`). Backdrop, lock-cover and blue-light solids keep their smithay `Id`; the `CommitCounter` bumps only on geometry or colour change, so unchanged solids are no longer fully damaged each build. RISK: the slot map is never pruned.

- **Configure-on-ack gating** (`state/mod.rs` `flush_pending_configure`, `resize_configure_held`; competitor: cosmic-comp `grabs/resize.rs:177`). During a resize grab the newest geometry stays queued while the client has unacked configures (`XdgToplevelSurfaceData::pending_configures`); re-check at most every 16 ms; release clears the grab first so the trailing configure always goes out. RISK: a client that never acks stalls its live resize until release.
- **Scene build budget** (`drm/mod.rs` `BuildBudget`, `state/redraw.rs` `defer_scene_build`, field `State.build_budget`). Hard cap: 60 full-scene builds/s and 250 ms build time per rolling second; a refused build keeps `scene_dirty` and reuses the cached scene with the cursor swapped; cursor-only paints exempt. RISK: with no cached scene a refused build returns blank; budget starts empty so only a flood of early builds triggers it. Three unit tests written, not run.

## Render / shell

- **Rect-first hit test** (`flamewm-render-core/src/layout.rs` `hit_test_action`). Cheap rect test before the ancestor-walking visibility check.
- **Single-projection start hover** (`flamewm-shell/src/app/start_view.rs`). Start rows are built once per motion instead of about four times.
- **Region-damage menus** (`flamewm-render-x11/src/app/mod.rs`). Popup and dropdown roles use region damage by default.

## Shell

- **Unforced dock hover sync** (shipped uncompiled-then-compiled; behaviour not hardware-verified) (`flamewm-shell/src/app/dock.rs` `dock_pointer`). Hover no longer forces a full `sync_dock` rebuild per motion. RISK: relies on `sync_dock` being idle without auto-hide; verify dock hover/reveal behaviour after the first compile.
- **Lazy task-slot count** (`event_router/taskdrag.rs` Motion arm). The task visual-state Vec is built only when a drag is armed and moving.
- **Single-build start count** (`app/start_view.rs` `project_start_selection`). Visible count from one row build instead of two.

Researched, not done (shell): `hover_start_slot` still builds the full row Vec per motion (needs a non-allocating single-row helper); `set_task_insert_marker` rewrites on unchanged target; slot count recomputed per drag motion (cache at press); `output.clone()` per routed event in `route.rs`; `start_query.clone()` per projection. Not audited: taskbar status poll cadence, icon cache hit rate, quick-controls and D-Bus status modules. Details: scratchpad `audit-shell.md`.

## Render-core

- **Fast-hash glyph caches** (`flamewm-render-core/src/glyphs.rs`). Fallback, glyph and advance caches use `FastMap` instead of SipHash `HashMap`; hit on every glyph and advance lookup.
- **Pre-sized wrap buffer** (`text_layout.rs`). First line of each paragraph no longer regrows.

Researched, not done (render-core, ranked): double text layout per frame with no cross-frame memo (`paint.rs:195-213`, `layout/engine.rs:57-67`); greedy wrap re-measures the whole line per word (changes f32 rounding); `runtime_style_cow` clones the whole `Style` for overridden or hidden nodes; `group_opacity_factor` ancestor walk per style lookup; linear min-scan glyph eviction; glyph run walked twice in `rasterize_text_mask`; hover triggers a full layout (needs caller dirty tracking). Details: scratchpad `audit-render-core.md`.

## Desktop / services

- **REVERTED (failed vanished_ignored_names_are_pruned_on_settle): Prune-on-change ignore set** (`flamewm-desktop/src/downloads.rs` `Organizer::tick`). The `ignored` stat sweep ran every 100 ms settle tick over the whole Downloads baseline; it now runs only when new notes arrive or a name vanished.

## Researched, not done (services)

- Downloads settle loop: arm the wake at `changed_at + STABLE_AFTER` per file instead of a fixed 100 ms `POLL`.
- Widget `/proc` sampling every 4 s: skip memory/uptime when no visible widget needs them.
- `power_sysfs.rs` 60 s poll could be a udev or inotify event.

## Competitor comparison (report: scratchpad `competitors.md`)

Already in FlameWM: idle compositor with no timers, per-frame pointer motion batching, hardware cursor plane with cursor-only paints, 60/s resize pacing gate with trailing edge, commit-counter-gated desktop capture with a 100 ms throttle, GPU-side capture reduction, scanout with overlay planes.

Gaps, named, ranked by expected CPU gain (niri and picom are not in `.vendor/`):

1. **Configure-on-ack gating** (cosmic-comp `grabs/resize.rs:177`). FlameWM `state/mod.rs:851` sends a configure per size-changing paint; unacked configures pile up and the client redraws for each.
2. **Build-time budget cap** (design, no competitor source). At most 60 scene builds/s and 250 ms build time per second around the full-scene branch of `drm/mod.rs` `paint()`; cursor-only paints exempt. The hard barrier the user asked for.
3. **Visible-output frame callbacks** (cosmic-comp `state.rs:1300`, kwin `surfaceitem_wayland.cpp:259`). FlameWM `drm/events.rs:300-314` calls back every visible toplevel; the 16 ms interval is hardcoded instead of using the output refresh.
4. **GPU blur** (kwin dual-Kawase). FlameWM `render/backdrop.rs:591` blurs on the CPU and `:766` re-renders the whole output per capture. Needs GLES3 on Bay Trail confirmed.
5. **Stable solid-element ids** (smithay damage model). `render/mod.rs:108, 306, 832` create a fresh Id per build, fully damaging those rects every rebuild.
6. **Direct-scanout counter** (log smithay `primary_element` variant). `blue_light` overlay blocks scanout when enabled.
7. **Estimated-vblank scheduling** (cosmic-comp `surface/mod.rs:916`): latency, not CPU. Low.
8. Battery sysfs poll every 60 s (`control/mod.rs:305`): negligible.

## Researched, not done (needs a compiler or other files)

- Per-node command cache in `flamewm-render-x11/src/app/scroll.rs` `build_scrolled_paint_cached` so a hover rebuilds one row, not the scene.
- Drop `arrange()` from `work_area()` / `work_area_on()` in `state/mod.rs` (needs layer-change tracking).
- Dock-backdrop O(N^2) occluder build for translucent glass (`render/dock_backdrop.rs`).
- Hover dispatch dedupe for non-radial nodes (needs a node-level radial flag).
- `sync_xwayland_stacking` re-run on every focus change (pinned by `state/tests.rs`).

## Verification status (2026-12-06 wrap-up)

After the 19:00 hold was lifted by the user, `cargo check --workspace` and `cargo test` for wm-wayland (drm feature), render-core, render-x11, shell and desktop passed. Fixes needed: `BuildBudget` moved to `state/build_budget.rs` (the `drm` module is feature-gated); `projection` re-exports `start_program_row_at` / `start_program_row_count`. Reverted: the `select_panel_output(&output)` signature change (broke `public_panel_routing`) and the downloads ignored-set prune. NOT measured on hardware: every CPU claim here is a static estimate until profiled on the Coradir G5.

Per-agent technique docs written by OpenCode runs (some runs were aborted mid-pass; read each with that in mind): `docs/perf/TECHNIQUES-wayland-render.md`, `TECHNIQUES-render-x11.md`, `TECHNIQUES-wayland-input.md`, `TECHNIQUES-x11-wm-services.md`, `TECHNIQUES-shell.md` where present.

## Popup translucency contract (2026-12-06, goal items 1-5)

- **Single compositor-owned popup path** (`render-x11 surface_controller/backdrop_shape.rs` `install_popup_backdrop`). Every translucent popup (taskbar and desktop context menus, volume mixer, start menu, quick controls, OSD) goes through this one function. On a compositing session it now (a) keeps the buffer transparent, (b) sets `app.dock_corner_radius` so the X shape mask is the exact rounded rect instead of paint coverage (the black-corner cause once `surface_backdrop` stopped being installed), and (c) publishes `max(radius, 1)` as `_FLAMEWM_DOCK_CORNER_RADIUS`, because a non-zero radius is the compositor's only signal to draw the blurred tile (`unmanaged_backdrop_tile`); a square-rooted popup previously published 0 and lost its blur. UNVERIFIED on hardware until the 0.2.4 build is run.
