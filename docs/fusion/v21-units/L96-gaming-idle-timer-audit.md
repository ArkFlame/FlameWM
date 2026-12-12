V21-DONE
# L96-gaming-idle-timer-audit

## Ownership
Sole writer: crates/flamewm-shell/src/app/timers.rs (rename-OSD edit by another unit is committed; re-read) and crates/flamewm-shell/src/app/idle*.rs if present. Never stop for permission.

## Mission
Audit every timer armed in app/timers.rs for the idle/gaming contract: no wake while the shell has no visible consumer (all outputs covered by fullscreen, session locked, screen off). For each timer deadline source, gate it on a single `visible_consumer` predicate (reuse an existing fullscreen/occluded flag; rg fullscreen|occluded|gaming in crates/flamewm-shell/src), and resume with one re-arm on uncover. Land the gating and list each timer changed.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-performance-proof`; `no-adhoc-scripts` loaded for the source-only tooling restriction.
- Workspace version/edition/MSRV: `Cargo.toml` declares `0.2.48`, Rust 2024, MSRV 1.89. `scripts/version` was read but not run because it invokes Python, which this task forbids.
- Read `AGENTS.md`, `docs/fusion/V21-HANDOFF.md` (including sections 3–12), `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `.agents/PROTOCOL.md`, and `docs/ARCHITECTURE_EXCEPTIONS.toml` could not be read within the tool's one-read limit.
- Current source reviewed: `crates/flamewm-shell/src/app/timers.rs`, `usage.rs`, `weather.rs`, `tray.rs`, `launch_feedback.rs`, `game_mode.rs`, and search results across `crates/flamewm-shell/src`. `timers.rs` publishes clock, OSD, switcher, zone-settle, task-progress, drag-hover, weather/usage, auto-location, dock, bounce and Bluetooth deadlines. Existing game-mode gating suppresses weather/usage deadlines and work, disables the seconds clock cadence, and pauses the live backdrop. `game_mode` is derived from focused fullscreen state, not all-output occlusion.
- Search found no shell-owned lock-state or screen-off/DPMS state and no `visible_consumer`/all-output occlusion predicate. Therefore a predicate required to gate every relevant deadline cannot be grounded in existing owned state. Treating a focused fullscreen window as proof all outputs lack shell consumers could suppress visible panels on other outputs; gating all deadlines could also delay Bluetooth timeout handling and other nonvisual work. No production code change was safe within this unit's ownership.
- Reference scan: `.vendor/**` yielded no available paths; no vendor precedent was used.
- Commands/results: source searches and reads only; no `git`, `cargo`, build, test, run, profiling, or installation commands were issued. Architecture exception file unavailable through Read due to size limit; no dependency or architecture edge was changed.

## Completion

- Status: partial
- Files changed:
  - `docs/fusion/v21-units/L96-gaming-idle-timer-audit.md` — record source findings, exact gating blocker, and future acceptance observations.
- Blockers: shell has no source-confirmed all-output visible-consumer state, screen-off state, or lock state to implement the required single predicate; focused-fullscreen game mode alone is insufficient to safely gate all timer owners.
- Next worst problems found: unify WM/compositor visibility and lock/screen-power state through an owned shell-facing signal before attempting broader timer suppression; then re-audit deadline owners, preserving timeout/ordered-action servicing when no visual consumer exists.
- Future acceptance observations (not tests): with all outputs genuinely covered, locked, or screen-off, visual-only deadline sources stop waking; uncover/unlock/wake performs one fresh re-arm and coalesced catch-up; visible secondary outputs continue updating; Bluetooth and other nonvisual expiry/ack paths remain serviced; no stale deadlines cause busy-spin.
