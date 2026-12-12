V21-DONE
# L68-shell-notifications-osd

## Ownership
flamewm-shell notifications/OSD/calendar surfaces

## Mission
Remove periodic timers without a consumer; update only on displayed-value change; lazy resources; lifecycle teardown. Land code per finding.

## Handoff sections
9 (G01, extras)

## Evidence

- Routes loaded: `flamewm-source-first`, `flamewm-rust-systems` (strictly source-only phase: no build, test, run or profiling commands).
- Source scanned: `crates/flamewm-shell/src/{osd.rs,notification_host.rs,notification_center.rs,calendar.rs}`, `crates/flamewm-shell/src/quick_controls/host/**`, `crates/flamewm-shell/src/projection/**`, `crates/flamewm-shell/src/app/timers.rs`, `crates/flamewm-shell-core/src/{clock.rs,calendar.rs}`.
- The DST-safe midnight boundary pattern was reused from existing FlameWM source `crates/flamewm-desktop/src/widgets/pixels.rs::ms_until_next_local_midnight` (no external corpus consulted; no code copied from `.vendor/**`).

## Delivery

- Status: landed (source-only).
- Files changed:
  - `crates/flamewm-shell/src/quick_controls/host/state.rs` - records the local date an open calendar was armed for and the timer generation that fences stale callbacks.
  - `crates/flamewm-shell/src/quick_controls/host/run.rs` - arms one one-shot midnight wake exactly while the calendar popup is open (re-arming itself after firing), leaves the host fully idle otherwise, and initializes the two new fields.
  - `crates/flamewm-shell/src/projection/calendar.rs` - reuses one day-label buffer for all 42 day cells instead of allocating a `String` per cell per projection.
- Blockers: source-only phase forbids cargo build/check/test/clippy and any run, so the timer wiring and both edits are reviewed by reading only; nothing was compiled or executed.
- Next worst problems found:
  1. `NotificationHost::connect` eagerly creates and projects the toast and center surfaces; the center is only consumed after a bell click, so a lazy first-open creation is the next lifecycle saving (needs handle plumbing through `handle_event`, `toggle_center`, `sync_settings` and `apply_backdrop`).
  2. `project_calendar` clears the background of all 42 day cells although the template never sets a cell background (only the marker carries paint state); confirm at runtime before removing those writes.
  3. The OSD `Stage::Fade` only delays hiding; no opacity is painted during `FADE`, so the card disappears abruptly after the extra 180 ms (behavior question, not timer waste).
  4. The workspace OSD label is computed once per switch; a workspace rename while the card is visible keeps the old name until the next switch.
- Future acceptance observations (not tests):
  - With the calendar popup open across local midnight, the today marker and the Months/Years highlight move with no input, and the helper host registers no timer while the calendar is closed.
  - A calendar closed before midnight and reopened later shows the correct today marker; the stale timer callback reprojects nothing.
  - Suspend/resume across midnight: the monotonic timer fires late and reprojects then (documented residual staleness).
  - Calendar Days projection performs no per-cell `String` allocation.
