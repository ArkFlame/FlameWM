V21-DONE
# L196-gaming-mode-timers

## Ownership
May edit crates/flamewm-shell/src/app/timers.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Game mode: pause weather/clock/tray polling timers while gaming and rearm once on exit; verify each timer kind; cite file:line.

## Evidence

Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-performance-proof` (timer suppression); `no-adhoc-scripts` for the source-only tooling restriction. Workspace `0.2.48`, Rust 2024, MSRV 1.89 (`Cargo.toml:6-8`).

Timer-kind audit (`crates/flamewm-shell/src/app/timers.rs` unless noted):
- Clock: `rearm_clock` sets `clock_next_at = None` while game mode is active (401-408); the minute reactor chain is disarmed when no clock deadline exists (304-309); the game edge clears `clock_settings_key`, so the exit tick rearms and projects once (191-194, 207-233).
- Weather: the scheduler tick is skipped in game mode (318-323) and its deadline is filtered from the shared wake (428-432). Feed-retry and tray-retry deadlines are filtered too (469-478).
- Usage: the scheduler tick is skipped (318-323); its deadline (462-464), tray probe wake (`app/usage.rs:287-297`) and open-card reprojection (466-468) are suppressed.
- Tray: projection is gated by `game_mode_active` (`app/tray.rs:21-31`, `tray_host.rs:161-167`); the change stays dirty and projects on the first tick after exit. The tray's own wake is only a pending right-click `GetLayout` deadline (`tray_host.rs:426-435`), not periodic polling, so it correctly stays armed.
- Auto-location was the one unhandled polling source: `tick_auto_location` ran and `auto_lookup.next_deadline()` stayed in the shared wake. Now the tick is gated (195-201) and the deadline filtered (433-437); exit re-reads the stored deadline, so an elapsed one catches up with a single lookup.
- Interaction/one-shot deadlines are intentionally not paused: OSD, switcher, drag-hover, dock autohide/bounce, Bluetooth prompt timeout, task-progress gate and zone settle (419-461). Notifications already defer and flush once on exit (`notification_host.rs:432-449`, `startup.rs:788-800`); launch badges are gated (`launch_feedback.rs:103-104`).

Reference: no `.vendor` precedent used; this follows the existing FlameWM game-mode scheduler policy rather than an upstream mechanism.

## Result

Status: landed (source-only; nothing compiled or tested).

Files changed:
- `crates/flamewm-shell/src/app/timers.rs` - detect the game edge before the polling schedulers; gate automatic-location polling on game mode and filter its shared-wake deadline.
- `docs/fusion/v21-units/L196-gaming-mode-timers.md` - evidence, status and next problems.

Blockers: builds, tests, runtime launches and profiling are prohibited by the task contract; behavior is statically reviewed only.

Next worst source-confirmed problems:
- Broad per-wake shell work during game mode (`refresh_dynamic`, `project_settings`, `sync_dock`, OSD/switcher/bounce and notification tick) is not proven avoidable because the shell has no all-output visible-consumer predicate (same blocker recorded by L96).
- `zone_settle_at` stays in the shared wake during game mode: a zone change just before entry costs one self-clearing wake.
- Dock fullscreen state is output-wide (`app/dock.rs:591-594`) while game mode is focused-window-wide (191-194); the multi-output policy is still unconfirmed.
- An in-flight auto-location result that arrives during game mode wakes the loop once and is applied on the exit tick; an exit tick may then also start a fresh lookup because the stored start time is old.

Future acceptance observations (not tests):
- With auto-location enabled, enter a focused fullscreen window: no auto-location wake, lookup worker or zone-file write while active; exit: one clock projection, and one catch-up lookup if the stored deadline elapsed, then the remaining cadence.
- Weather, usage, clock and tray: no polling wake during game mode, one coalesced projection/catch-up on the first exit tick, no busy-spin from past deadlines, and a tray change remains pending until exit.
- A visible panel on another output keeps its interaction cadence (OSD, switcher, drag-hover, dock, Bluetooth timeout) while the game is focused.
- Seconds clock and suspend/time-zone/settings changes still realign exactly on exit.
