# V15 queue
See V14-QUEUE.md for history. Entries below are appended per unit: ID, provider, owner, evidence, commit, UNBUILT.

## V15-001 drm review fixes (native a622adb0758e56431) UNBUILT
mod.rs: out_path from verdict_for_image so oversize HW cursor falls to Software (plan_update uses out_path); events.rs: reset_fullscreen_on_gone_outputs moved inside on_primary_lost success block; sync.rs doc fixes. Not changed: RenderBudget comment is correct (drm/render_budget.rs:37); not restructured to legacy_wait_budget (would add .max(floor) on early path). Open: move_cursor_plane vs smithay unverified; recover_render log noise.
## Scouts running (Terra gpt-6.1-terra): mxick3zb-c58e07 wm-wayland render/state/input; mxicp717-202a2d shell/desktop idle; mxicp8v1-8a044e screenshot/portals/IPC.

## V15-002 desktop hidden-write gate (native a8c7cd7bb878ffa1e) UNBUILT
rename_hidden_written/drag_ghost_hidden_written on DesktopState (state.rs); closed-state visible(false) writes in rename.rs/drag.rs skip when already hidden; flags clear on open/show, start false; predicate hidden_write_due in refresh.rs + 2 tests. sync_rename_editor now takes &mut DesktopState (callers already pass &mut). Scope widened to state.rs and widgets/paint_test.rs. Risk: document rebuild paths must clear the flags (writer checked construction only; re-verify on first build).

## V15-003 lock relaunch race (native a68d7a3ae8eb7faf9) UNBUILT
drm/init.rs: pure lock_poll_decision (KeepPolling/Relaunch/Stop); exit latched (take_exited clears on read) so a reaper exit before surface teardown no longer drops the relaunch; relaunch only when surface gone + allowed; stops on unlock (client not killed); parse_lock_on_sleep doc restored; 5 tests. From Terra review mxict2dd-ceea19 (2 more behavior findings + 1 scope mismatch not recovered: re-read its log).
## V15 Terra scouts done: render/state (mxick3zb), shell idle (mxicp717), screenshot (mxicp8v1), text/cache (mxicqxrf), xwayland (mxicqy14). Writers running: dock_backdrop mxicuzs3, render/mod mxicv1u2, xwayland mxicv3w0, widgets-proc mxicvlc9, screenshot-buf mxicvne9.

## V15-004 sleep-hold timer generation (native a2edc7273b5e2e93e) UNBUILT
drm/init.rs: held-sleep timer carries a generation captured at Prepare; Resumed arm bumps the counter first; timer drops itself when stale; pure sleep_generation_current(armed,current) + sleep_generation_tests. Flags unchanged. Reviewer mxict2dd finding 3 (X11 tile plan Desktop-role gate) -> Terra mxicynia-158852 running.

## V15-005..010 Terra writers done, all UNBUILT/UNVERIFIED
- dock_backdrop (mxicuzs3): overlapping-element Vec alloc removed (direct indexed compare). SKIPPED: front-scene sharing (different scene prefixes), deadline repaint (timer ownership unclear).
- render/mod.rs (mxicv1u2): on_output already a HashSet (2624-2625); NO change. BLOCKED: hover-hit reuse needs the input-private hit cache exposed (cross-owner, input/ + render/mod.rs).
- xwayland.rs (mxicv3w0): clears event_driven before removing a failed watcher (1384). SKIPPED: bounded-drain rescheduling (reconnect lifecycle unclear).
- widgets samples.rs (mxicvlc9): /proc buffer reused (131-153). render clone removal skipped (borrow restructure).
- screenshot (mxicvne9): wayland.rs:505 contiguous-row batching + pure tests (~839); byte equivalence unverified. X11 frame recycle needs record.rs return path (unowned). NOTE: worker invoked scripts/version which ran python (banned by repo rule): check scripts/version and avoid it.
- render-x11 render.rs (mxicynia): Desktop-role gate on tile plan + regression test.
## Next: record.rs X11 frame recycle; input-hit-cache export for render/mod.rs; xwayland bounded drain (needs design); scouts running mxiczwap (cadence vs vendor), mxiczyqy (renderers), mxid016l (power/session).

## V15-011 hover hit sharing (native a865e20561eb0ae23 proof, a004a65256e02017e wiring) UNBUILT
Soundness proven statically: hit_cache cached answer == model.hit when Generation (revision, model ptr, len, workspace, top window) matches and point is in the proven region. Wired: input/hit_cache.rs HitCache::peek + pub(crate) hover_managed_hit (outer None = miss, try_borrow); input/mod.rs re-export; render/mod.rs:~1556 uses it with model.hit fallback. peek had no test -> Terra tests/review dispatched.

## V15-012 output lifecycle (native a7280fecae16c9d2c) UNBUILT
output_power.rs: disconnect() drops queued Applies; hardware_reset() keeps desired power (applied On, drops old-surface writes, returns catch-up commit) + 3 tests. drm/outputs.rs: drop_outputs no longer disconnects power; scan_connectors calls reset_fullscreen_on_gone_outputs(live names) after the add pass (hotplug). resume.rs rebuild: disconnects outputs that did not return, hardware_reset per live output + enqueues catch-up apply. vrr.rs: EDID window above active refresh -> Fixed clock mode, resolve rejects; edid_sane/edid_window_above + 3 tests. Skipped: generation fence (power_commit synchronous). outputs.rs changed under the writer: re-read on merge (idle-timer writer mxid40py also touches it).
## Running: idle mxid40py, switcher thumbs mxid433w, GLES pool mxid45cn, hit_cache tests mxid39iz. Done: X11 rec recycle mxid0g5t (capture.rs 3-buffer pool, record.rs returns frames; byte equality unverified).

## V15-013..016 Terra batch, UNBUILT
- idle (mxid40py): idle_notify.rs arm decision + cancel on inhibition start + release reschedule, 4 tests; outputs.rs applies it.
- switcher thumbs (mxid433w): BLOCKED, no change: control/switcher.rs:54-64 clears the control-side preview cache on lock but a retained render-side cache has no guaranteed lock-transition invalidation. Needs cross-owner invalidation hook first.
- GLES pool (mxid45cn): accel/gles.rs 4-target per-context RGBA8 pool (size match, eviction, context-loss/drop cleanup); blur passes unchanged; no pool tests.
- hit_cache (mxid39iz): peek/hover_managed_hit reviewed OK; tests added (hit_cache.rs ~351,379).
## Next: cross-review of V15 edits (power/outputs/resume/vrr/idle; gles pool; rec pool).

## V15-017 review fixes (native a1da6baf43d515e0b findings), UNBUILT
Fixed: output_power catch_up flag (failed catch-up no longer re-lights a client-off output); resume.rs no longer disconnects power for outputs missing from the rebuilt set (a skipped connector would lose its off state); drm/mod.rs cursor_snapshot.replace moved after the clear_ok gate (lost-move pattern).
Open: scan_connectors LegacyRetryRequired early return skips reset_fullscreen_on_gone_outputs; vrr.rs:16 stale doc; hardware_reset in_flight vs late finish (unreachable, commit synchronous); idle/GLES/rec-pool review mxid7w6s still running; no test for catch_up failure yet.

## V15-018 power leftovers (mxidcepk) UNBUILT
catch_up failure+success test (output_power.rs:904); vrr.rs stale doc removed; scan_connectors resets fullscreen before legacy retry (outputs.rs:349).
