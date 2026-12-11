# V19 WM X11 chrome and per-event trace (source-only, read-only)

Scope: `crates/flamewm-wm-x11/src` and `crates/flamewm-platform/src/host/displays.rs`,
`crates/flamewm-platform/src/services/display/`. No builds, no git writes, no edits to source.
Question: while a fullscreen game runs at 60+ fps, which WM work runs per game frame or per
client event.

## Top findings

1. **No per-frame chrome repaint.** `flush_deferred_chrome` (`wm/paint.rs:82-96`) returns at once
   when `chrome_deferred` is `None` (`paint.rs:86-88`). That field is set only in
   `paint_chrome_paced` (`paint.rs:66-79`) when `is_moving(client)` (`paint.rs:51-55`), i.e. an
   interactive move session. A fullscreen game cannot start one. Cost: one `Option` check per
   reactor turn (`wm/event_loop.rs:129`). Not removable and not a cost.

2. **Fullscreen has no chrome band, so titlebar paint returns early.** `extents_for` returns 0/0
   for fullscreen (`wm/window_state.rs:42-45`). `paint_chrome` then returns at
   `paint.rs:218-221` (`titlebar_height == 0`). Only `paint_outline_overlay` runs first
   (`paint.rs:206`).

3. **Per-Expose cost on a fullscreen client (compositor sessions only).** `Event::Expose`
   with `count == 0` calls `paint_chrome` and `try_start_open` (`wm/events.rs:59-70`). With a
   compositing overlay available, `paint_outline_overlay` (`paint.rs:491-518`) runs
   `refresh_outline_overlay` and `outline_strips(...)` (a per-call CPU rasterise/allocation) on
   every Expose. `outline_spec` (`paint.rs:431-448`) does NOT check fullscreen, so the ring
   path is not gated for fullscreen. `present` (`flamewm-render-x11/src/outline_overlay.rs:195+`)
   skips re-upload for identical strips, so the cost is CPU in `outline_strips`, not X traffic.
   Whether the ring is visible over a fullscreen game was not established from source; a
   fullscreen gate here changes output if it is visible today. Verify before changing.
   Expose is not steady-state for a game (the frame is under the client), so this is occasional.

4. **Per-turn hook cost: two `DisplaySnapshot` clones plus deep compare, every reactor turn.**
   `runtime/mod.rs:680` (`display_before = host.cached_display_snapshot()`) and `:709`
   (`display_after`), compared at `:710`. Each clone copies `Vec<OutputSnapshot>` with Strings.
   The hook runs on every wake (`event_loop.rs:134`), so any X event, input event or timer wake
   pays this. `control.rs:114` and `:122` clone too, but on control requests, not per turn.
   **No displays revision exists.** `DisplaySnapshot` carries `generation` (`flamewm-api/src/display.rs:35-39`),
   but `DisplayService.cached` is mutated at `services/display/refresh.rs:62`,
   `transaction.rs:26, 46 (as_mut), 56, 91 (as_mut)`, and `mode.rs:117, 118 (as_mut), 128`.
   `generation` alone is not sufficient: `pending` and content change in the `as_mut` sites
   without a documented generation bump. The `panels_revision` pattern (`runtime/mod.rs:684`,
   `:727`) is the model to copy. Output-identical if every write to `cached` bumps a new
   `displays_revision` counter.

5. **Raw motion wakes the loop per mouse sample, but only when the user configured it.**
   `select_raw_keys` (`wm/raw_keys.rs:390-395`) selects `XI_RawMotion` only when
   `raw_motion_selected(hot_corners_enabled, shake_to_locate_enabled)` (`wm/hot_corner.rs:116-118`).
   Defaults: `HOT_CORNERS` is `[None; 4]` (`live_settings.rs:29-30`), so corners are off by default,
   and `SHAKE_TO_LOCATE` is `false` (`live_settings.rs:62`). On a default config the game mouse
   does not wake the WM. With a corner action or shake enabled, each raw record sets
   `sample_pending` (`raw_keys.rs:448-455`) and drives a full turn. The QueryPointer round trip is
   skipped while fullscreen (`hot_corner.rs:143-151`, `corner_sampling_allowed`), so the cost is
   the turn itself plus `shake_feed` when shake is on.

6. **Client title change (e.g. FPS in window title): one GetProperty round trip plus publish.**
   `handle_property` for `WM_NAME`/`_NET_WM_NAME` (`wm/events.rs:723-743`) reads the title
   (round trip), compares, then `mark_windows` and `paint_chrome`. `paint_chrome` is a no-op for
   fullscreen apart from item 3. The `mark_windows` is needed (taskbar text). Occasional, not per
   frame.

## Event inventory for a fullscreen game

Masks the WM selects: client window `PROPERTY_CHANGE | STRUCTURE_NOTIFY` (`wm/manage.rs:169-172`,
`:504-507`); frame `EXPOSURE | SUBSTRUCTURE_NOTIFY | SUBSTRUCTURE_REDIRECT` (`manage.rs:443-446`);
root `SUBSTRUCTURE_REDIRECT | SUBSTRUCTURE_NOTIFY | PROPERTY_CHANGE | KEY_PRESS | KEY_RELEASE`
(`wm/hot_corner.rs:127-134`), plus XI2 raw key press/release and, conditionally, raw motion.
No `FOCUS_CHANGE`, no pointer motion, no `KEYMAP_STATE` selections (grep over the crate).

