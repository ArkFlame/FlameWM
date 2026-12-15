V21-DONE
# L745 quick-controls mixer arrow rows

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT remove or rebind any existing key (F6, Tab, etc.), change struct constructors of shared structs, rewrite tested comparators/ordering, delete/reorder routing/caches, change constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; terminal modified F-keys must still reach the child; no key-release handlers; no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell quick_controls: verify Up/Down moves between mixer rows with focus and the focused row scrolls into view; add minimal missing piece only.

## Source evidence before edits
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:80-137`: `audio_key_request` handles Tab focus, but Up/Down go through slider adjustment and do not navigate rows.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:271-280`: key press invokes `audio_key_request` and schedules projection.
- `crates/flamewm-shell/src/quick_controls/host/projection.rs:42-55`: audio projection uses scroll offset and focus slot.
- `crates/flamewm-shell/src/projection/audio.rs:197-215`: focus outline is projected only onto visible row slots.
- `crates/flamewm-shell/src/taskbar/status/audio.rs:263-323`: provides total row count and visible-window projection.

## Status
- Status: landed; source-only and UNTESTED.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`: Up/Down moves the absolute row focus, Tab traverses all rows, and keyboard focus movement reveals the row in the viewport.
- `crates/flamewm-shell/src/quick_controls/host/projection.rs`: maps absolute focus to the visible outline slot.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs`: keeps raise-maximum activation aligned with the absolute row focus.
- Blockers: none. No build, tests, formatter, or runtime checks were allowed or run.
- Next worst problems found: none confirmed in this bounded mixer-arrow path.
- Future acceptance observations (not tests): Up/Down traverses device and application rows across viewport boundaries; focus outline follows the row; scrolling on/off focus preserves correct visible outline; Tab reaches the raise-maximum toggle and wraps; Right/Left and page keys still adjust the focused slider.
