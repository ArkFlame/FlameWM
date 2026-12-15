V21-DONE
# L853 notification dismiss on click

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, import, trait bound and caller; guard arithmetic; do not duplicate checks that already exist upstream in the same call chain (read the whole function first). No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). No signature changes, no rewording, no ui/*.html edits, no new fields needing cross-path sync, never touch flamewm-render-x11 or ui/shell/flamewm.css. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification toast: verify click dismisses and middle-click or Escape also dismiss; wire only the missing one through the existing handler.

## Evidence before edit
- `crates/flamewm-shell/src/notification_host.rs:614-648`: toast action handler routes `notification.dismiss` to default action or dismiss and advances the host tick.
- `crates/flamewm-shell/src/notification_center.rs:26-36`: alternate dismissal currently recognizes only `PointerButton::Secondary`.
- `crates/flamewm-shell/src/notification_host.rs:586-596`: Escape closes the notification center, not an active toast.
- `crates/flamewm-render-core/src/model/style/mod.rs:122-142`: raw X button 2 is `Middle`, button 3 is `Secondary`.
- `.vendor` search found no applicable toast interaction precedent; no vendor behavior adopted.

## Status: landed
- `crates/flamewm-shell/src/notification_center.rs`: toast dismissal now treats middle and secondary release as alternate dismiss gestures; primary/default-action behavior is unchanged.
- Blockers: none for source change. Existing `secondary_release_on_a_card_dismisses_and_primary_is_unchanged` assertion at line 555 expects middle-click not to dismiss and is stale; no tests were edited or run per instruction.
- Next worst source-confirmed problem: Escape currently closes the notification center, not the toast; this unit implements the already-present middle-click route only.
- Future acceptance observations: primary body click invokes default action when available, otherwise dismisses; middle and secondary body releases dismiss; actions and releases remain unchanged; separately decide and verify whether Escape should dismiss a toast without changing center behavior.