| Event | Source | WM work when game is fullscreen | Steady-state? |
|---|---|---|---|
| PropertyNotify (client) | game property writes | `handle_property` (`events.rs:622`): atom compares; title read round trip only for name atoms (item 6); `WM_HINTS` resets cache | Rare |
| PropertyNotify (root) | root props | atom compares; `GetProperty` only for `_NET_CURRENT_DESKTOP`, `_SESSION_LOCKED`, desktop atoms | Rare |
| ConfigureNotify (client/frame) | game resize/move | observation only, `configure_handlers.rs:115-147`, plus `switcher_client_configured` (`switcher.rs:772`) and rate-limited `emit_configure_summary` | Rare |
| ConfigureNotify (root) | mode change | `configure_handlers.rs:19-55`: fullscreen branch re-applies geometry, publishes state; no per-frame path | Rare |
| Expose (frame/client) | obscuring overlay | item 3 | Occasional |
| DamageNotify | none in steady state | `damage_watch` only on transition linger (`transition.rs:251`, `:268`); `switcher_damage` only while switcher open (`switcher.rs:752`) | No |
| ClientMessage | `_NET_WM_STATE`, `_NET_ACTIVE_WINDOW` | state change only; ping only on close (`window_ops.rs:165`) | No |
| FocusIn/FocusOut | none selected | `FocusOut` handler (`events.rs:86`) cannot fire without a selection | No |
| MappingNotify | keymap change | `keymap.invalidate()` (`events.rs:85`) | No |
| XI2 raw motion | mouse, only if corners/shake on | item 5 | Only if configured |
| XI2 raw key | keyboard | `handle_raw_event` key path (`raw_keys.rs:460+`): per key, no X round trip | Per key |
| Per-turn timers | `Instant::now()` reads, `pump_transitions`, `flush_deferred_resize`, `flush_outline_raster`, integrations `reconcile` | flag/deadline checks only (`network_manager/mod.rs:359-362`, `mpris.rs:326`) | Every turn |

X round trips per game frame: none found in steady state.

## Ranked removable per-event costs (with minimal diffs, not applied)

1. **Displays revision gate (output-identical).** Removes two clones and a deep compare per turn.
   - Add `revision: u64` to `DisplayService` (`services/display/mod.rs:14-20`); bump it at each
     `cached` write: `refresh.rs:62`, `transaction.rs:26,46,56,91`, `mode.rs:117,118,128`.
   - Add `pub fn displays_revision(&self) -> u64` on `PlatformHost`
     (`host/displays.rs` near line 149).
   - In `runtime/mod.rs`: replace `let display_before = host.cached_display_snapshot();` (`:680`)
     with `let displays_rev_before = host.displays_revision();`. At `:709` do
     `let displays_rev_after = host.displays_revision();` and clone only when it moved:
     `if displays_rev_after != displays_rev_before && let Some(snapshot) = host.cached_display_snapshot()`.
     To keep the original semantics exactly (compare start-of-turn to end-of-turn content), store
     `(rev, snapshot)` for the start of the turn and clone only when `rev` differs from the stored
     rev. Output-identical given every `cached` write bumps the revision. Do not bump on equal
     content, or a spurious `DisplaysSnapshotChanged` will emit.

2. **Skip raw-motion selection while fullscreen, when corners are the only consumer
   (output-identical for corners; shake unchanged).** Removes the per-mouse-sample wake for users
   with hot corners configured.
   - `wm/hot_corner.rs:172`: `let motion = raw_motion_selected(corners && !fullscreen_active, shake);`
     where `fullscreen_active` is computed as in `hot_corner_sample` (`hot_corner.rs:143-148`).
   - `wm/raw_keys.rs:390-393`: same predicate on the initial select.
   - Output-identical because `corner_sampling_allowed` already rejects fullscreen
     (`hot_corner.rs:123-125`). Check a dwell pending at the moment fullscreen starts: it is
     cleared on its own deadline (`tick_hot_corner`, `hot_corner.rs:181-190`).
   - Shake-to-locate keeps raw motion, so no change when shake is on.

3. **Skip the outline ring repaint for fullscreen clients (output-changing unless ring is hidden
   there; verify first).** Removes per-Expose `outline_strips` work.
   - `wm/paint.rs:206`: guard `paint_outline_overlay` with `!state.is_fullscreen()`, or add
     `if state.is_fullscreen() { return None; }` in `outline_spec` (`paint.rs:431-435`). The second
     form also makes `refresh_outline_overlay` drop the ring window (`paint.rs:458-460`).

4. **Early return in `paint_chrome` before the ring path for zero-titlebar clients (output-identical
   only if the ring is not drawn for fullscreen; same caveat as item 3).** Saves the
   `client_edge_pixels` and `scene_for` work already skipped by `paint.rs:218-221`. Small.

5. **Title change: publish-only, skip `paint_chrome` when titlebar height is 0 (output-identical
   once item 3 is decided).** In `events.rs:741-742`, call `paint_chrome` only when
   `self.extents_for(client_id).titlebar_h > 0` or the ring is wanted. `mark_windows` stays.

Not worth changing: `flush_deferred_chrome`, `flush_deferred_resize`, `ConfigureNotify` observation,
`emit_configure_summary` (already rate-limited at 1 s, `configure_summary.rs:70-79`), integrations
reconcile (pending-flag gated).

## Notes

- The gaming doc (`docs/fusion/V19-wmx11-gaming.md:58-60`, `:120`) says the two clones have no
  revision to gate on; confirmed, and the exact write sites are listed in item 4.
- The `flush_deferred_chrome` path from the coordinator brief is not a game-frame cost.
- The hook runs once per reactor wake, so any extra wake source (raw motion, raw keys, timers)
  multiplies the clone cost in item 4.

Status: DONE
