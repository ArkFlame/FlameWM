V21-DONE
# L31-shell-lifecycle

## Ownership
crates/flamewm-shell notifications, OSD, Alt+Tab thumbnails, calendar/clock widgets, tray/dock subscriptions (re-read before edits; L11 edits hover grammar, L04/L12 taskbar entries).

## Mission
Subscriptions not polling: remove periodic timers without a consumer, clock/calendar update only when the displayed value changes (date boundary, format), notification/OSD lifecycle lazy resources, Alt+Tab thumbnail capture only while visible and released after; no layout on stable status updates. Land real code per finding.

## Handoff sections
9, 11 (G01, G04, extras)

## Evidence

- `crates/flamewm-shell/src/runtime/state.rs` and `crates/flamewm-shell/src/switcher.rs`: `WindowSwitcherChanged` resolved and retained preview pixels for closed snapshots. Only open snapshots now resolve previews; close clears the generation cache and strips thumbnails from both applied-signal identity and the held frame.
- Reference checked: `.vendor/plasma-desktop/applets/taskmanager/qml/PipeWireThumbnail.qml` (LGPL-2.0-or-later, local corpus revision not recorded); it binds a thumbnail source to a live task item. This does not specify FlameWM's closed-overlay cache lifecycle, so no code was copied.

## Delivery

- Status: landed (source-only).
- Files changed:
  - `crates/flamewm-shell/src/runtime/state.rs` — avoid resolving/holding switcher preview pixels while closed and clear cached generations on close.
  - `crates/flamewm-shell/src/switcher.rs` — store only closed-state metadata and compare closed snapshots without pixel payloads.
- Blockers: shell only owns presentation/cache retention; thumbnail capture cadence in the WM producer was not changed or proven.
- Next worst problems found: `SwitcherThumbCache::resolve` retains every generation in the open snapshot although the overlay paints at most `ROWS` entries; assess whether limiting retention to the visible window preserves rapid selection behavior. Clock/calendar update ownership was not located in this shell source scan.
- Future acceptance observations (not tests): closed snapshots retain no preview pixel buffers; an open snapshot restores currently named generations; closing then reopening shows current previews without stale generations; switcher selection and row painting remain unchanged.
