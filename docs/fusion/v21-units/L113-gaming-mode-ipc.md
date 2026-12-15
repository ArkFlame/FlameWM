V21-OPEN
# L113-gaming-mode-ipc

## Ownership
Sole writer: crates/flamewm-shell/src/runtime/gaming.rs (create or find with rg gaming crates/flamewm-shell/src). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
When fullscreen/gaming starts, suspend shell surfaces' redraw requests and non-essential timers (clock, sampling) through one gate; resume with one full repaint on exit.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and
  `no-adhoc-scripts` loaded. Task constraints prohibit builds, tests, git,
  Python, and runtime execution.
- Workspace version is `0.2.48` (`Cargo.toml:6`); edition 2024 and MSRV 1.89.
- `.opencode/ROUTES.md` maps all FlameWM work to source-first and Rust ownership/events/FFI to rust-systems.
- `.vendor/**` was checked; no local reference files were available.
- Source scan confirms the designated
  `crates/flamewm-shell/src/runtime/gaming.rs` does not exist. The canonical
  `GameMode` type and fullscreen verdict cache live in
  `crates/flamewm-shell/src/game_mode.rs`; its live tick integration is in
  `crates/flamewm-shell/src/app/timers.rs`, and IPC updates the cached verdict
  in `crates/flamewm-shell/src/startup.rs`. Creating the named file would add a
  second owner; these production paths are outside this unit's ownership.
- Current `app/timers.rs` source confirms game-mode edge handling pauses only
  the live backdrop and clock cadence; `refresh_dynamic`, settings/dock
  projection, OSD, switcher, dock bounce, drag-hover, and Bluetooth timeout
  handling still run in the tick. `publish_wake` filters weather and
  auto-location deadlines but still includes other deadlines, including OSD,
  switcher, dock bounce and drag-hover. `startup.rs` continues feeding
  game-mode state to notifications and launch feedback, which have distinct
  ownership/lifecycle needs.
- No `.vendor` files were present. No reference precedent was available.
- The workspace version was read from `Cargo.toml` (0.2.48); `scripts/version`
  itself invokes Python, which this task prohibits, so it was not run.
- Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`,
  and `no-adhoc-scripts` loaded. No route-ledger/runtime evidence was created:
  the task prohibits Python and permits only the named unit file for edits.

## Status

- Status: partial (no production code landed; `V21-OPEN` remains open).
- Files changed:
  - `docs/fusion/v21-units/L113-gaming-mode-ipc.md` — refreshed source-backed
    findings, blocker, route evidence, and delivery status.
- Blocker: ownership mismatch. The requested production owner path is absent;
  the canonical policy/tick/IPC code is in `game_mode.rs`, `app/timers.rs`,
  and `startup.rs`, none of which this unit authorizes editing. The existing
  `L113-gaming-mode-ipc.hub.md` requests the required owner decision and exact
  shared-path follow-up.
- Next worst source-confirmed problems: `app/timers.rs` continues dynamic
  refresh, settings/dock projection, OSD, switcher, dock bounce, drag-hover,
  and Bluetooth timeout work during game mode; `publish_wake` still includes
  non-weather/non-location deadlines. Resolve shared ownership before changing
  these paths. Preserve notification and launch-feedback lifecycle behavior.
- Future acceptance observations (not tests): while fullscreen is active,
  non-essential shell redraw/projection and timer work stays suspended without
  delaying visible cadence or dropping ordered IPC/actions; leaving fullscreen
  causes one reconciliation/full repaint; pending deadlines do not busy-spin;
  X11 and Wayland behavior remains consistent.
- Commands/checks: source-only reads/searches only; no compilation, tests,
  runtime execution, Python, `git`, or `cargo` commands were run.
